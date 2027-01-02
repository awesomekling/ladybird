/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The console of a document that DevTools shows: the client of the console of the realm of the document's relevant
//! settings object, which hands what the page logs to the document's page (page/console.rs), and the $0, $_, $ and $$
//! helpers that console input sees through a with-scope.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16String, Utf16StringBuilder};
use libjs_rust::api::{
    Array, ConsoleClient, ConsoleClientMethods, ConsoleLogLevel, ConsolePrinterArguments, ConsoleTrace,
    DEFAULT_ATTRIBUTES, EmbedderCell, EmbedderClass, EmbedderValue, ErrorData, ErrorKind, ErrorType, Gc, MarkedVec,
    NativeClosure, NativeFunction, Object, PropertyAttributes, PropertyKey, Realm, RecordedCell, ThrowCompletionOr,
    Trace, Utf16View, Value, Vm, new_object_environment,
};
use libweb_rust::dom::attributes::element_local_name;
use libweb_rust::dom::bindings::{self as dom_bindings, InvalidSelectors};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::paint_timing::element_id;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::{DomNode, wrap_node_in_realm};
use crate::bindings::global_object::realm_window_associated_document;
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::world::{on_main_thread, with_call_context};
use crate::dom::document::CppDocument;
use crate::dom::document_or_shadow_root::invalid_selectors;
use crate::html::devtools_object_table::{LoggedObjects, OwnedObjectTable, compact_text, preview_text};
use crate::html::running_scripts::run_a_classic_script;
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::scripts::create_a_classic_script;
use crate::infra::json::JsonValue;
use crate::ipc_types::{
    WebView_ConsoleError as ConsoleError, WebView_ConsoleGroupEnd as ConsoleGroupEnd,
    WebView_ConsoleTrace as ConsoleTraceMessage, WebView_DebuggerObjectProperties as DebuggerObjectProperties,
    WebView_DebuggerValue as DebuggerValue, WebView_StackFrame as StackFrame,
};
use crate::page::console::{ConsoleMessage, Destination};
use crate::page::inspector::inspected_node_in;
use crate::page::state::{PageState, PageStateRef};
use crate::webdriver::json::{Json, JsonObject};

unsafe extern "C" {
    /// The DevToolsConsole cell that the document holds, or null if it has none yet.
    fn web_dom_document_devtools_console(document: *mut c_void) -> *mut c_void;
    fn web_dom_document_set_devtools_console(document: *mut c_void, console: NonNull<c_void>);
}

/// The DevTools console of a document, which the document holds.
#[derive(Trace)]
pub(crate) struct DevToolsConsole {
    document: CppDocument,
    /// The client of the console of the realm of the document's relevant settings object.
    client: Gc<ConsoleClient>,
    /// The object whose properties are the helpers, which console input sees through a with-scope over it.
    binding_object: Gc<Object>,
    /// $_, the value of the most recent expression entered into the console.
    most_recent_result: RecordedCell<Value>,
    /// The objects that the console's results hold, which DevTools may expand for as long as the document is shown.
    object_table: OwnedObjectTable,
    /// The objects of the messages that the page logged while a DevTools client was taking them.
    logged_objects: LoggedObjects,
}

static DEVTOOLS_CONSOLE_CLASS: EmbedderClass<DevToolsConsole> = EmbedderClass::new("DevToolsConsole");

impl EmbedderValue for DevToolsConsole {
    const CLASS: &'static EmbedderClass<Self> = &DEVTOOLS_CONSOLE_CLASS;
}

pub(crate) type DevToolsConsoleRef = Gc<EmbedderCell<DevToolsConsole>>;

static DEVTOOLS_CONSOLE_CLIENT_METHODS: ConsoleClientMethods = ConsoleClientMethods {
    printer,
    wants_table: |client| {
        crate::webdriver::bidi::is_active("")
            || devtools_console_of_client(client).is_some_and(|console| console.takes_messages())
    },
    add_css_style_to_current_message: |_, _| {},
    report_exception,
    clear: |_| {},
    end_group,
};

/// The DevTools console of the document, if it has one.
pub(crate) fn devtools_console_of(document: &CppDocument) -> Option<DevToolsConsoleRef> {
    // SAFETY: The document is live, and holds a live DevToolsConsole cell or none.
    NonNull::new(unsafe { web_dom_document_devtools_console(document.as_ptr()) })
        .map(|console| unsafe { Gc::from_non_null(console.cast()) })
}

