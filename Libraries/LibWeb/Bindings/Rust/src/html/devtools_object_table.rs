/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The values that DevTools shows, and the previews of the objects it refers to by ID, which this serializes. A table of
//! the objects keeps them.

use core::cell::{Cell, RefCell};
use std::collections::HashMap;

use ak::Utf16String;
use libipc_rust::wire::{Decode, Encode};
use libjs_rust::api::{
    Array, Date, Error, FunctionObject, Gc, GcRefCell, Map, MarkedVec, NativeFunction, Object, PrintContext,
    PropertyKey, ProxyObject, RegExpObject, Set, Trace, Utf16View, Value, Vm, call, print,
};
use libweb_rust::dom::attributes::element_namespace;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::dom::node_directory::unique_id_of;

use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::dom::collection::{is_html_collection, is_node_list};
use crate::infra::json::JsonValue;
use crate::ipc_types::{
    WebView_DebuggerObjectProperties as DebuggerObjectProperties, WebView_DebuggerProperty as DebuggerProperty,
    WebView_DebuggerValue as DebuggerValue,
};
use crate::trusted_types::trusted_type_policy_factory::HTML_NAMESPACE;
use crate::webdriver::json::{Json, JsonObject};

/// How many items, entries, or properties a preview lists, which is all a console shows of an object before it's
/// expanded.
const PREVIEW_ITEM_COUNT: usize = 10;

/// A preview lists what its object holds only for the object a value is, and not for those it holds, so a preview stays
/// one level deep: An array of elements shows each element's name, but an array of arrays shows only their lengths.
const MAX_PREVIEW_DEPTH: u8 = 1;

/// How many rows of a console.table() message a client is given.
const MAX_CONSOLE_TABLE_ROWS: u32 = 1000;

/// Laid out on the wire as WebView::DebuggerValueType.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub(crate) enum DebuggerValueType {
    #[default]
    Undefined,
    Null,
    Boolean,
    Number,
    String,
    BigInt,
    Object,
    Uninitialized,
}

/// A value as DevTools shows it, a WebView::DebuggerValue.
enum Serialized {
    Undefined,
    Null,
    Uninitialized,
    Boolean(bool),
    Number(f64),
    String(Utf16String),
    BigInt(Utf16String),
    Object {
        object_id: u64,
        object_class: &'static str,
        grip_fields: Option<JsonObject>,
    },
}

pub(crate) fn preview_text(text: Utf16View<'_>) -> Vec<u8> {
    const LIMIT: usize = 1024;
    let length = text.length_in_code_units();
    let mut prefix = text.substring_view(0, length.min(LIMIT)).to_wtf8();
    if length > LIMIT {
        prefix.extend_from_slice(b"...");
    }
    prefix
}

fn wtf8_of(string: &Utf16String) -> Vec<u8> {
    Utf16View::of_string(string).to_wtf8()
}

fn object_grip<const N: usize>(members: [(&str, Json); N]) -> JsonObject {
    let mut object = JsonObject::default();
    for (key, value) in members {
        object.set(key, value);
    }
    object
}

fn is_proxy(object: Gc<Object>) -> bool {
    object.downcast::<ProxyObject>().is_some()
}

/// The class that a client shows for an object: the one JS knows it by, rather than the name of the engine's class for
/// it.
fn class_name_of(object: Gc<Object>) -> &'static str {
    if object.is_function() {
        return "Function";
    }

    let class_name = object.class().class_name();
    if object.downcast::<RegExpObject>().is_some() {
        return "RegExp";
    }
    if is_proxy(object) {
        return "Proxy";
    }
    for wrapper in [
        "BigIntObject",
        "BooleanObject",
        "NumberObject",
        "StringObject",
        "SymbolObject",
    ] {
        if class_name == wrapper {
            return &class_name[..class_name.len() - "Object".len()];
        }
    }
    if class_name.ends_with("Prototype") {
        // Of the built-in prototypes, only Array.prototype is an array, and Function.prototype a function.
        if class_name == "ArrayPrototype" {
            return "Array";
        }
        return "Object";
    }
    class_name
}

