/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The debugger of the scripts of the window agent: this attaches the debugger of the VM for the debuggers of the pages
//! (page/debugger.rs), hands them its pauses, and serves the frames of the paused stack while they wait for DevTools to
//! resume.

use core::cell::{Cell, Ref};

use ak::{Utf16String, Utf16StringBuilder};
use libipc_rust::wire::{Decode, Encode};
use libjs_rust::api::{
    Debugger, DebuggerPauseInfo, DeclarativeEnvironment, Environment, ExecutionContext, FunctionEnvironment,
    GlobalEnvironment, MarkedVec, ObjectEnvironment, PropertyKey, Root, UpdateOriginalBindings, Utf16View, Value, Vm,
    length_of_array_like,
};

use crate::html::devtools_console::serialize_console_value;
use crate::html::devtools_object_table::OwnedObjectTable;
use crate::infra::json::JsonValue;
use crate::ipc_types::{
    WebView_DebuggerBinding as DebuggerBinding, WebView_DebuggerEnvironment as DebuggerEnvironment,
    WebView_DebuggerObjectProperties as ObjectProperties, WebView_DebuggerValue as DebuggerValue,
};

/// Laid out on the wire as WebView::DebuggerEnvironmentType.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum EnvironmentType {
    Block,
    Function,
    Object,
}

/// What the debugger knows while it is paused: the pause, and the objects that DevTools may expand, which live until it
/// resumes.
pub(crate) struct Paused<'a> {
    pub(crate) pause: &'a DebuggerPauseInfo<'a>,
    objects: Root<'static, OwnedObjectTable>,
}

thread_local! {
    // NB: Points to the Paused on the stack of the pause callback while the debugger is paused.
    static PAUSED: Cell<*const Paused<'static>> = const { Cell::new(core::ptr::null()) };
}

/// Runs the steps with what the debugger knows while it is paused, which it must be.
pub(crate) fn with_paused<R>(steps: impl FnOnce(&Vm, &Paused<'_>) -> R) -> R {
    let paused = PAUSED.with(Cell::get);
    // SAFETY: The pause callback points the slot to its Paused for as long as that lives, and clears it after.
    let paused = unsafe { paused.as_ref() }.expect("the debugger is paused");
    steps(Vm::of_this_thread(), paused)
}

/// The debugger of the VM, which must be attached.
pub(crate) fn debugger(vm: &Vm) -> Ref<'_, Debugger> {
    vm.debugger().expect("debugging is enabled")
}