/// The DevTools console that the client hands what it logs to: the one of the associated Document of the Window whose
/// realm the console of the client belongs to.
fn devtools_console_of_client(client: &ConsoleClient) -> Option<DevToolsConsoleRef> {
    let document = realm_window_associated_document(client.console().realm());
    devtools_console_of(&document).filter(|console| {
        core::ptr::eq(console.client.as_ptr(), client)
            || !crate::bindings::realm_data::wrapper_world_of(Vm::of_this_thread(), client.console().realm())
                .is_main_world()
    })
}

impl DevToolsConsole {
    fn page(&self) -> PageStateRef {
        PageState::of_document(&self.document)
    }

    fn send(&self, message: ConsoleMessage) {
        self.page()
            .put_out_console_message(message, Destination::BufferAndClient);
    }

    fn send_log(
        &self,
        level: ConsoleLogLevel,
        destination: Destination,
        arguments: Vec<Json>,
        location: Option<StackFrame>,
    ) {
        let arguments = arguments
            .into_iter()
            .map(|argument| JsonValue(argument.into()))
            .collect();
        let message = ConsoleMessage::log(level, arguments, location);
        self.page().put_out_console_message(message, destination);
    }

    fn send_trace(&self, trace: &ConsoleTrace) {
        let stack = trace
            .stack
            .iter()
            .map(|frame| StackFrame {
                function: Some((&frame.function_name).into()),
                file: frame.source_file.as_ref().map(Into::into),
                line: frame.line,
                column: frame.column,
            })
            .collect();
        self.send(ConsoleMessage::Trace(ConsoleTraceMessage {
            label: (&trace.label).into(),
            stack,
        }));
    }

    fn takes_messages(&self) -> bool {
        self.page().devtools_takes_console_messages()
    }

    /// Runs the console input as a classic script of the document, with a with-scope over the helpers, and answers its
    /// result, unless it threw.
    pub(crate) fn run_input(&self, vm: &Vm, source: Utf16String) -> Option<DebuggerValue> {
        let settings = self.document.relevant_settings_object();
        let script = create_a_classic_script(
            vm,
            Utf16String::from_utf8("(console)"),
            source,
            &settings,
            settings.api_base_url(),
            ScriptFetchOptions::default(),
            false,
            1,
            false,
            None,
        );

        // FIXME: Add parse error printouts back once ClassicScript can report parse errors.
        let realm = self.binding_object.shape().realm();
        let with_scope =
            new_object_environment(vm, self.binding_object, true, Some(realm.global_environment().upcast()));
        let value = run_a_classic_script(vm, script.non_null(), false, Some(with_scope.upcast())).ok()?;
        self.most_recent_result.set(value);
        Some(with_temporary_execution_context(realm, || {
            self.object_table.serialize(vm, value)
        }))
    }

    /// Lists the prototype and the own properties of the object of the ID, if DevTools may expand it in the console.
    pub(crate) fn properties_of_object(
        &self,
        vm: &Vm,
        object_id: u64,
    ) -> Option<Result<DebuggerObjectProperties, &'static str>> {
        let realm = self.binding_object.shape().realm();
        with_temporary_execution_context(realm, || {
            if self.logged_objects.contains(object_id) {
                return Some(self.logged_objects.properties_for_object(vm, object_id));
            }
            self.object_table
                .contains(object_id)
                .then(|| self.object_table.properties_for_object(vm, object_id))
        })
    }

    /// Lets go of the objects of the messages that the page logged.
    pub(crate) fn forget_logged_objects(&self) {
        self.logged_objects.clear();
    }
}

/// The text that a console shows for an element, such as <div id="main">, if the value is one.
fn element_summary(value: Value) -> Option<Vec<u8>> {
    if !value.is_object() {
        return None;
    }
    let element = DomNode::of_wrapper(&value.as_object(), NodeClassId::Element)?;
    let cx = on_main_thread(Vm::of_this_thread());
    let prefix = |text: Utf16String| {
        let text = Utf16View::of_string(&text);
        text.substring_view(0, text.length_in_code_units().min(256)).to_wtf8()
    };
    let mut text = b"<".to_vec();
    text.extend(prefix(element_local_name(cx, element.cell()).into()));
    let id = element_id(cx, element.cell());
    if !id.is_empty() {
        text.extend(b" id=\"");
        text.extend(prefix(id));
        text.push(b'"');
    }
    text.push(b'>');
    Some(text)
}

