/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The debuggers of the pages of this process, which DevTools drives: the breakpoints and the blackboxed sources of
//! each page, and the pause that one of them is in. They share the debugger of the VM (html/script_debugger.rs).

use core::cell::RefCell;
use std::collections::HashMap;

use ak::Utf16String;
use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::wire::{self, Decode, Encode};
use libjs_rust::api::{ConsoleLogLevel, PauseOnExceptions, PauseReason, ResumeMode, Utf16View, Vm};

use super::console::{ConsoleLogType, ConsoleMessage, Destination};
use super::state::{PageState, PageStateRef};
use crate::bindings::global_object::window_from_global_object;
use crate::dom::document::CppDocument;
use crate::html::script_debugger::{self, Paused, debugger, disable, enable, with_paused};
use crate::infra::json::{JsonValue, SerdeJsonValue};
use crate::ipc_types::web_content_client::messages::{DidPauseDebugger, DidResumeDebugger};
use crate::ipc_types::{
    Web_HTML_ScriptRegistryContent as ScriptContent, Web_HTML_ScriptRegistryDescription as ScriptDescription,
    Web_HTML_ScriptRegistryIdentifier as ScriptIdentifier, WebView_ConsoleLog as ConsoleLog,
    WebView_DebuggerBlackboxRange as BlackboxRange, WebView_DebuggerBreakpointLocation as BreakpointLocation,
    WebView_DebuggerBreakpointOptions as BreakpointOptions, WebView_DebuggerConfiguration as Configuration,
    WebView_DebuggerEnvironment as DebuggerEnvironment, WebView_DebuggerEvaluationResult as EvaluationResult,
    WebView_DebuggerFrame as DebuggerFrame, WebView_DebuggerLocation as DebuggerLocation,
    WebView_DebuggerObjectProperties as ObjectProperties, WebView_DebuggerPause as DebuggerPause,
    WebView_DebuggerSourcePosition as SourcePosition, WebView_StackFrame as StackFrame,
};

/// Laid out on the wire as WebView::DebuggerPauseReason.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum DebuggerPauseReason {
    Breakpoint,
    BreakpointConditionThrown,
    DebuggerStatement,
    Entry,
    Exception,
    ResumeLimit,
}

/// Laid out on the wire as WebView::DebuggerResumeMode.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum DebuggerResumeMode {
    Continue,
    StepInto,
    StepOut,
    StepOver,
}

/// Laid out on the wire as WebView::DebuggerBlackboxingOperation.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum BlackboxingOperation {
    Blackbox,
    Unblackbox,
}

unsafe extern "C" {
    /// Updates the rendering, and pauses the event loop of the main thread until the condition holds,
    /// https://html.spec.whatwg.org/multipage/webappapis.html#pause
    safe fn web_html_pause_main_thread_event_loop_until(condition: extern "C" fn() -> bool);
}

struct Breakpoint {
    location: BreakpointLocation,
    options: BreakpointOptions,
    /// The breakpoint of the debugger of the VM, which the pages of the process can share.
    id: u32,
}

/// The ranges of a source that the debugger does not pause in.
#[derive(Default)]
struct BlackboxedSource {
    is_fully_blackboxed: bool,
    blackboxed_ranges: Vec<BlackboxRange>,
    /// The ranges that it pauses in although the source is fully blackboxed.
    unblackboxed_ranges: Vec<BlackboxRange>,
}

impl BlackboxedSource {
    fn update(&mut self, ranges: Vec<BlackboxRange>, operation: BlackboxingOperation) {
        let blackboxes = operation == BlackboxingOperation::Blackbox;
        if ranges.is_empty() {
            *self = Self {
                is_fully_blackboxed: blackboxes,
                ..Self::default()
            };
            return;
        }
        let exceptions = if self.is_fully_blackboxed {
            &mut self.unblackboxed_ranges
        } else {
            &mut self.blackboxed_ranges
        };
        if blackboxes == self.is_fully_blackboxed {
            exceptions.retain(|range| !ranges.contains(range));
        } else {
            for range in ranges {
                if !exceptions.contains(&range) {
                    exceptions.push(range);
                }
            }
        }
    }

