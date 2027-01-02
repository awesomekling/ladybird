/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the consoles of the documents of a page put out: the latest messages, which DevTools gets once it asks for
//! them, and each new one from then on.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use ak::time::UnixDateTime;
use libipc_rust::wire::{Decode, Encode, Utf8String};
use libjs_rust::api::{ConsoleLogLevel, Vm};
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::state::PageState;
use crate::html::devtools_console::devtools_console_of;
use crate::infra::json::{JsonValue, SerdeJsonValue};
use crate::ipc_types::web_content_client::messages::DidOutputJsConsoleMessage;
use crate::ipc_types::{
    WebView_ConsoleError as ConsoleError, WebView_ConsoleGroupEnd as ConsoleGroupEnd, WebView_ConsoleLog as ConsoleLog,
    WebView_ConsoleOutput as ConsoleOutput, WebView_ConsoleTrace as ConsoleTrace,
    WebView_DebuggerObjectProperties as ObjectProperties, WebView_StackFrame as StackFrame,
};

/// Laid out on the wire as WebView::ConsoleMessage.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(crate) enum ConsoleMessage {
    Log(ConsoleLog),
    Error(ConsoleError),
    Trace(ConsoleTrace),
    GroupEnd(ConsoleGroupEnd),
}

impl ConsoleMessage {
    pub(crate) fn log(level: ConsoleLogLevel, arguments: Vec<JsonValue>, location: Option<StackFrame>) -> Self {
        Self::Log(ConsoleLog {
            level: level as u8,
            arguments,
            r#type: ConsoleLogType::ConsoleApi,
            location,
            stacktrace: None,
        })
    }
}

/// Laid out on the wire as WebView::ConsoleLogType.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum ConsoleLogType {
    ConsoleApi,
    LogPoint,
    LogPointError,
}

/// What holds an object that DevTools may expand, laid out on the wire as WebView::DebuggerObjectScope: the pause of the
/// debugger, until it resumes, or a console, until its document goes.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum ObjectScope {
    Pause,
    Console,
}

/// Where a message goes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    /// The buffer of the page, and the DevTools client if it takes messages of the kind.
    BufferAndClient,
    BufferOnly,
    ClientOnly,
}

const OVERHEAD: usize = 64;

/// A rough count of the bytes that a message holds: its strings, plus a little for everything else.
fn estimated_size(message: &ConsoleMessage) -> usize {
    fn size_of_json(value: &SerdeJsonValue) -> usize {
        match value {
            SerdeJsonValue::String(text) => text.len(),
            SerdeJsonValue::Array(items) => OVERHEAD + items.iter().map(size_of_json).sum::<usize>(),
            SerdeJsonValue::Object(members) => {
                OVERHEAD
                    + members
                        .iter()
                        .map(|(name, member)| name.len() + size_of_json(member))
                        .sum::<usize>()
            }
            _ => OVERHEAD,
        }
    }
    let size_of_text = |text: &Option<Utf8String>| text.as_ref().map_or(0, |text| text.as_bytes().len());
    let size_of_frames = |frames: &[StackFrame]| {
        frames
            .iter()
            .map(|frame| OVERHEAD + size_of_text(&frame.function) + size_of_text(&frame.file))
            .sum::<usize>()
    };
    OVERHEAD
        + match message {
            ConsoleMessage::Log(log) => {
                log.arguments
                    .iter()
                    .map(|JsonValue(argument)| size_of_json(argument))
                    .sum::<usize>()
                    + log.stacktrace.as_deref().map_or(0, size_of_frames)
            }
            ConsoleMessage::Error(error) => {
                error.name.as_bytes().len() + error.message.as_bytes().len() + size_of_frames(&error.trace)
            }
            ConsoleMessage::Trace(trace) => trace.label.as_bytes().len() + size_of_frames(&trace.stack),
            ConsoleMessage::GroupEnd(_) => 0,
        }
}