/// The text that a console prints for a value.
fn console_text(vm: &Vm, value: Value) -> Vec<u8> {
    element_summary(value).unwrap_or_else(|| compact_text(vm, value))
}

fn type_json(value_type: &str) -> Json {
    let mut serialized = JsonObject::default();
    serialized.set("type", Json::string(value_type));
    Json::Object(serialized)
}

// https://firefox-source-docs.mozilla.org/devtools/backend/protocol.html#grips
/// A value as the page's buffer of console messages keeps it, without objects or their properties.
pub(crate) fn serialize_console_value(vm: &Vm, value: Value) -> Json {
    if value.is_undefined() {
        return type_json("undefined");
    }
    if value.is_null() {
        return type_json("null");
    }
    if value.is_boolean() {
        return Json::Boolean(value.as_bool());
    }
    if value.is_string() {
        return Json::String(preview_text(Utf16View::of_string(&value.as_string().utf16_string())));
    }
    if value.is_number() {
        let number = value.as_f64();
        if number.is_nan() {
            return type_json("NaN");
        }
        if number.is_infinite() {
            return type_json(if number < 0.0 { "-Infinity" } else { "Infinity" });
        }
        if number == 0.0 && number.is_sign_negative() {
            return type_json("-0");
        }
        return Json::Number(number);
    }
    if value.is_bigint() {
        let mut text = console_text(vm, value);
        if text.last() == Some(&b'n') {
            text.pop();
        }
        let mut serialized = JsonObject::default();
        serialized.set("type", Json::string("BigInt"));
        serialized.set("text", Json::String(text));
        return Json::Object(serialized);
    }
    Json::String(console_text(vm, value))
}

pub(crate) fn attach_content_script_console(vm: &Vm, realm: Gc<Realm>) {
    let console = realm.intrinsics().console_object(vm).console();
    console.set_client(ConsoleClient::create(vm, console, &CONTENT_SCRIPT_CONSOLE_METHODS));
}

static CONTENT_SCRIPT_CONSOLE_METHODS: ConsoleClientMethods = ConsoleClientMethods {
    printer: content_script_printer,
    wants_table: |_| false,
    add_css_style_to_current_message: |_, _| {},
    report_exception,
    clear: |_| {},
    end_group,
};

fn content_script_printer<'vm>(
    client: &ConsoleClient,
    vm: &'vm Vm,
    level: ConsoleLogLevel,
    arguments: ConsolePrinterArguments<'vm>,
) -> ThrowCompletionOr<Value> {
    let Some(console) = devtools_console_of_client(client) else {
        return Ok(Value::UNDEFINED);
    };
    let arguments = match arguments {
        ConsolePrinterArguments::Values(values) => values
            .values()
            .iter()
            .take(100)
            .map(|&value| {
                // FIXME: Give isolated worlds their own object tables for live previews.
                if value.is_object() {
                    Json::string(value.as_object().class().class_name())
                } else {
                    serialize_console_value(vm, value)
                }
            })
            .collect(),
        ConsolePrinterArguments::Group(group) => vec![Json::String(Utf16View::of_string(&group.label).to_wtf8())],
        ConsolePrinterArguments::Trace(trace) => {
            console.send_trace(&trace);
            return Ok(Value::UNDEFINED);
        }
    };
    let range = vm.innermost_source_range();
    let location = range.as_ref().map(|range| StackFrame {
        function: None,
        file: Some(range.filename().into()),
        line: Some(range.start.line as usize),
        column: Some(range.start.column as usize),
    });
    let level = if level == ConsoleLogLevel::Table {
        ConsoleLogLevel::Log
    } else {
        level
    };
    console.send_log(level, Destination::BufferAndClient, arguments, location);
    Ok(Value::UNDEFINED)
}