/// The value of a property as reading it produces, but without running any script: A getter written in script, or a
/// proxy along the way, leaves the property unread.
fn read_property_without_running_script(vm: &Vm, object: Gc<Object>, key: &PropertyKey) -> Option<Value> {
    let mut holder = Some(object);
    while let Some(current) = holder {
        if is_proxy(current) {
            return None;
        }

        let descriptor = current.internal_get_own_property(vm, key).ok()?;
        if let Some(property) = descriptor {
            if property.is_data_descriptor() {
                return Some(property.value.unwrap_or(Value::UNDEFINED));
            }

            let getter = Value::from_object(property.get.flatten()?);
            getter.as_object().downcast::<NativeFunction>()?;

            return call(vm, getter, Value::from_object(object), &[]).ok();
        }

        holder = current.internal_get_prototype_of(vm).ok()?;
    }

    Some(Value::UNDEFINED)
}

fn read_named_property_without_running_script(vm: &Vm, object: Gc<Object>, name: &str) -> Option<Value> {
    read_property_without_running_script(vm, object, &PropertyKey::from(&Utf16String::from_utf8(name)))
}

/// The length of an array, or of a list of nodes, whose items a preview lists by index.
fn array_like_length(vm: &Vm, object: Gc<Object>) -> Option<u32> {
    if object.downcast::<Array>().is_none() && !is_node_list(object) && !is_html_collection(object) {
        return None;
    }

    let length = read_named_property_without_running_script(vm, object, "length")?;
    if !length.is_number() {
        return None;
    }
    Some(length.as_f64() as u32)
}

/// The text that a console prints for a value, compactly.
pub(crate) fn compact_text(vm: &Vm, value: Value) -> Vec<u8> {
    let mut text = Vec::new();
    let mut context = PrintContext {
        vm,
        stream: &mut text,
        strip_ansi: true,
        raw_strings: false,
        compact: true,
    };
    print(value, &mut context).expect("printing to memory does not fail");
    text
}

fn length_json(length: usize) -> Json {
    Json::Integer(i64::try_from(length).expect("a length fits in an i64"))
}

/// A table of the objects that DevTools refers to by ID, which names each object it is given by an ID it keeps.
trait ObjectTable {
    /// The ID of the object in the table, which the table keeps from then on.
    fn id_for_object(&self, object: Gc<Object>) -> u64;

    fn serialize_value(&self, vm: &Vm, value: Value, depth: u8) -> Serialized {
        if value.is_empty() {
            return Serialized::Uninitialized;
        }
        if value.is_undefined() {
            return Serialized::Undefined;
        }
        if value.is_null() {
            return Serialized::Null;
        }
        if value.is_boolean() {
            return Serialized::Boolean(value.as_bool());
        }
        if value.is_number() {
            return Serialized::Number(value.as_f64());
        }
        if value.is_string() {
            return Serialized::String(value.as_string().utf16_string());
        }
        if value.is_bigint() {
            return Serialized::BigInt(value.as_bigint().to_utf16_string());
        }
        if value.is_symbol() {
            // FIXME: Represent symbols with dedicated SymbolActors instead of converting them to strings.
            return Serialized::String(value.to_utf16_string_without_side_effects());
        }

        assert!(value.is_object());
        let object = value.as_object();
        let object_id = self.id_for_object(object);
        let object_class = class_name_of(object);
        let grip_fields = (depth <= MAX_PREVIEW_DEPTH).then(|| self.grip_fields_for_object(vm, object, depth));
        Serialized::Object {
            object_id,
            object_class,
            grip_fields,
        }
    }