    fn is_empty(&self) -> bool {
        !self.is_fully_blackboxed && self.blackboxed_ranges.is_empty()
    }

    /// Whether the line and the column, counted from 0, are blackboxed.
    fn contains(&self, position: (u32, u32)) -> bool {
        let exceptions = if self.is_fully_blackboxed {
            &self.unblackboxed_ranges
        } else {
            &self.blackboxed_ranges
        };
        let is_exception = exceptions.iter().any(|BlackboxRange { start, end }| {
            (start.line, start.column) <= position && position <= (end.line, end.column)
        });
        is_exception != self.is_fully_blackboxed
    }
}

#[derive(Default)]
struct PageDebugger {
    is_attached: bool,
    configuration: Option<Configuration>,
    breakpoints: Vec<Breakpoint>,
    blackboxed_sources: HashMap<wire::Utf16String, BlackboxedSource>,
}

struct PausedPage {
    page_id: u64,
    /// The frames that the client was told of, by their IDs, as their indices in the paused stack.
    frames: HashMap<u64, usize>,
    /// How the script goes on, once the client says so.
    resume_mode: Option<DebuggerResumeMode>,
}

#[derive(Default)]
struct Debuggers {
    pages: HashMap<u64, PageDebugger>,
    paused_page: Option<PausedPage>,
    last_environment_id: u64,
    last_frame_id: u64,
}

thread_local! {
    static DEBUGGERS: RefCell<Debuggers> = RefCell::default();
}

fn with_debuggers<R>(steps: impl FnOnce(&mut Debuggers) -> R) -> R {
    DEBUGGERS.with_borrow_mut(steps)
}

impl Debuggers {
    fn page(&mut self, page: &PageState) -> &mut PageDebugger {
        self.pages.entry(page.client.id()).or_default()
    }

    fn is_unused(&self) -> bool {
        self.paused_page.is_none()
            && self
                .pages
                .values()
                .all(|page| !page.is_attached && page.breakpoints.is_empty())
    }

    /// Whether a page has the breakpoint of the VM.
    fn uses_breakpoint(&self, id: u32) -> bool {
        self.pages
            .values()
            .any(|page| page.breakpoints.iter().any(|breakpoint| breakpoint.id == id))
    }

    fn paused_page(&mut self, page: &PageState) -> Result<&mut PausedPage, &'static str> {
        self.paused_page
            .as_mut()
            .filter(|paused_page| paused_page.page_id == page.client.id())
            .ok_or("Debugger is not paused for this page")
    }

    fn paused_frame(&mut self, page: &PageState, frame_id: u64) -> Result<usize, &'static str> {
        let paused_page = self.paused_page(page)?;
        let frame = paused_page.frames.get(&frame_id).copied();
        frame.ok_or("Unable to locate paused frame")
    }
}

fn disable_if_unused() {
    if with_debuggers(|debuggers| debuggers.is_unused()) {
        disable(Vm::of_this_thread());
    }
}

fn update_pause_on_exceptions() {
    let mode = with_debuggers(|debuggers| {
        let mut mode = PauseOnExceptions::None;
        for configuration in debuggers.pages.values().filter_map(|page| page.configuration.as_ref()) {
            if configuration.pause_on_exceptions {
                if !configuration.ignore_caught_exceptions {
                    return PauseOnExceptions::All;
                }
                mode = PauseOnExceptions::Uncaught;
            }
        }
        mode
    });
    if let Some(debugger) = Vm::of_this_thread().debugger() {
        debugger.set_pause_on_exceptions(mode);
    }
}

pub(super) fn attach(page: &PageState) {
    if !with_debuggers(|debuggers| core::mem::replace(&mut debuggers.page(page).is_attached, true)) {
        enable(Vm::of_this_thread(), did_pause);
        update_pause_on_exceptions();
    }
}

pub(super) fn configure(page: &PageState, configuration: Configuration) {
    with_debuggers(|debuggers| debuggers.page(page).configuration = Some(configuration));
    update_pause_on_exceptions();
}