// 2.3. Printer(logLevel, args[, options]), https://console.spec.whatwg.org/#printer
fn printer<'vm>(
    client: &ConsoleClient,
    vm: &'vm Vm,
    log_level: ConsoleLogLevel,
    arguments: ConsolePrinterArguments<'vm>,
) -> ThrowCompletionOr<Value> {
    let devtools_console = devtools_console_of_client(client);

    let argument_values = match arguments {
        ConsolePrinterArguments::Trace(trace) => {
            crate::html::debug_output::output_debug_message(log_level, Utf16View::of_string(&trace.label));
            if let Some(devtools_console) = devtools_console {
                devtools_console.send_trace(&trace);
            }
            return Ok(Value::UNDEFINED);
        }
        ConsolePrinterArguments::Group(group) => {
            crate::html::debug_output::output_debug_message(log_level, Utf16View::of_string(&group.label));
            if let Some(devtools_console) = devtools_console {
                let label = Utf16View::of_string(&group.label).to_wtf8();
                devtools_console.send_log(log_level, Destination::BufferAndClient, vec![Json::String(label)], None);
            }
            return Ok(Value::UNDEFINED);
        }
        ConsolePrinterArguments::Values(values) => values,
    };
    let values = argument_values.values();
    let is_table = log_level == ConsoleLogLevel::Table && values.first().is_some_and(|value| value.is_object());

    const MAX_OUTPUT_LENGTH: usize = 8192;
    const MAX_ARGUMENT_COUNT: usize = 100;

    let mut buffered_arguments = Vec::new();
    let mut output_builder = Utf16StringBuilder::new();
    let argument_count = values.len().min(MAX_ARGUMENT_COUNT);
    for (index, value) in values[..argument_count].iter().copied().enumerate() {
        if output_builder.len() >= MAX_OUTPUT_LENGTH {
            output_builder.append_ascii(" ...");
            buffered_arguments.push(Json::string("..."));
            break;
        }
        let serialized = serialize_console_value(vm, value);
        let text = match (&serialized, value.is_object()) {
            (Json::String(text), true) => text.clone(),
            _ => console_text(vm, value),
        };
        if index > 0 {
            output_builder.append_ascii(" ");
        }
        let utf16_text = Utf16String::from_utf8(&String::from_utf8_lossy(&text));
        let remaining = MAX_OUTPUT_LENGTH - output_builder.len();
        let utf16_view = Utf16View::of_string(&utf16_text);
        let text_length = utf16_view.length_in_code_units();
        output_builder.append(utf16_view.substring_view(0, text_length.min(remaining)));
        if is_table {
            buffered_arguments.push(Json::string("Object"));
        } else if value.is_object() && element_summary(value).is_none() {
            buffered_arguments.push(Json::string(value.as_object().class().class_name()));
        } else {
            buffered_arguments.push(serialized);
        }
        if text_length > remaining || (index + 1 == argument_count && argument_count < values.len()) {
            output_builder.append_ascii(" ...");
            buffered_arguments.push(Json::string("..."));
            break;
        }
    }
    let output = output_builder.into_utf16_string();
    crate::html::debug_output::output_debug_message(log_level, Utf16View::of_string(&output));

    let Some(devtools_console) = devtools_console else {
        return Ok(Value::UNDEFINED);
    };

    // The history keeps primitive values and object summaries, without retaining objects or their properties.
    devtools_console.send_log(
        if is_table { ConsoleLogLevel::Log } else { log_level },
        Destination::BufferOnly,
        buffered_arguments,
        None,
    );

    // A DevTools client that takes the messages gets grips for the objects instead, which it may expand.
    if !devtools_console.takes_messages() {
        return Ok(Value::UNDEFINED);
    }

    let serialized_arguments = if is_table {
        devtools_console
            .logged_objects
            .serialize_console_table_arguments(vm, values[0].as_object())
    } else {
        devtools_console.logged_objects.serialize_message_arguments(vm, &values)
    };
    devtools_console.send_log(log_level, Destination::ClientOnly, serialized_arguments, None);
    Ok(Value::UNDEFINED)
}

fn report_exception(
    client: &ConsoleClient,
    name: Utf16View<'_>,
    message: Utf16View<'_>,
    error_data: &ErrorData,
    in_promise: bool,
) {
    let Some(devtools_console) = devtools_console_of_client(client) else {
        return;
    };

    let trace = error_data
        .traceback()
        .iter()
        .filter_map(|frame| {
            let (filename, line, column) = frame.source_position();
            let function = (!frame.function_name.is_empty()).then(|| (&frame.function_name).into());
            let has_file = !filename.is_empty() || line != 0 || column != 0;
            (function.is_some() || has_file).then(|| StackFrame {
                function,
                file: has_file.then(|| filename.to_utf8().into()),
                line: has_file.then_some(line as usize),
                column: has_file.then_some(column as usize),
            })
        })
        .collect();
    devtools_console.send(ConsoleMessage::Error(ConsoleError {
        name: name.to_utf8().into(),
        message: message.to_utf8().into(),
        trace,
        inside_promise: in_promise,
    }));
}