    /// A value as a grip inside another grip's fields. An object is named by its ID, which the DevTools server swaps
    /// for an object actor.
    fn grip_value(&self, vm: &Vm, value: Value, depth: u8) -> Json {
        if value.is_bigint() || value.is_symbol() {
            let text = compact_text(vm, value);
            if value.is_symbol() {
                return Json::String(text);
            }
            return Json::Object(object_grip([
                ("type", Json::string("BigInt")),
                ("text", Json::String(text)),
            ]));
        }

        let type_grip = |grip_type: &str| Json::Object(object_grip([("type", Json::string(grip_type))]));
        match self.serialize_value(vm, value, depth) {
            Serialized::Undefined => type_grip("undefined"),
            Serialized::Null | Serialized::Uninitialized => type_grip("null"),
            Serialized::Boolean(boolean) => Json::Boolean(boolean),
            Serialized::Number(number) => {
                if number.is_nan() {
                    return type_grip("NaN");
                }
                if number.is_infinite() {
                    return type_grip(if number < 0.0 { "-Infinity" } else { "Infinity" });
                }
                if number == 0.0 && number.is_sign_negative() {
                    return type_grip("-0");
                }
                Json::Number(number)
            }
            Serialized::String(text) => Json::String(preview_text(Utf16View::of_string(&text))),
            Serialized::BigInt(text) => Json::Object(object_grip([
                ("type", Json::string("BigInt")),
                ("text", Json::String(wtf8_of(&text))),
            ])),
            Serialized::Object {
                object_id,
                object_class,
                grip_fields,
            } => {
                let mut grip = grip_fields.unwrap_or_default();
                grip.set("type", Json::string("object"));
                grip.set(
                    "objectId",
                    Json::Integer(i64::try_from(object_id).expect("an object ID fits in an i64")),
                );
                grip.set("class", Json::string(object_class));
                Json::Object(grip)
            }
        }
    }

    fn grip_value_or_undefined(&self, vm: &Vm, value: Option<Value>, depth: u8) -> Json {
        self.grip_value(vm, value.unwrap_or(Value::UNDEFINED), depth)
    }