pub(super) fn detach(page: &PageState) {
    let unused_breakpoints = with_debuggers(|debuggers| {
        let page_debugger = debuggers.pages.remove(&page.client.id()).unwrap_or_default();
        if let Ok(paused_page) = debuggers.paused_page(page) {
            paused_page.resume_mode = Some(DebuggerResumeMode::Continue);
        }
        let mut ids: Vec<u32> = page_debugger
            .breakpoints
            .iter()
            .map(|breakpoint| breakpoint.id)
            .collect();
        ids.retain(|&id| !debuggers.uses_breakpoint(id));
        ids
    });
    update_pause_on_exceptions();
    for id in unused_breakpoints {
        script_debugger::remove_breakpoint(id);
    }
    disable_if_unused();
}

/// Pauses at the next instruction that any script runs.
pub(super) fn interrupt(page: &PageState) {
    if with_debuggers(|debuggers| debuggers.page(page).is_attached)
        && let Some(debugger) = Vm::of_this_thread().debugger()
    {
        debugger.request_pause_on_next_bytecode_execution();
    }
}

pub(super) fn resume(page: &PageState, mode: DebuggerResumeMode) {
    with_debuggers(|debuggers| {
        if let Ok(paused_page) = debuggers.paused_page(page) {
            paused_page.resume_mode = Some(mode);
        }
    });
}

pub(super) fn update_blackboxing(
    page: &PageState,
    url: wire::Utf16String,
    ranges: Vec<BlackboxRange>,
    operation: BlackboxingOperation,
) {
    with_debuggers(|debuggers| {
        let sources = &mut debuggers.page(page).blackboxed_sources;
        sources.entry(url).or_default().update(ranges, operation);
        sources.retain(|_, source| !source.is_empty());
    });
}

impl BreakpointLocation {
    fn is_that_of_same_breakpoint(&self, other: &Self) -> bool {
        self.line == other.line
            && self.column == other.column
            && match (&self.source_id, &other.source_id) {
                (Some(source_id), Some(other_source_id)) => source_id == other_source_id,
                _ => self.filename == other.filename,
            }
    }
}

pub(super) fn set_breakpoint(
    page: PageStateRef,
    location: BreakpointLocation,
    options: BreakpointOptions,
) -> Result<(), &'static str> {
    let options = with_debuggers(|debuggers| {
        let mut breakpoints = debuggers.page(&page).breakpoints.iter_mut();
        match breakpoints.find(|breakpoint| breakpoint.location.is_that_of_same_breakpoint(&location)) {
            Some(breakpoint) => {
                breakpoint.options = options;
                None
            }
            None => Some(options),
        }
    });
    let Some(options) = options else {
        return Ok(());
    };

    let vm = Vm::of_this_thread();
    enable(vm, did_pause);
    let add_breakpoint = || {
        // NB: The debugger of the VM counts columns from 1.
        let column = match location.column {
            Some(column) => Some(column.checked_add(1).ok_or("Breakpoint column is too large")?),
            None => None,
        };
        let Some(source_id) = &location.source_id else {
            let filename: Utf16String = location.filename.clone().into();
            return debugger(vm).add_breakpoint(Utf16View::of_string(&filename), location.line, column);
        };
        let source_code = document_of_source(page, source_id)
            .and_then(|document| document.script_sources().source_code(source_id.script_id))
            .ok_or("Unable to locate debugger source")?;
        debugger(vm).add_breakpoint_for_source_code(source_code, location.line, column)
    };
    let id = add_breakpoint().inspect_err(|_| disable_if_unused())?;
    with_debuggers(|debuggers| {
        debuggers
            .page(&page)
            .breakpoints
            .push(Breakpoint { location, options, id });
    });
    Ok(())
}

pub(super) fn remove_breakpoint(page: &PageState, location: &BreakpointLocation) -> Result<(), &'static str> {
    let unused_breakpoint = with_debuggers(|debuggers| -> Result<_, &'static str> {
        // A page that has no debugger, such as that of a new process, has no breakpoint to remove either.
        let Some(page_debugger) = debuggers.pages.get_mut(&page.client.id()) else {
            return Ok(None);
        };
        let breakpoints = &mut page_debugger.breakpoints;
        let index = breakpoints
            .iter()
            .position(|breakpoint| breakpoint.location.is_that_of_same_breakpoint(location))
            .ok_or("Unable to locate debugger breakpoint")?;
        let id = breakpoints.remove(index).id;
        Ok(Some(id).filter(|&id| !debuggers.uses_breakpoint(id)))
    })?;
    if let Some(id) = unused_breakpoint {
        script_debugger::remove_breakpoint(id);
    }
    disable_if_unused();
    Ok(())
}