/// Attaches the debugger of the VM, if it is not attached. The handler of its pauses must continue execution before it
/// returns.
pub(crate) fn enable(vm: &Vm, handle_pause: fn(&Vm, &Paused<'_>)) {
    if vm.debugging_enabled() {
        return;
    }
    vm.enable_debugging();
    debugger(vm).set_pause_callback(move |vm, pause| {
        let paused = Paused {
            pause,
            objects: Root::new(Vm::of_this_thread(), OwnedObjectTable::default()),
        };
        let previous = PAUSED.with(|slot| slot.replace((&raw const paused).cast()));
        handle_pause(vm, &paused);
        PAUSED.with(|slot| slot.set(previous));
    });
}

/// Detaches the debugger of the VM, which must not be paused, if it is attached.
pub(crate) fn disable(vm: &Vm) {
    if vm.debugging_enabled() {
        vm.disable_debugging();
    }
}

/// Removes the breakpoint of the ID, if the debugger is attached.
pub(crate) fn remove_breakpoint(id: u32) {
    if let Some(debugger) = Vm::of_this_thread().debugger() {
        debugger.remove_breakpoint(id);
    }
}

/// The most arguments that a logpoint logs.
const MAXIMUM_LOGPOINT_ARGUMENT_COUNT: u64 = 1000;

// NB: The frames of the paused stack go by their index, from the paused frame down.
impl Paused<'_> {
    pub(crate) fn frame(&self, frame: usize) -> &ExecutionContext {
        self.pause.execution_context(frame)
    }

    pub(crate) fn function_name(&self, frame: usize) -> Utf16String {
        self.frame(frame).function_name().into()
    }

    pub(crate) fn serialize(&self, vm: &Vm, value: Value) -> DebuggerValue {
        self.objects.get().serialize(vm, value)
    }

    /// Lists the prototype and the own properties of the object of the ID.
    pub(crate) fn properties_of_object(&self, vm: &Vm, object_id: u64) -> Result<ObjectProperties, &'static str> {
        self.objects.get().properties_for_object(vm, object_id)
    }

    pub(crate) fn this_value(&self, vm: &Vm, frame: usize) -> DebuggerValue {
        let this_value = self.frame(frame).this_value.get();
        let this_value = if this_value.is_empty() {
            Value::UNDEFINED
        } else {
            this_value
        };
        self.serialize(vm, this_value)
    }

    /// The arguments that the call of the frame passed.
    pub(crate) fn arguments(&self, vm: &Vm, frame: usize) -> Vec<DebuggerValue> {
        let context = self.frame(frame);
        let arguments = context.arguments();
        let passed = (context.passed_argument_count.get() as usize).min(arguments.len());
        let passed_arguments = MarkedVec::new(vm);
        for argument in &arguments[..passed] {
            passed_arguments.push(argument.get());
        }
        let passed_arguments = passed_arguments.values();
        passed_arguments
            .iter()
            .map(|argument| self.serialize(vm, *argument))
            .collect()
    }

    /// Evaluates the source text in the frame, as a direct eval. The error is what it threw.
    pub(crate) fn evaluate(&self, vm: &Vm, frame: usize, source_text: &Utf16String) -> Result<Value, Value> {
        let execution_context = self.frame(frame);
        // NB: A frame of a native function runs no executable, so there is nothing to evaluate in. This reads as
        //     throwing undefined.
        if execution_context.source_code().is_none() {
            return Err(Value::UNDEFINED);
        }
        debugger(vm)
            .evaluate_in_frame(
                vm,
                execution_context,
                Utf16View::of_string(source_text),
                UpdateOriginalBindings::Yes,
            )
            .map_err(|throw| throw.value())
    }

    /// The arguments of the message of a logpoint, whose log value is a list of expressions in the frame, or the text of
    /// the error that evaluating them gave.
    pub(crate) fn logpoint_arguments(
        &self,
        vm: &Vm,
        frame: usize,
        log_value: &Utf16String,
    ) -> Result<Vec<JsonValue>, String> {
        let error_text =
            |exception: Value| Utf16View::of_string(&exception.to_utf16_string_without_side_effects()).to_utf8();

        let mut expression = Utf16StringBuilder::new();
        expression.append_ascii("[");
        expression.append(Utf16View::of_string(log_value));
        expression.append_ascii("]");
        let value = self
            .evaluate(vm, frame, &expression.into_utf16_string())
            .map_err(error_text)?;
        if !value.is_object() {
            return Err("Logpoint expression did not produce an argument list".to_string());
        }
        let array = value.as_object();
        let length = length_of_array_like(vm, &array).map_err(|throw| error_text(throw.value()))?;
        let arguments = MarkedVec::new(vm);
        for index in 0..length.min(MAXIMUM_LOGPOINT_ARGUMENT_COUNT) {
            let argument = array
                .get(vm, &PropertyKey::from_number(index))
                .map_err(|throw| error_text(throw.value()))?;
            arguments.push(argument);
        }
        let arguments = arguments.values();
        Ok(arguments
            .iter()
            .map(|argument| JsonValue(serialize_console_value(vm, *argument).into()))
            .collect())
    }

    /// The environments of the frame, from its own scope out to the global object, with the IDs that this takes.
    pub(crate) fn environments(
        &self,
        vm: &Vm,
        frame: usize,
        mut take_id: impl FnMut() -> u64,
    ) -> Vec<DebuggerEnvironment> {
        let binding = |name: Utf16String, value: Value, writable: bool| DebuggerBinding {
            name: (&name).into(),
            value: self.serialize(vm, value),
            writable,
        };
        let bindings_of = |environment: &DeclarativeEnvironment| {
            let names = environment.bindings().into_iter();
            names
                .map(|name| {
                    // NB: A module environment asserts that only strict code reads its bindings, and how a declarative
                    //     environment reads a binding doesn't otherwise depend on strictness.
                    let value = environment.get_binding_value(vm, &name, true).unwrap_or(Value::EMPTY);
                    let writable = environment.binding_is_mutable_by_name(&name);
                    binding(name.into(), value, writable)
                })
                .collect()
        };

        let mut environments = Vec::new();
        let mut append = |function_name: Option<Utf16String>, object: Option<Value>, bindings| {
            environments.push(DebuggerEnvironment {
                id: take_id(),
                r#type: match (&function_name, object) {
                    (_, Some(_)) => EnvironmentType::Object,
                    (Some(_), None) => EnvironmentType::Function,
                    (None, None) => EnvironmentType::Block,
                },
                parent_id: None,
                function_name: function_name.as_ref().map(Into::into),
                object: object.map(|object| self.serialize(vm, object)),
                bindings,
            });
        };

        let context = self.frame(frame);
        if context.source_code().is_some() {
            let bindings = debugger(vm).bindings_for_frame(vm, context);
            let bindings = bindings.values();
            if !bindings.is_empty() {
                let bindings = bindings
                    .iter()
                    .map(|frame_binding| {
                        binding(
                            (&frame_binding.name).into(),
                            frame_binding.value,
                            frame_binding.is_mutable,
                        )
                    })
                    .collect();
                append(Some(self.function_name(frame)), None, bindings);
            }
        }

        let mut environment = context.lexical_environment.get();
        while let Some(current) = environment {
            if let Some(global_environment) = current.downcast_ref::<GlobalEnvironment>() {
                append(None, None, bindings_of(&global_environment.declarative_record()));
                let global_this_value = Value::from_object(global_environment.global_this_value());
                append(None, Some(global_this_value), Vec::new());
            } else if let Some(declarative_environment) = current.as_declarative_environment() {
                let function_name = current
                    .downcast_ref::<FunctionEnvironment>()
                    .map(|function_environment| function_environment.function_object().name_for_call_stack());
                append(function_name, None, bindings_of(declarative_environment));
            } else if let Some(object_environment) = current.downcast_ref::<ObjectEnvironment>() {
                let binding_object = Value::from_object(object_environment.binding_object());
                append(None, Some(binding_object), Vec::new());
            }
            environment = Environment::outer_environment(&current);
        }

        for index in 1..environments.len() {
            environments[index - 1].parent_id = Some(environments[index].id);
        }
        environments
    }
}