    fn grip_fields_for_object(&self, vm: &Vm, object: Gc<Object>, depth: u8) -> JsonObject {
        let mut fields = JsonObject::default();
        let mut preview = JsonObject::default();
        let lists_contents = depth < MAX_PREVIEW_DEPTH;

        if let Some(node) = DomNode::of_wrapper(&object, NodeClassId::Node) {
            return grip_fields_of_node(node);
        }

        if let Some(length) = array_like_length(vm, object) {
            preview.set("kind", Json::string("ArrayLike"));
            preview.set("length", Json::Integer(i64::from(length)));
            if lists_contents {
                let mut items = Vec::new();
                for index in 0..length.min(PREVIEW_ITEM_COUNT as u32) {
                    let item = read_property_without_running_script(vm, object, &PropertyKey::from(index));
                    items.push(self.grip_value_or_undefined(vm, item, depth + 1));
                }
                preview.set("items", Json::Array(items));
            }
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if let Some(set) = object.downcast::<Set>() {
            preview.set("kind", Json::string("ArrayLike"));
            preview.set("length", length_json(set.set_size()));
            if lists_contents {
                let values = MarkedVec::new(vm);
                set.for_each_value(|value| {
                    if values.len() < PREVIEW_ITEM_COUNT {
                        values.push(value);
                    }
                });
                let items = values
                    .values()
                    .iter()
                    .map(|value| self.grip_value(vm, *value, depth + 1))
                    .collect();
                preview.set("items", Json::Array(items));
            }
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if let Some(map) = object.downcast::<Map>() {
            preview.set("kind", Json::string("MapLike"));
            preview.set("size", length_json(map.map_size()));
            if lists_contents {
                let keys_and_values = MarkedVec::new(vm);
                map.for_each_entry(|key, value| {
                    if keys_and_values.len() < PREVIEW_ITEM_COUNT * 2 {
                        keys_and_values.push(key);
                        keys_and_values.push(value);
                    }
                });
                let mut entries = Vec::new();
                for index in (0..keys_and_values.len()).step_by(2) {
                    let key = self.grip_value_or_undefined(vm, keys_and_values.get(index), depth + 1);
                    let value = self.grip_value_or_undefined(vm, keys_and_values.get(index + 1), depth + 1);
                    entries.push(Json::Array(vec![key, value]));
                }
                preview.set("entries", Json::Array(entries));
            }
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if object.is_function() {
            let name = read_named_property_without_running_script(vm, object, "name");
            if let Some(name) = name.filter(|name| name.is_string()) {
                let function_name = preview_text(Utf16View::of_string(&name.as_string().utf16_string()));
                fields.set("name", Json::String(function_name.clone()));
                fields.set("displayName", Json::String(function_name));
            }
            return fields;
        }

        if let Some(date) = object.downcast::<Date>() {
            preview.set("timestamp", Json::Number(date.date_value()));
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if let Some(regexp) = object.downcast::<RegExpObject>() {
            let mut display_string = b"/".to_vec();
            display_string.extend(preview_text(Utf16View::of_string(&regexp.pattern())));
            display_string.push(b'/');
            display_string.extend(wtf8_of(&regexp.flags()));
            fields.set("displayString", Json::String(display_string));
            return fields;
        }

        if object.downcast::<Error>().is_some() {
            preview.set("kind", Json::string("Error"));
            for name in ["name", "message", "stack", "fileName", "lineNumber", "columnNumber"] {
                let value = read_named_property_without_running_script(vm, object, name);
                preview.set(name, self.grip_value_or_undefined(vm, value, depth + 1));
            }
            fields.set("preview", Json::Object(preview));
            return fields;
        }

        if is_proxy(object) {
            return fields;
        }

        let Ok(keys) = object.internal_own_property_keys(vm) else {
            return fields;
        };

        let mut own_properties = JsonObject::default();
        let mut own_properties_length = 0;
        let mut previewed_properties = 0;
        for key in keys.values().iter().copied() {
            if !key.is_string() {
                continue;
            }
            own_properties_length += 1;
            if !lists_contents || previewed_properties >= PREVIEW_ITEM_COUNT {
                continue;
            }
            previewed_properties += 1;

            let name = key.as_string().utf16_string();
            let Ok(Some(property)) = object.internal_get_own_property(vm, &PropertyKey::from(&name)) else {
                continue;
            };

            let mut serialized = JsonObject::default();
            if let Some(value) = property.value {
                serialized.set("value", self.grip_value(vm, value, depth + 1));
                serialized.set("writable", Json::Boolean(property.writable.unwrap_or(false)));
            } else {
                let accessor =
                    |function: Option<Option<Gc<FunctionObject>>>| function.flatten().map(Value::from_object);
                let getter = accessor(property.get);
                serialized.set("get", self.grip_value_or_undefined(vm, getter, depth + 1));
                let setter = accessor(property.set);
                serialized.set("set", self.grip_value_or_undefined(vm, setter, depth + 1));
            }
            serialized.set("configurable", Json::Boolean(property.configurable.unwrap_or(false)));
            serialized.set("enumerable", Json::Boolean(property.enumerable.unwrap_or(false)));
            own_properties.set_key(preview_text(Utf16View::of_string(&name)), Json::Object(serialized));
        }

        preview.set("kind", Json::string("Object"));
        preview.set("ownPropertiesLength", length_json(own_properties_length));
        if lists_contents {
            preview.set("ownProperties", Json::Object(own_properties));
            preview.set("ownSymbols", Json::Array(Vec::new()));
            preview.set("ownSymbolsLength", Json::Integer(0));
            preview.set("safeGetterValues", Json::Object(JsonObject::default()));
        }
        fields.set("ownPropertyLength", length_json(own_properties_length));
        fields.set("preview", Json::Object(preview));
        fields
    }

    /// The arguments of a console.table() message, in the shape a client builds its table from: The console's rows go
    /// in an ownProperties field of the first argument's grip, keyed by each row's index, with each row's own cells in
    /// an ownProperties field of its grip.
    /// https://console.spec.whatwg.org/#table
    fn console_table_arguments(&self, vm: &Vm, table_data: Gc<Object>) -> Vec<Json> {
        // The value of an own data property, read without running any script.
        let own_data_property = |object: Gc<Object>, key: &PropertyKey| -> Option<Value> {
            let property = object.internal_get_own_property(vm, key).ok()??;
            if !property.is_data_descriptor() {
                return None;
            }
            Some(property.value.unwrap_or(Value::UNDEFINED))
        };

        let rows_value = own_data_property(table_data, &PropertyKey::from(&Utf16String::from_utf8("rows")));
        let Some(rows_value) = rows_value.filter(|rows| rows.is_object()) else {
            return Vec::new();
        };
        let rows = rows_value.as_object();

        let mut table_rows = JsonObject::default();
        for row_index in 0..MAX_CONSOLE_TABLE_ROWS {
            let row_value = own_data_property(rows, &PropertyKey::from(row_index));
            let Some(row_value) = row_value.filter(|row| row.is_object()) else {
                break;
            };
            let row = row_value.as_object();

            let Ok(keys) = row.internal_own_property_keys(vm) else {
                continue;
            };

            // NB: A row can have thousands of cells, so the names seen so far say whether a cell replaces an earlier one.
            let mut cells = JsonObject::default();
            let mut cell_names = std::collections::HashSet::new();
            let mut index = Vec::new();
            for key_value in keys.values().iter().copied() {
                let Ok(key) = PropertyKey::from_value(vm, key_value) else {
                    continue;
                };
                let Some(cell) = own_data_property(row, &key) else {
                    continue;
                };

                let name = wtf8_of(&key_value.to_utf16_string_without_side_effects());
                if name == b"(index)" {
                    index = wtf8_of(&cell.to_utf16_string_without_side_effects());
                    continue;
                }

                let mut descriptor = JsonObject::default();
                descriptor.set("value", self.grip_value(vm, cell, 0));
                if cell_names.insert(name.clone()) {
                    cells.0.push((name, Json::Object(descriptor)));
                } else {
                    cells.set_key(name, Json::Object(descriptor));
                }
            }

            // A row's preview would repeat its cells, along with its index.
            let Json::Object(mut row_grip) = self.grip_value(vm, row_value, 0) else {
                unreachable!("the grip of an object is an object");
            };
            row_grip.remove("preview");
            row_grip.set("ownPropertyLength", length_json(cells.0.len()));
            row_grip.set("ownProperties", Json::Object(cells));

            let mut descriptor = JsonObject::default();
            descriptor.set("value", Json::Object(row_grip));
            table_rows.set_key(index, Json::Object(descriptor));
        }

        let Json::Object(mut table_grip) = self.grip_value(vm, rows_value, 0) else {
            unreachable!("the grip of an object is an object");
        };
        table_grip.set("ownProperties", Json::Object(table_rows));
        table_grip.set("preview", Json::Null);
        vec![Json::Object(table_grip)]
    }
}

/// The grip fields of a node.
fn grip_fields_of_node(node: DomNode) -> JsonObject {
    let cx = on_main_thread(Vm::of_this_thread());
    let cell = node.cell();
    let text = |text: &Utf16String| preview_text(Utf16View::of_string(text));

    let mut preview = JsonObject::default();
    preview.set("kind", Json::string("DOMNode"));
    preview.set("nodeType", Json::Integer(dom_bindings::node_type(cx, cell).into()));
    preview.set("isConnected", Json::Boolean(dom_bindings::is_connected(cx, cell)));

    let mut node_name = text(&dom_bindings::node_name(cx, cell));
    let class = node.class_id();
    if class.is_a(NodeClassId::Element) {
        // The nodeName of an HTML element is its tag name in uppercase, but a console writes the tag the way the
        // markup does.
        if element_namespace(cx, cell).is_some_and(|namespace| Utf16View::of_fly_string(&namespace) == HTML_NAMESPACE) {
            node_name.make_ascii_lowercase();
        }

        let attributes = dom_bindings::attribute_names_and_values(cx, cell);
        let mut previewed_attributes = JsonObject::default();
        for (name, value) in attributes.iter().take(PREVIEW_ITEM_COUNT) {
            previewed_attributes.set_key(text(&name.into()), Json::String(text(value)));
        }
        preview.set("attributes", Json::Object(previewed_attributes));
        preview.set("attributesLength", length_json(attributes.len()));
    } else if class.is_a(NodeClassId::CharacterData) {
        let data = dom_bindings::character_data_data(cx, cell);
        preview.set("textContent", Json::String(text(&data)));
    } else if class.is_a(NodeClassId::Document) {
        preview.set("location", Json::string(dom_bindings::document_url(cx, cell).as_str()));
    }
    preview.set("nodeName", Json::String(node_name));

    // The DevTools server completes this with the browsing context, so a client can select the node in its inspector.
    let mut content_dom_reference = JsonObject::default();
    content_dom_reference.set("id", Json::Integer(unique_id_of(cx, cell)));

    let mut fields = JsonObject::default();
    fields.set("contentDomReference", Json::Object(content_dom_reference));
    fields.set("preview", Json::Object(preview));
    fields
}

impl From<Serialized> for DebuggerValue {
    fn from(serialized: Serialized) -> Self {
        let mut value = Self::default();
        value.r#type = match serialized {
            Serialized::Undefined => DebuggerValueType::Undefined,
            Serialized::Null => DebuggerValueType::Null,
            Serialized::Uninitialized => DebuggerValueType::Uninitialized,
            Serialized::Boolean(boolean) => {
                value.boolean_value = boolean;
                DebuggerValueType::Boolean
            }
            Serialized::Number(number) => {
                value.number_value = number;
                DebuggerValueType::Number
            }
            Serialized::String(text) => {
                value.text = (&text).into();
                DebuggerValueType::String
            }
            Serialized::BigInt(text) => {
                value.text = (&text).into();
                DebuggerValueType::BigInt
            }
            Serialized::Object {
                object_id,
                object_class,
                grip_fields,
            } => {
                value.object_id = object_id;
                value.object_class = object_class.into();
                value.grip_fields = JsonValue(grip_fields.map_or(Json::Null, Json::Object).into());
                DebuggerValueType::Object
            }
        };
        value
    }
}

/// The prototype and the own properties of the object, which the table keeps.
fn properties_for_object(
    table: &impl ObjectTable,
    vm: &Vm,
    object: Gc<Object>,
) -> Result<DebuggerObjectProperties, &'static str> {
    // Reading the prototype or the properties of a proxy runs its traps, which can be page script.
    if is_proxy(object) {
        return Ok(DebuggerObjectProperties::default());
    }

    let serialize = |value: Value| DebuggerValue::from(table.serialize_value(vm, value, 0));
    let prototype = object
        .internal_get_prototype_of(vm)
        .map_err(|_| "Unable to inspect object prototype")?;
    let prototype = serialize(prototype.map_or(Value::NULL, Value::from_object));

    let own_property_keys = object
        .internal_own_property_keys(vm)
        .map_err(|_| "Unable to inspect object properties")?;
    let mut properties = Vec::new();
    for key in own_property_keys.values().iter().copied() {
        // FIXME: Expose symbol properties through a symbol iterator actor.
        if !key.is_string() {
            continue;
        }

        let name = key.as_string().utf16_string();
        let descriptor = object
            .internal_get_own_property(vm, &PropertyKey::from(&name))
            .map_err(|_| "Unable to inspect object property")?;
        let Some(descriptor) = descriptor else {
            continue;
        };

        let accessor = |function: Option<Option<Gc<FunctionObject>>>| {
            function
                .filter(|_| descriptor.value.is_none())
                .map(|function| serialize(function.map_or(Value::UNDEFINED, Value::from_object)))
        };
        properties.push(DebuggerProperty {
            name: (&name).into(),
            value: descriptor.value.map(serialize),
            getter: accessor(descriptor.get),
            setter: accessor(descriptor.set),
            writable: descriptor.writable.unwrap_or(false),
            enumerable: descriptor.enumerable.unwrap_or(false),
            configurable: descriptor.configurable.unwrap_or(false),
        });
    }
    Ok(DebuggerObjectProperties {
        prototype: Some(prototype),
        properties,
    })
}

/// A table of the objects that DevTools refers to by ID, which the cell that holds it keeps alive.
#[derive(Default, Trace)]
pub(crate) struct OwnedObjectTable {
    objects: GcRefCell<HashMap<u64, Gc<Object>>>,
    #[gc(untraced = "the objects are the ones that the map above holds")]
    object_ids: RefCell<HashMap<usize, u64>>,
}

thread_local! {
    // NB: Every table takes its IDs from one count, so an ID never names a different object: The table of a document's
    //     console starts over when the next document replaces it, and DevTools may still hold IDs from the last.
    static NEXT_OBJECT_ID: Cell<u64> = const { Cell::new(1) };
}

impl ObjectTable for OwnedObjectTable {
    fn id_for_object(&self, object: Gc<Object>) -> u64 {
        let address = object.as_ptr() as usize;
        if let Some(object_id) = self.object_ids.borrow().get(&address) {
            return *object_id;
        }
        let object_id = NEXT_OBJECT_ID.with(|next_object_id| {
            let object_id = next_object_id.get();
            next_object_id.set(object_id + 1);
            object_id
        });
        self.object_ids.borrow_mut().insert(address, object_id);
        self.objects.borrow_mut(Vm::of_this_thread()).insert(object_id, object);
        object_id
    }
}

impl OwnedObjectTable {
    pub(crate) fn contains(&self, object_id: u64) -> bool {
        self.objects.borrow().contains_key(&object_id)
    }

    pub(crate) fn clear(&self) {
        self.objects.borrow_mut(Vm::of_this_thread()).clear();
        self.object_ids.borrow_mut().clear();
    }

    /// The grip of the value, as a DevTools console shows it.
    pub(crate) fn grip(&self, vm: &Vm, value: Value) -> Json {
        self.grip_value(vm, value, 0)
    }

    /// Lists the prototype and the own properties of the object, which the table keeps from then on.
    pub(crate) fn properties_for_new_object(
        &self,
        vm: &Vm,
        object: Gc<Object>,
    ) -> Result<DebuggerObjectProperties, &'static str> {
        self.id_for_object(object);
        properties_for_object(self, vm, object)
    }

    /// The value as DevTools shows it.
    pub(crate) fn serialize(&self, vm: &Vm, value: Value) -> DebuggerValue {
        self.serialize_value(vm, value, 0).into()
    }

    /// Lists the prototype and the own properties of the object of the ID.
    pub(crate) fn properties_for_object(
        &self,
        vm: &Vm,
        object_id: u64,
    ) -> Result<DebuggerObjectProperties, &'static str> {
        // NB: Serializing the properties may add objects to the table.
        let object = self.objects.borrow().get(&object_id).copied();
        properties_for_object(self, vm, object.ok_or("Unable to locate object")?)
    }
}