/// The scopes of the frame, from its own out to the global object.
pub(super) fn environments_of_frame(page: &PageState, frame_id: u64) -> Vec<DebuggerEnvironment> {
    let Ok(frame) = with_debuggers(|debuggers| debuggers.paused_frame(page, frame_id)) else {
        return Vec::new();
    };
    with_paused(|vm, paused| {
        paused.environments(vm, frame, || {
            with_debuggers(|debuggers| {
                debuggers.last_environment_id += 1;
                debuggers.last_environment_id
            })
        })
    })
}

pub(super) fn evaluate_in_frame(
    page: &PageState,
    frame_id: u64,
    source_text: &Utf16String,
) -> Result<EvaluationResult, &'static str> {
    let frame = with_debuggers(|debuggers| debuggers.paused_frame(page, frame_id))?;
    Ok(with_paused(|vm, paused| {
        let result = paused.evaluate(vm, frame, source_text);
        EvaluationResult {
            is_throw: result.is_err(),
            value: paused.serialize(vm, result.unwrap_or_else(|exception| exception)),
        }
    }))
}

pub(super) fn properties_of_object(page: &PageState, object_id: u64) -> Result<ObjectProperties, &'static str> {
    with_debuggers(|debuggers| debuggers.paused_page(page).map(|_| ()))?;
    with_paused(|vm, paused| paused.properties_of_object(vm, object_id))
}

/// The document that ran the script, if the page shows it.
fn document_of_source(page: PageStateRef, source_id: &ScriptIdentifier) -> Option<CppDocument> {
    let document = CppDocument::from(page.node_with_id(source_id.document_id)?.downcast()?);
    document.navigable().is_some().then_some(document)
}

/// The scripts of the documents of the page that this process hosts. The other pages of the tab list their own.
pub(super) fn sources(page: &PageState) -> Vec<ScriptDescription> {
    let documents = page.hosted_documents(Vm::of_this_thread());
    let documents = documents.values();
    documents
        .iter()
        .flat_map(CppDocument::descriptions_of_scripts)
        .collect()
}

pub(super) fn content_of_source(page: PageStateRef, source_id: &ScriptIdentifier) -> Option<ScriptContent> {
    let document = document_of_source(page, source_id)?;
    document.script_sources().content(source_id.script_id)
}

pub(super) fn breakpoint_positions_of_source(page: PageStateRef, source_id: &ScriptIdentifier) -> Vec<SourcePosition> {
    document_of_source(page, source_id)
        .and_then(|document| document.script_sources().breakpoint_positions(source_id.script_id))
        .unwrap_or_default()
}

/// Where a frame of a paused stack is in the script that it runs.
struct FramePosition {
    script: ScriptDescription,
    line: u32,
    /// Counted from 0.
    column: u32,
}

/// None if the frame runs no script of a document that the page shows.
fn position_of_frame(vm: &Vm, page: &PageState, paused: &Paused<'_>, frame: usize) -> Option<FramePosition> {
    let source_code = paused.frame(frame).source_code()?;
    let documents = page.hosted_documents(vm);
    let script = documents
        .values()
        .iter()
        .find_map(|document| document.description_of_script(&source_code))?;
    let position = paused.pause.stack_trace[frame]
        .source_range
        .as_ref()
        .map(|source_range| source_range.start);
    let (line, column) = position.map_or((script.source_start_line, script.source_start_column), |position| {
        (position.line, position.column.saturating_sub(1))
    });
    Some(FramePosition { script, line, column })
}

