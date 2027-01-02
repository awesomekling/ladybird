/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dialogs of alert(), confirm() and prompt(), and the one that asks whether to leave a document. A dialog blocks
//! the whole tab, so the pages that the other processes host of it know of the dialog too.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::rc::Rc;

use ak::Utf16String;
use libipc_rust::wire::{self, AsyncMessage, Decode, Encode};
use libjs_rust::api::{CellRoot, EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, Trace, Vm};
use libweb_rust::dom::node::NodeCell;
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::state::{PageState, PageStateRef};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::promise::{OnceSteps, WaitingSteps};
use crate::dom::document::{CppDocument, document_of};
use crate::html::fetching::{Awaited, UpdateTheRendering, pause_until_over};
use crate::ipc_types::web_content_client;
use crate::ipc_types::web_content_client::messages::{
    DidRequestAcceptDialog, DidRequestAlert, DidRequestBeforeUnload, DidRequestConfirm, DidRequestDismissDialog,
    DidRequestPrompt,
};
use crate::webidl::promise::run_cpp_steps;

/// Web::PendingDialog.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub(crate) enum PendingDialog {
    None,
    Alert,
    BeforeUnload,
    Confirm,
    Prompt,
}

/// A dialog that the page waits for.
#[derive(Trace)]
struct OwnDialog {
    #[gc(untraced)]
    kind: PendingDialog,
    #[gc(untraced)]
    message: Utf16String,
    #[gc(untraced)]
    is_closed: Cell<bool>,
}

static OWN_DIALOG_CLASS: EmbedderClass<OwnDialog> = EmbedderClass::new("OwnDialog");

impl EmbedderValue for OwnDialog {
    const CLASS: &'static EmbedderClass<Self> = &OWN_DIALOG_CLASS;
}

impl Awaited for OwnDialog {
    fn is_over(&self) -> bool {
        self.is_closed.get()
    }
}

#[derive(Default, Trace)]
pub(super) struct Dialogs {
    own: GcRefCell<Option<Gc<EmbedderCell<OwnDialog>>>>,
    #[gc(untraced)]
    of_another_process: RefCell<Option<(PendingDialog, Utf16String)>>,
    /// What WebDriver does once the dialog closes.
    steps_after_closed: GcRefCell<Option<OnceSteps>>,
    #[gc(untraced)]
    is_page_discarded: Cell<bool>,
}

#[derive(Clone, Trace)]
struct CppSteps(CppCell);

impl WaitingSteps for CppSteps {
    fn run(self, _: &Vm) {
        run_cpp_steps(&self.0);
    }
}

impl PageState {
    /// The dialog that blocks the tab, and its message.
    pub(crate) fn pending_dialog(&self) -> Option<(PendingDialog, Utf16String)> {
        let own = self
            .dialogs
            .own
            .borrow()
            .map(|dialog| (dialog.kind, dialog.message.clone()));
        own.or_else(|| self.dialogs.of_another_process.borrow().clone())
    }

    fn own_dialog_closed(&self, vm: &Vm) {
        if let Some(dialog) = self.dialogs.own.borrow_mut(vm).take() {
            dialog.is_closed.set(true);
        }
        self.run_steps_after_dialog_closed(vm);
    }

    fn run_steps_after_dialog_closed(&self, vm: &Vm) {
        let steps = self.dialogs.steps_after_closed.borrow_mut(vm).take();
        if let Some(steps) = steps {
            steps.run(vm);
        }
    }

    /// Accepts or dismisses the dialog that blocks the tab, and runs the steps once it closed.
    pub(crate) fn close_pending_dialog(&self, vm: &Vm, accept: bool, steps: OnceSteps) {
        *self.dialogs.steps_after_closed.borrow_mut(vm) = Some(steps);
        let page_id = self.client.id();
        match self.pending_dialog() {
            None => {}
            Some((kind, _)) if accept || kind == PendingDialog::Alert => {
                self.client.post_to_browser(DidRequestAcceptDialog { page_id });
            }
            Some(_) => self.client.post_to_browser(DidRequestDismissDialog { page_id }),
        }
    }

    pub(super) fn did_open_dialog_in_another_process(&self, vm: &Vm, kind: PendingDialog, message: Utf16String) {
        *self.dialogs.of_another_process.borrow_mut() = (kind != PendingDialog::None).then_some((kind, message));
        if self.pending_dialog().is_none() {
            self.run_steps_after_dialog_closed(vm);
        }
    }
}