/// How many messages the objects of one table of the logged objects belong to.
const MESSAGES_PER_TABLE: usize = 500;

/// The objects of the messages that a page logs to its console, which DevTools may expand. Only the latest messages keep
/// theirs, so a page that logs in a loop doesn't keep alive everything it ever logged: A message's objects go into the
/// current table, and once that holds MESSAGES_PER_TABLE messages, it replaces the previous table.
#[derive(Default, Trace)]
pub(crate) struct LoggedObjects {
    current_table: OwnedObjectTable,
    previous_table: OwnedObjectTable,
    #[gc(untraced)]
    messages_in_current_table: Cell<usize>,
}

impl LoggedObjects {
    fn start_message(&self) {
        if self.messages_in_current_table.get() == MESSAGES_PER_TABLE {
            // NB: The previous table takes the objects of the current one, which starts over.
            let vm = Vm::of_this_thread();
            core::mem::swap(
                &mut *self.current_table.objects.borrow_mut(vm),
                &mut *self.previous_table.objects.borrow_mut(vm),
            );
            self.current_table.object_ids.swap(&self.previous_table.object_ids);
            self.current_table.clear();
            self.messages_in_current_table.set(0);
        }
        self.messages_in_current_table
            .set(self.messages_in_current_table.get() + 1);
    }