fn console_stack_frame(vm: &Vm, page: &PageState, paused: &Paused<'_>, frame: usize) -> Option<StackFrame> {
    let position = position_of_frame(vm, page, paused, frame)?;
    Some(StackFrame {
        function: Some((&paused.function_name(frame)).into()),
        file: Some((&Utf16String::from(position.script.display_url)).into()),
        line: Some(position.line as usize),
        column: Some(position.column as usize + 1),
    })
}

fn emit_logpoint(vm: &Vm, page: &PageState, paused: &Paused<'_>, log_value: &Utf16String, show_stacktrace: bool) {
    let (log_type, level, arguments) = match paused.logpoint_arguments(vm, 0, log_value) {
        Ok(arguments) => (ConsoleLogType::LogPoint, ConsoleLogLevel::Log, arguments),
        Err(message) => (
            ConsoleLogType::LogPointError,
            ConsoleLogLevel::Error,
            vec![JsonValue(SerdeJsonValue::String(message))],
        ),
    };
    let message = ConsoleLog {
        level: level as u8,
        arguments,
        r#type: log_type,
        location: console_stack_frame(vm, page, paused, 0),
        stacktrace: show_stacktrace.then(|| {
            (0..paused.pause.stack_trace.len())
                .filter_map(|frame| console_stack_frame(vm, page, paused, frame))
                .collect()
        }),
    };
    page.put_out_console_message(ConsoleMessage::Log(message), Destination::ClientOnly);
}

/// Whether the page pauses at a breakpoint that its condition or its log value does not filter out, with the text of
/// what a condition threw.
fn pauses_at_breakpoint(vm: &Vm, page: &PageState, paused: &Paused<'_>) -> Option<Option<Utf16String>> {
    let options_of_breakpoints: Vec<BreakpointOptions> = with_debuggers(|debuggers| {
        debuggers
            .page(page)
            .breakpoints
            .iter()
            .filter(|breakpoint| paused.pause.breakpoint_ids.contains(&breakpoint.id))
            .map(|breakpoint| breakpoint.options.clone())
            .collect()
    });
    let text = |text: Option<wire::Utf16String>| text.map(Utf16String::from).filter(|text| !text.is_empty());
    let mut result: Option<Option<Utf16String>> = None;
    for options in options_of_breakpoints {
        let condition_error = match text(options.condition).map(|condition| paused.evaluate(vm, 0, &condition)) {
            Some(Ok(value)) if !value.to_boolean() => continue,
            Some(Err(exception)) => Some(exception.to_utf16_string_without_side_effects()),
            _ => None,
        };
        if let Some(log_value) = text(options.log_value) {
            emit_logpoint(vm, page, paused, &log_value, options.show_stacktrace);
            continue;
        }
        result = Some(condition_error.or(result.flatten()));
    }
    result
}

fn is_blackboxed(vm: &Vm, page: &PageState, paused: &Paused<'_>) -> bool {
    let has_blackboxed_sources = with_debuggers(|debuggers| !debuggers.page(page).blackboxed_sources.is_empty());
    if !has_blackboxed_sources {
        return false;
    }
    let Some(FramePosition { script, line, column }) = position_of_frame(vm, page, paused, 0) else {
        return false;
    };
    let url = script.url.map_or(script.display_url, |url| {
        (&Utf16String::from_utf8(&String::from_utf8_lossy(&url.serialized.0))).into()
    });
    with_debuggers(|debuggers| {
        let source = debuggers.page(page).blackboxed_sources.get(&url);
        source.is_some_and(|source| source.contains((line, column)))
    })
}