/// Has the Browser show a dialog of the document, and pauses until it closes. None if nothing answers it.
fn show_dialog<Request>(
    document: &CppDocument,
    kind: PendingDialog,
    message: Utf16String,
    request: impl FnOnce(u64, wire::Utf16String) -> Request,
) -> Option<Request::Response>
where
    Request: AsyncMessage<Endpoint = web_content_client::Endpoint, Response: 'static>,
{
    let vm = Vm::of_this_thread();
    let page = PageState::of_document(document);
    if page.dialogs.is_page_discarded.get() || page.client.connection_to_browser().is_none() {
        return None;
    }
    let dialog = OWN_DIALOG_CLASS.allocate(vm, |_| OwnDialog {
        kind,
        message,
        is_closed: Cell::new(false),
    });
    *page.dialogs.own.borrow_mut(vm) = Some(dialog);

    let answer = Rc::new(RefCell::new(None));
    let received_answer = answer.clone();
    let root = CellRoot::new(page);
    page.client
        .request_from_browser(request(page.client.id(), (&dialog.message).into()), move |response| {
            *received_answer.borrow_mut() = response;
            root.cell().own_dialog_closed(Vm::of_this_thread());
        });
    page.client.page_did_open_dialog();
    pause_until_over(&document.relevant_settings_object(), dialog, UpdateTheRendering::Yes);
    answer.take()
}

/// Shows a dialog of alert(), confirm() or prompt(), unless the tab shows one already.
fn show_simple_dialog<Request>(
    document: &CppDocument,
    kind: PendingDialog,
    message: Utf16String,
    request: impl FnOnce(u64, wire::Utf16String) -> Request,
) -> Option<Request::Response>
where
    Request: AsyncMessage<Endpoint = web_content_client::Endpoint, Response: 'static>,
{
    if PageState::of_document(document).pending_dialog().is_some() {
        return None;
    }
    show_dialog(document, kind, message, request)
}

pub(crate) fn alert(document: &CppDocument, message: Utf16String) {
    show_simple_dialog(document, PendingDialog::Alert, message, |page_id, message| {
        DidRequestAlert {
            page_id,
            document_id: document.cross_process_id(),
            message,
        }
    });
}

pub(crate) fn confirm(document: &CppDocument, message: Utf16String) -> bool {
    show_simple_dialog(document, PendingDialog::Confirm, message, |page_id, message| {
        DidRequestConfirm {
            page_id,
            document_id: document.cross_process_id(),
            message,
        }
    })
    .is_some_and(|response| response.accepted)
}

pub(crate) fn prompt(document: &CppDocument, message: Utf16String, default: &Utf16String) -> Option<Utf16String> {
    show_simple_dialog(document, PendingDialog::Prompt, message, |page_id, message| {
        DidRequestPrompt {
            page_id,
            document_id: document.cross_process_id(),
            message,
            default_: default.into(),
        }
    })?
    .response
    .map(Into::into)
}

/// Asks the user to confirm that they wish to unload the document.
pub(crate) fn confirm_unload(document: &NodeCell, check_id: &CrossProcessId) -> bool {
    let document = document_of(Vm::of_this_thread(), document);
    // NB: The prompt takes the place of a dialog that another process of the tab shows, as the user is leaving.
    if PageState::of_document(&document).dialogs.own.borrow().is_some() {
        return true;
    }
    let Some(navigable) = document.navigable() else {
        return true;
    };
    let source = navigable.top_level_traversable().source_shown_to_user();
    with_temporary_execution_context(document.relevant_settings_object().realm(), || {
        show_dialog(
            &document,
            PendingDialog::BeforeUnload,
            Utf16String::default(),
            |page_id, _| DidRequestBeforeUnload {
                page_id,
                check_id: *check_id,
                source: source.into(),
            },
        )
        .is_none_or(|response| response.accepted)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_pending_dialog(page: PageStateRef) -> PendingDialog {
    page.pending_dialog().map_or(PendingDialog::None, |(kind, _)| kind)
}

/// The message of the dialog that blocks the tab, as an owned raw string, which is empty if there is none.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_pending_dialog_text(page: PageStateRef) -> usize {
    page.pending_dialog()
        .map_or_else(Utf16String::default, |(_, text)| text)
        .into_raw()
}

/// Accepts or dismisses the dialog that blocks the tab, and then runs the steps, a GC::Function<void()>.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_close_dialog(page: PageStateRef, accept: bool, steps: *mut c_void) {
    let vm = Vm::of_this_thread();
    // SAFETY: C++ lends live steps.
    let steps = OnceSteps::new(vm, CppSteps(unsafe { CppCell::from_raw(steps) }));
    page.close_pending_dialog(vm, accept, steps);
}

/// Nothing answers a dialog of a closed tab anymore, and the process's event loop stays paused while it is open.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_abandon_dialogs(page: PageStateRef) {
    page.dialogs.is_page_discarded.set(true);
    if page.pending_dialog().is_some() {
        page.dialogs.of_another_process.take();
        page.own_dialog_closed(Vm::of_this_thread());
    }
}