fn end_group(client: &ConsoleClient) {
    if let Some(devtools_console) = devtools_console_of_client(client) {
        devtools_console.send(ConsoleMessage::GroupEnd(ConsoleGroupEnd {}));
    }
}

/// The console whose helpers the this value is the object of, or a TypeError.
fn this_console(vm: &Vm, console: DevToolsConsoleRef) -> ThrowCompletionOr<DevToolsConsoleRef> {
    let this_value = vm.this_value();
    if this_value.is_object() && this_value.as_object() == console.binding_object {
        return Ok(console);
    }
    vm.throw_completion(
        ErrorKind::TypeError,
        ErrorType::NotAnObjectOfType,
        &[&"ConsoleGlobalEnvironmentExtensions"],
    )
}

/// The node that the second argument of $ and $$ is, which they query instead of the document, if it is given.
fn parent_node_argument(vm: &Vm, console: &DevToolsConsole) -> ThrowCompletionOr<DomNode> {
    if vm.argument_count() <= 1 {
        // NB: The helpers query the document that the Window has when they are called, which is another one than
        //     the document of the console once the Window is reused for a navigation.
        let document = realm_window_associated_document(console.binding_object.shape().realm());
        return Ok(document.node());
    }
    let argument = vm.argument(1);
    if argument.is_object() {
        let object = argument.as_object();
        for class in [
            NodeClassId::Element,
            NodeClassId::Document,
            NodeClassId::DocumentFragment,
        ] {
            if let Some(node) = DomNode::of_wrapper(&object, class) {
                return Ok(node);
            }
        }
    }
    vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"Node"])
}

/// Throws the exception for a selectors string that does not parse in the realm of the helpers.
#[cold]
fn throw_invalid_selectors<T>(vm: &Vm, console: &DevToolsConsole, error: InvalidSelectors) -> ThrowCompletionOr<T> {
    let realm = console.binding_object.shape().realm();
    Err(with_call_context(vm, realm, |cx| invalid_selectors(error).throw(cx)))
}

fn wrap_node(console: &DevToolsConsole, node: &NodeCell) -> Value {
    Value::from_object(wrap_node_in_realm(console.binding_object.shape().realm(), node))
}

// $0, the DOM node currently selected in the inspector
fn inspected_node_getter(vm: &Vm, console: &DevToolsConsoleRef) -> ThrowCompletionOr<Value> {
    let console = this_console(vm, *console)?;
    let document = realm_window_associated_document(console.binding_object.shape().realm());
    Ok(inspected_node_in(&document).map_or(Value::UNDEFINED, |node| wrap_node(&console, node.cell())))
}

// $_, the value of the most recent expression entered into the console
fn most_recent_result_getter(vm: &Vm, console: &DevToolsConsoleRef) -> ThrowCompletionOr<Value> {
    let console = this_console(vm, *console)?;
    Ok(console.most_recent_result.get())
}

// $(selector, element), equivalent to `(element || document).querySelector(selector)`
fn query_selector_function(vm: &Vm, console: &DevToolsConsoleRef) -> ThrowCompletionOr<Value> {
    let console = this_console(vm, *console)?;
    let selectors = vm.argument(0).to_utf16_string(vm)?;
    let node = parent_node_argument(vm, &console)?;
    match dom_bindings::query_selector(on_main_thread(vm), node.cell(), &selectors) {
        Ok(element) => Ok(element.map_or(Value::NULL, |element| wrap_node(&console, element.cell()))),
        Err(error) => throw_invalid_selectors(vm, &console, error),
    }
}

// $$(selector, element), equivalent to `(element || document).querySelectorAll(selector)`
fn query_selector_all_function(vm: &Vm, console: &DevToolsConsoleRef) -> ThrowCompletionOr<Value> {
    let console = this_console(vm, *console)?;
    let selectors = vm.argument(0).to_utf16_string(vm)?;
    let node = parent_node_argument(vm, &console)?;
    let wrapped_nodes = MarkedVec::new(vm);
    let result = dom_bindings::with_query_selector_all(on_main_thread(vm), node.cell(), &selectors, |elements| {
        for element in elements.as_slice() {
            wrapped_nodes.push(wrap_node(&console, element.cell()));
        }
    });
    if let Err(error) = result {
        return throw_invalid_selectors(vm, &console, error);
    }
    let realm = console.binding_object.shape().realm();
    Ok(Value::from_object(Array::create_from_list(vm, realm, &wrapped_nodes)))
}