/// The latest messages of a document: Only the latest MAX_MESSAGES are kept, and older ones are dropped until the rest
/// come to no more than about MAX_SIZE bytes.
#[derive(Default)]
struct OutputBuffer {
    /// The messages with their estimated sizes.
    messages: VecDeque<(ConsoleOutput, usize)>,
    size: usize,
}

impl OutputBuffer {
    const MAX_MESSAGES: usize = 1000;
    const MAX_SIZE: usize = 10 * 1024 * 1024;

    fn append(&mut self, output: ConsoleOutput) {
        let size = estimated_size(&output.output);
        self.messages.push_back((output, size));
        self.size += size;

        // The latest message always stays, however big it is.
        while self.messages.len() > 1 && (self.messages.len() > Self::MAX_MESSAGES || self.size > Self::MAX_SIZE) {
            self.size -= self.messages.pop_front().map_or(0, |(_, size)| size);
        }
    }
}

#[derive(Default)]
pub(crate) struct Console {
    buffer: RefCell<OutputBuffer>,
    /// The document of the tab, whose output the buffer has, and that of the documents in it.
    document: Cell<Option<CrossProcessId>>,
    takes_messages: Cell<bool>,
    takes_errors: Cell<bool>,
}

impl PageState {
    /// Whether a DevTools client takes each message, other than an error, as it comes.
    pub(crate) fn devtools_takes_console_messages(&self) -> bool {
        self.console.takes_messages.get()
    }

    pub(crate) fn put_out_console_message(&self, message: ConsoleMessage, destination: Destination) {
        let console = &self.console;
        let client_takes_kind = match message {
            ConsoleMessage::Error(_) => console.takes_errors.get(),
            _ => console.takes_messages.get(),
        };
        let output = ConsoleOutput {
            timestamp: UnixDateTime::now(),
            output: message,
        };
        if destination == Destination::ClientOnly || (destination == Destination::BufferAndClient && client_takes_kind)
        {
            self.send_console_output(output.clone());
        }
        if destination != Destination::ClientOnly {
            console.buffer.borrow_mut().append(output);
        }
    }

    fn send_console_output(&self, console_output: ConsoleOutput) {
        self.client.post_to_browser(DidOutputJsConsoleMessage {
            page_id: self.client.id(),
            console_output,
        });
    }

    /// A DevTools client takes the messages of the console, and its errors, each from the moment it asks for them:
    /// first those that the console put out before, and then each new one as it comes.
    pub(super) fn start_sending_console_output(&self, messages: bool, errors: bool) {
        let console = &self.console;
        let new_messages = messages && !console.takes_messages.replace(messages || console.takes_messages.get());
        let new_errors = errors && !console.takes_errors.replace(errors || console.takes_errors.get());
        let buffer = console.buffer.borrow();
        for (output, _) in &buffer.messages {
            let is_error = matches!(output.output, ConsoleMessage::Error(_));
            if if is_error { new_errors } else { new_messages } {
                self.send_console_output(output.clone());
            }
        }
    }

    pub(crate) fn stop_sending_console_output(&self) {
        self.console.takes_messages.set(false);
        self.console.takes_errors.set(false);
    }

    /// Has the buffer start over, unless the tab shows the document already.
    pub(crate) fn show_console_of_top_level_document(&self, document_id: CrossProcessId) {
        if self.console.document.replace(Some(document_id)) != Some(document_id) {
            *self.console.buffer.borrow_mut() = OutputBuffer::default();
        }
    }
}

/// Lists the prototype and the own properties of the object of the ID. An object of the result of console input is in the
/// console of the top-level document, but a logged one is in that of whichever document logged it.
pub(super) fn properties_of_object(page: &PageState, object_id: u64) -> Result<ObjectProperties, &'static str> {
    let vm = Vm::of_this_thread();
    let documents = page.hosted_documents(vm);
    let documents = documents.values();
    documents
        .iter()
        .filter_map(devtools_console_of)
        .find_map(|console| console.properties_of_object(vm, object_id))
        .unwrap_or(Err("Unable to locate console object"))
}