    /// The grips of the arguments of a message, of which a client is given the first 100.
    pub(crate) fn serialize_message_arguments(&self, vm: &Vm, arguments: &[Value]) -> Vec<Json> {
        self.start_message();
        let preview_arguments = &arguments[..arguments.len().min(100)];
        let mut serialized_arguments: Vec<Json> = preview_arguments
            .iter()
            .map(|argument| self.current_table.grip_value(vm, *argument, 0))
            .collect();
        if preview_arguments.len() < arguments.len() {
            serialized_arguments.push(Json::string("..."));
        }
        serialized_arguments
    }

    // https://console.spec.whatwg.org/#table
    /// The arguments of a console.table() message, given the data that the console made of the table.
    pub(crate) fn serialize_console_table_arguments(&self, vm: &Vm, table_data: Gc<Object>) -> Vec<Json> {
        self.start_message();
        self.current_table.console_table_arguments(vm, table_data)
    }

    pub(crate) fn contains(&self, object_id: u64) -> bool {
        self.current_table.contains(object_id) || self.previous_table.contains(object_id)
    }

    pub(crate) fn properties_for_object(
        &self,
        vm: &Vm,
        object_id: u64,
    ) -> Result<DebuggerObjectProperties, &'static str> {
        if self.previous_table.contains(object_id) {
            return self.previous_table.properties_for_object(vm, object_id);
        }
        self.current_table.properties_for_object(vm, object_id)
    }

    pub(crate) fn clear(&self) {
        self.current_table.clear();
        self.previous_table.clear();
        self.messages_in_current_table.set(0);
    }
}