#[derive(Trace)]
struct InspectedNode {
    console: DevToolsConsoleRef,
}

impl NativeClosure for InspectedNode {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        inspected_node_getter(vm, &self.console)
    }
}

#[derive(Trace)]
struct MostRecentResult {
    console: DevToolsConsoleRef,
}

impl NativeClosure for MostRecentResult {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        most_recent_result_getter(vm, &self.console)
    }
}

#[derive(Trace)]
struct QuerySelector {
    console: DevToolsConsoleRef,
}

impl NativeClosure for QuerySelector {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        query_selector_function(vm, &self.console)
    }
}

#[derive(Trace)]
struct QuerySelectorAll {
    console: DevToolsConsoleRef,
}

impl NativeClosure for QuerySelectorAll {
    fn call(&self, vm: &Vm) -> ThrowCompletionOr<Value> {
        query_selector_all_function(vm, &self.console)
    }
}

fn define_accessor(vm: &Vm, console: DevToolsConsoleRef, name: &str, getter: impl NativeClosure) {
    let realm = console.binding_object.shape().realm();
    let key = PropertyKey::from_utf8(name);
    let getter = NativeFunction::create_closure(vm, getter, 0, &key, Some(realm), Some("get"));
    console
        .binding_object
        .define_direct_accessor(vm, &key, Some(getter.upcast()), None, PropertyAttributes::new(0));
}

fn define_function(vm: &Vm, console: DevToolsConsoleRef, name: &str, behaviour: impl NativeClosure) {
    let realm = console.binding_object.shape().realm();
    let key = PropertyKey::from_utf8(name);
    let function = NativeFunction::create_closure(vm, behaviour, 2, &key, Some(realm), None);
    console
        .binding_object
        .define_direct_property(vm, &key, Value::from_object(function), DEFAULT_ATTRIBUTES);
}

/// A new DevTools console of the document, whose helpers and client belong to the realm of the document's relevant
/// settings object.
fn create(vm: &Vm, document: &CppDocument) -> DevToolsConsoleRef {
    let realm = document.relevant_settings_object().realm();
    let console = realm.intrinsics().console_object(vm).console();
    let client = ConsoleClient::create(vm, console, &DEVTOOLS_CONSOLE_CLIENT_METHODS);
    let binding_object = Object::create(vm, realm, None);
    let devtools_console = DEVTOOLS_CONSOLE_CLASS.allocate(vm, |_| DevToolsConsole {
        document: document.clone(),
        client,
        binding_object,
        most_recent_result: RecordedCell::new(Value::UNDEFINED),
        object_table: OwnedObjectTable::default(),
        logged_objects: LoggedObjects::default(),
    });

    define_accessor(
        vm,
        devtools_console,
        "$0",
        InspectedNode {
            console: devtools_console,
        },
    );
    define_accessor(
        vm,
        devtools_console,
        "$_",
        MostRecentResult {
            console: devtools_console,
        },
    );
    define_function(
        vm,
        devtools_console,
        "$",
        QuerySelector {
            console: devtools_console,
        },
    );
    define_function(
        vm,
        devtools_console,
        "$$",
        QuerySelectorAll {
            console: devtools_console,
        },
    );

    devtools_console
}

/// Makes the DevTools console of the document, which became active in a navigable of a tab, the client of the console of
/// its realm. An iframe's document logs to the tab's console too.
// NB: Only an active document has its console read, so a document gets one when it becomes active, and the many documents
//     that never do (such as those DOMParser creates) never incur one.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_attach_devtools_console(document: &LentCppCell<cpp_class::Document>) {
    let vm = document.vm();
    let document = CppDocument::from_lent(document);
    let page = PageState::of_document(&document);
    if page.client.connection_to_browser().is_none() {
        return;
    }
    if document
        .navigable()
        .is_some_and(|navigable| navigable.is_top_level_traversable())
    {
        page.show_console_of_top_level_document(document.cross_process_id());
    }

    let devtools_console = devtools_console_of(&document).unwrap_or_else(|| {
        let devtools_console = create(vm, &document);
        // SAFETY: The document is live, and so is the console, which the document keeps alive from then on.
        unsafe { web_dom_document_set_devtools_console(document.as_ptr(), devtools_console.as_non_null().cast()) };
        devtools_console
    });
    let realm = devtools_console.binding_object.shape().realm();
    let console = realm.intrinsics().console_object(vm).console();
    console.set_client(devtools_console.client);
}