/// Tells the client of the page that runs the paused script of the pause, and waits until it resumes. Returns how the
/// script goes on, or None if it goes on as if it had not paused, with a step in progress.
fn pause(vm: &Vm, paused: &Paused<'_>) -> Option<ResumeMode> {
    let window = vm
        .current_realm()
        .and_then(|realm| window_from_global_object(realm.global_object()));
    let Some(page) = window.map(|window| PageState::of_document(&window.associated_document())) else {
        return Some(ResumeMode::Continue);
    };
    let page_id = page.client.id();
    let (is_attached, configuration) = with_debuggers(|debuggers| {
        let page = debuggers.page(&page);
        (page.is_attached, page.configuration.clone())
    });
    if !is_attached {
        return Some(ResumeMode::Continue);
    }

    let reason = paused.pause.reason;
    if matches!(
        reason,
        PauseReason::DebuggerStatement | PauseReason::Exception | PauseReason::Step
    ) && is_blackboxed(vm, &page, paused)
    {
        return None;
    }

    let configuration = configuration.unwrap_or(Configuration {
        ignore_caught_exceptions: true,
        pause_on_exceptions: false,
        should_pause_on_debugger_statement: true,
        skip_breakpoints: false,
    });
    let mut condition_error = None;
    let reason = match reason {
        PauseReason::Breakpoint => {
            if configuration.skip_breakpoints {
                return None;
            }
            condition_error = pauses_at_breakpoint(vm, &page, paused)?;
            if condition_error.is_some() {
                DebuggerPauseReason::BreakpointConditionThrown
            } else {
                DebuggerPauseReason::Breakpoint
            }
        }
        PauseReason::DebuggerStatement if configuration.should_pause_on_debugger_statement => {
            DebuggerPauseReason::DebuggerStatement
        }
        PauseReason::Exception
            if !configuration.skip_breakpoints
                && configuration.pause_on_exceptions
                && !(configuration.ignore_caught_exceptions && paused.pause.exception_will_be_caught) =>
        {
            DebuggerPauseReason::Exception
        }
        PauseReason::DebuggerStatement | PauseReason::Exception => return Some(ResumeMode::Continue),
        PauseReason::Entry => DebuggerPauseReason::Entry,
        PauseReason::Step => DebuggerPauseReason::ResumeLimit,
    };

    let mut frame_indices = HashMap::new();
    let mut frames = Vec::new();
    for frame in 0..paused.pause.stack_trace.len() {
        let Some(FramePosition { script, line, column }) = position_of_frame(vm, &page, paused, frame) else {
            continue;
        };
        let id = with_debuggers(|debuggers| {
            debuggers.last_frame_id += 1;
            debuggers.last_frame_id
        });
        frame_indices.insert(id, frame);
        frames.push(DebuggerFrame {
            id,
            display_name: (&paused.function_name(frame)).into(),
            location: DebuggerLocation {
                source: script,
                line,
                column,
            },
            this_value: paused.this_value(vm, frame),
            arguments: paused.arguments(vm, frame),
        });
    }
    if frames.is_empty() {
        return Some(ResumeMode::Continue);
    }

    with_debuggers(|debuggers| {
        debuggers.paused_page = Some(PausedPage {
            page_id,
            frames: frame_indices,
            resume_mode: None,
        });
    });
    page.client.post_to_browser(DidPauseDebugger {
        page_id,
        pause: DebuggerPause {
            reason,
            reason_message: condition_error.as_ref().map(Into::into),
            exception: paused.pause.exception.map(|exception| paused.serialize(vm, exception)),
            frames,
        },
    });

    extern "C" fn is_resumed() -> bool {
        with_debuggers(|debuggers| {
            debuggers
                .paused_page
                .as_ref()
                .is_none_or(|paused_page| paused_page.resume_mode.is_some())
        })
    }
    web_html_pause_main_thread_event_loop_until(is_resumed);

    page.client.post_to_browser(DidResumeDebugger { page_id });
    let paused_page = with_debuggers(|debuggers| debuggers.paused_page.take());
    // NB: The debugger of the VM runs this, so it can only go once this is over.
    CoreEventLoop::current().deferred_invoke_local(disable_if_unused);
    Some(match paused_page.and_then(|paused_page| paused_page.resume_mode) {
        Some(DebuggerResumeMode::StepInto) => ResumeMode::StepInto,
        Some(DebuggerResumeMode::StepOut) => ResumeMode::StepOut,
        Some(DebuggerResumeMode::StepOver) => ResumeMode::StepOver,
        Some(DebuggerResumeMode::Continue) | None => ResumeMode::Continue,
    })
}

fn did_pause(vm: &Vm, paused: &Paused<'_>) {
    match pause(vm, paused) {
        Some(mode) => debugger(vm).continue_execution(mode),
        None => debugger(vm).continue_execution_preserving_step_state(),
    }
}
