/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Pointer Lock, https://w3c.github.io/pointerlock/
//!
//! NB: The chrome decides who holds the pointer: a page asks it for the lock and enters the pointer lock state only once
//!     the chrome grants it. The chrome takes the lock away as the user lets go of the pointer, and hears of each lock
//!     that the page ends itself.

#[cfg_attr(
    not(web_idl_bindings),
    allow(dead_code, reason = "only the generated bindings use the dictionaries")
)]
pub(crate) mod pointer_lock_element_extensions;

use core::ffi::c_void;

use libcompositing_rust::css_pixels::FfiCssPixelPoint;
use libipc_rust::wire::{Decode, Encode};
use libjs_rust::api::{CellRoot, Gc, GcRefCell, MarkedVec, Realm, Trace, Vm};
use libsnapshot_rust::field::AtRest;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::bindings::OnMainThread;

use crate::bindings::Exception;
use crate::bindings::dom_node::DomNode;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::global_object::window_from_global_object;
use crate::bindings::interface::{realm_of_node_document, with_temporary_execution_context_and_callbacks};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::on_main_thread;
use crate::bindings::world::{self, StoredPromise};
use crate::dom::document::CppDocument;
use crate::dom::event::Event;
use crate::dom::node::node_of;
use crate::page::pointers::{forget_mouse_capture_of_document, last_mouse_positions, note_hover_may_be_stale_around};
use crate::page::state::{PageState, PageStateRef};

/// https://w3c.github.io/pointerlock/#dfn-pointer-lock-state
#[derive(Clone, Trace)]
struct PointerLockState {
    /// https://w3c.github.io/pointerlock/#dfn-pointer-lock-target
    target: DomNode,
    /// The relevant realm of the target, whose global object the tasks of the target are queued on.
    realm: Gc<Realm>,
    /// https://w3c.github.io/pointerlock/#dfn-cursor-position
    ///
    /// When pointer lock is enabled clientX, clientY, screenX, and screenY must hold constant values as if the pointer
    /// did not move at all once pointer lock was entered.
    #[gc(untraced)]
    cursor_position: FfiCssPixelPoint,
    /// Where the pointer was in the viewport of the target's document as the pointer was locked, which clientX and
    /// clientY keep reporting.
    #[gc(untraced)]
    cursor_visual_viewport_position: FfiCssPixelPoint,
}

/// https://w3c.github.io/pointerlock/#dfn-lock-requests, of which a page has one at a time, which the chrome has yet to
/// answer. The requests that come in meanwhile join it.
#[derive(Trace)]
struct PendingLockRequest {
    target: DomNode,
    /// The node document of the target as it asked, which is a document of the page that the chrome answers.
    document: DomNode,
    promises: Vec<StoredPromise>,
}

/// The pointer lock of a page, which has either a pending request or a lock, never both.
#[derive(Default, Trace)]
pub(crate) struct PointerLock {
    state: GcRefCell<Option<PointerLockState>>,
    /// The lock request that the chrome has yet to answer.
    pending_request: GcRefCell<Option<PendingLockRequest>>,
}

impl AtRest for PointerLock {
    fn is_at_rest(&self) -> bool {
        self.state.borrow().is_none() && self.pending_request.borrow().is_none()
    }
}

impl PointerLock {
    /// https://w3c.github.io/pointerlock/#dfn-pointer-lock-target
    pub(crate) fn target(&self) -> Option<DomNode> {
        self.state.borrow().as_ref().map(|state| state.target)
    }

    fn pending_request_document(&self) -> Option<DomNode> {
        self.pending_request.borrow().as_ref().map(|request| request.document)
    }
}

/// Whether the pointer is locked, for the C++ code that handles input.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_pointer_is_locked(page: PageStateRef) -> bool {
    page.pointer_lock.state.borrow().is_some()
}

/// The document of the pointer-lock target, with the position that the events of the locked pointer keep reporting, or
/// null if the pointer is not locked.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_locked_pointer(
    page: PageStateRef,
    visual_viewport_position: &mut FfiCssPixelPoint,
    screen_position: &mut FfiCssPixelPoint,
) -> *mut c_void {
    let Some(state) = page.pointer_lock.state.borrow().clone() else {
        return core::ptr::null_mut();
    };
    *visual_viewport_position = state.cursor_visual_viewport_position;
    *screen_position = state.cursor_position;
    node_document(state.target, on_main_thread(Vm::of_this_thread())).as_ptr()
}

fn node_document(node: DomNode, cx: impl OnMainThread) -> DomNode {
    node_of(dom_bindings::node_document(cx, node.cell()))
}

fn shadow_including_root(node: DomNode, cx: impl OnMainThread) -> DomNode {
    node_of(dom_bindings::get_root_node(cx, node.cell(), true))
}

fn is_connected(node: DomNode, cx: impl OnMainThread) -> bool {
    dom_bindings::is_connected(cx, node.cell())
}

fn fire_a_pointer_lock_event(document: DomNode, event_name: &str) {
    // INTEROP: The spec fires an event that does not bubble, but most engines fire one that bubbles to the window.
    let event = Event::create(event_name, true, false, false);
    // SAFETY: The node is a live document, which is an EventTarget.
    unsafe { CppEventTarget::from_raw(document.as_ptr()) }.dispatch_event(event);
}

/// The error that a lock request fails with, https://webidl.spec.whatwg.org/#dfn-error-names-table.
#[derive(Clone, Copy)]
#[repr(u32)]
enum LockRequestError {
    WrongDocument,
    NotAllowed,
    Security,
    NotSupported,
    InvalidState,
    LockRequestFailed,
}

impl LockRequestError {
    fn exception(self) -> Exception {
        let (name, message) = match self {
            Self::WrongDocument => ("WrongDocumentError", "The element is not in a focused document"),
            Self::NotAllowed => ("NotAllowedError", "Locking the pointer requires a user activation"),
            Self::Security => ("SecurityError", "The document is sandboxed from locking the pointer"),
            Self::NotSupported => ("NotSupportedError", "Unadjusted movement is not supported"),
            Self::InvalidState => ("InvalidStateError", "The pointer is locked by another document"),
            Self::LockRequestFailed => ("NotSupportedError", "The pointer could not be locked"),
        };
        Exception::dom(name, message)
    }

    fn from_u32(value: u32) -> Self {
        [
            Self::WrongDocument,
            Self::NotAllowed,
            Self::Security,
            Self::NotSupported,
            Self::InvalidState,
            Self::LockRequestFailed,
        ][value as usize]
    }
}

/// Queues an element task on the user interaction task source, given the element, to fire an event named
/// pointerlockerror at the element's node document and reject the promise with the error.
///
/// NB: The event goes to the element's node document as the task is queued. An element that left the document, which
///     ends its request, may be in another one by the time the task runs.
fn queue_a_task_to_fail(vm: &Vm, element: DomNode, promise: StoredPromise, error: LockRequestError) {
    let cx = on_main_thread(vm);
    let realm = realm_of_node_document(element.cell());
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::UserInteraction,
        (node_document(element, cx), promise, error as u32),
        |vm, (document, promise, error)| {
            fire_a_pointer_lock_event(document, "pointerlockerror");
            with_temporary_execution_context_and_callbacks(promise.realm(), || {
                promise.reject_with_exception(vm, LockRequestError::from_u32(error).exception());
            });
        },
    );
}

/// Queues an element task on the user interaction task source, given the element, to fire an event named
/// pointerlockchange at the element's node document and resolve the promise.
///
/// NB: The event goes to the element's node document as the task is queued, see queue_a_task_to_fail().
fn queue_a_task_to_succeed(vm: &Vm, element: DomNode, promise: StoredPromise) {
    let cx = on_main_thread(vm);
    let realm = realm_of_node_document(element.cell());
    queue_a_global_task(
        vm,
        realm.global_object(),
        TaskSource::UserInteraction,
        (node_document(element, cx), promise),
        |vm, (document, promise)| {
            fire_a_pointer_lock_event(document, "pointerlockchange");
            with_temporary_execution_context_and_callbacks(promise.realm(), || {
                promise.resolve(vm, world::Value::UNDEFINED);
            });
        },
    );
}

/// https://w3c.github.io/pointerlock/#dom-element-requestpointerlock
pub(crate) fn request_pointer_lock(vm: &Vm, element: DomNode, promise: StoredPromise, unadjusted_movement: bool) {
    let cx = on_main_thread(vm);
    // 1. Let promise be a new promise.
    let document = node_document(element, cx);
    let cpp_document = CppDocument::from(document.downcast().expect("a node document is a document"));

    // 2. When a window is in focus, if the this's shadow-including root is the active document of a browsing context
    //    (or has an ancestor browsing context) that is not in focus:
    // NB: An element that is not connected has no document as its shadow-including root, which is no better.
    if !is_connected(element, cx) || !cpp_document.is_fully_active() || !cpp_document.has_focus() {
        // NB: A document that is not fully active runs no tasks, so the promise is rejected at once, and no event fires.
        if !cpp_document.is_fully_active() {
            with_temporary_execution_context_and_callbacks(promise.realm(), || {
                promise.reject_with_exception(vm, LockRequestError::WrongDocument.exception());
            });
            return;
        }
        // 1. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //    1. Fire an event named pointerlockerror at this's node document.
        //    2. Reject promise with a "WrongDocumentError" DOMException.
        // 2. Return promise.
        return queue_a_task_to_fail(vm, element, promise, LockRequestError::WrongDocument);
    }

    // 3. If the 'relevant global object does not have transient activation and the Document has not previously
    //    released a successful pointer lock with exitPointerLock():
    //    1. Queue an element task on the user interaction task source, given this, to perform the following steps:
    //       1. Fire an event named pointerlockerror at this's node document.
    //       2. Reject promise with a "NotAllowedError" DOMException.
    //    2. Return promise.
    // 4. If this's node document's active sandboxing flag set has the sandboxed pointer lock browsing context flag set:
    //    1. Queue an element task on the user interaction task source, given this, to perform the following steps:
    //       1. Fire an event named pointerlockerror at this's node document.
    //       2. Reject promise with a "SecurityError" DOMException.
    //    2. Return promise.
    // NB: The chrome decides these as it answers the lock request, see handle_lock_request_response(), as it does not
    //     take the page's word for them. It hears whether the window has transient activation, which it may only doubt.
    let has_transient_activation = window_from_global_object(realm_of_node_document(element.cell()).global_object())
        .is_some_and(|window| window.has_transient_activation());

    // 5. If options["unadjustedMovement"] is true and the platform does not support unadjustedMovement:
    // NB: The chrome reports the movement of the pointer as the platform adjusts it.
    if unadjusted_movement {
        // 1. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //    1. Fire an event named pointerlockerror at this's node document.
        //    2. Reject promise with a "NotSupportedError" DOMException.
        // 2. Return promise.
        return queue_a_task_to_fail(vm, element, promise, LockRequestError::NotSupported);
    }

    // 6. Enqueue the following steps to the lock requests queue:
    // NB: The user agent's pointer lock state lives on the main thread, so the steps run here, in the order the
    //     requests come in.
    let page = PageState::of_document(&cpp_document);
    let current_target = page.pointer_lock.target();

    // 1. If the user agent's pointer-lock target is an element whose shadow-including root is not equal to this's
    //    shadow-including root, then:
    // NB: The document of a pending request is as good as the root of the pointer-lock target, as the chrome is about to
    //     lock the pointer for it. A request of that document joins the pending one below, also when the element that
    //     asked first left the document since, which locks nothing, see handle_lock_request_response().
    let root = shadow_including_root(element, cx);
    if current_target
        .map(|node| shadow_including_root(node, cx))
        .or_else(|| page.pointer_lock.pending_request_document())
        .is_some_and(|locked_root| locked_root != root)
    {
        // 1. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //    1. Fire an event named pointerlockerror at this's node document.
        //    2. Reject promise with a "InvalidStateError" DOMException.
        return queue_a_task_to_fail(vm, element, promise, LockRequestError::InvalidState);
    }

    // 2. If the user agent's pointer-lock target's shadow-including root is equal to this's shadow-including root and
    //    options are equivalent to the current pointer-lock options, then:
    // NB: The pointer-lock options are always the default ones, see step 5.
    if current_target.is_some() {
        // 1. Set pointer-lock target to this.
        if let Some(state) = &mut *page.pointer_lock.state.borrow_mut(vm) {
            state.target = element;
        }

        // 2. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //    1. Fire an event named pointerlockchange at this's node document.
        //    2. Resolve the promise.
        return queue_a_task_to_succeed(vm, element, promise);
    }

    // 3. If pointer-lock target is null, or options is not equivalent to the current pointer-lock options, process the
    //    lock request and handle response upon fulfillment:
    // NB: A request that comes in while the chrome has yet to answer another one of the document gets the same answer,
    //     for the element that asked last.
    if let Some(request) = &mut *page.pointer_lock.pending_request.borrow_mut(vm) {
        request.target = element;
        request.promises.push(promise);
        return;
    }
    page.pointer_lock.pending_request.replace(Some(PendingLockRequest {
        target: element,
        document,
        promises: vec![promise],
    }));
    let root = CellRoot::new(page);
    page.client
        .request_pointer_lock(&cpp_document, has_transient_activation, move |response| {
            handle_lock_request_response(Vm::of_this_thread(), root.cell(), response);
        });

    // 7. Return promise.
}

/// The chrome's response to a lock request, laid out as Web::PointerLockResponse.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub(crate) enum PointerLockResponse {
    Granted,
    /// The page has no transient activation, and the document did not release its own last lock.
    DeniedWithoutActivation,
    /// The document is sandboxed from locking the pointer.
    DeniedAsSandboxed,
    /// A document that another page hosts has the pointer lock.
    DeniedAsLockedByAnotherDocument,
    Denied,
}

/// Handles the chrome's response to the page's lock request, continuing step 6.3 of requestPointerLock().
fn handle_lock_request_response(vm: &Vm, page: PageStateRef, response: PointerLockResponse) {
    let cx = on_main_thread(vm);
    // NB: A page has one lock request at a time, so the response is to that one.
    let promises = MarkedVec::new(vm);
    let Some((element, request_document)) = page.pointer_lock.pending_request.borrow().as_ref().map(|request| {
        promises.extend_from_slice(&request.promises);
        (request.target, request.document)
    }) else {
        return;
    };
    page.pointer_lock.pending_request.replace(None);
    let document = node_document(element, cx);

    // NB: An element that left its document while the chrome answered locks nothing, and neither does one that is in
    //     another document by now, for which the chrome did not decide the request. The chrome locked the pointer for the
    //     page that asked already, so it hears from that page that it let go.
    let element_can_lock = is_connected(element, cx)
        && document
            .downcast()
            .is_some_and(|document| CppDocument::from(document).is_fully_active())
        && document == request_document;
    if response != PointerLockResponse::Granted || !element_can_lock {
        if response == PointerLockResponse::Granted {
            page.client.did_release_pointer_lock(false);
        }
        // 1. If the lock request failed:
        //    1. Queue an element task on the user interaction task source, given this, to perform the following steps:
        //       1. Fire an event named pointerlockerror at this's node document.
        //       2. Reject promise with a "NotSupportedError" DOMException.
        // NB: See steps 3, 4 and 6.1 for the errors of what the chrome decides.
        let error = match response {
            PointerLockResponse::DeniedWithoutActivation => LockRequestError::NotAllowed,
            PointerLockResponse::DeniedAsSandboxed => LockRequestError::Security,
            PointerLockResponse::DeniedAsLockedByAnotherDocument => LockRequestError::InvalidState,
            _ => LockRequestError::LockRequestFailed,
        };
        for promise in (0..).map_while(|index| promises.get(index)) {
            queue_a_task_to_fail(vm, element, promise, error);
        }
        return;
    }

    // 2. If the lock request succeed:
    //    1. Enter pointer lock state by performing the following:
    //       1. Set the user agent's pointer-lock target to this.
    //       2. Set the user agent's cursor position to the current system mouse location.
    //       3. Set the pointer-lock options to options.
    let (cursor_visual_viewport_position, cursor_position) = last_mouse_positions(document);
    page.pointer_lock.state.replace(Some(PointerLockState {
        target: element,
        realm: realm_of_node_document(element.cell()),
        cursor_position,
        cursor_visual_viewport_position,
    }));
    //    2. Queue an element task on the user interaction task source, given this, to perform the following steps:
    //       1. Fire an event named pointerlockchange at this's node document.
    //       2. Resolve the promise.
    for promise in (0..).map_while(|index| promises.get(index)) {
        queue_a_task_to_succeed(vm, element, promise);
    }

    // NB: A pointer capture ends as the pointer is locked, as if the page released it.
    forget_mouse_capture_of_document(vm, document);
}

/// How the pointer lock of a page ends, which the chrome hears of unless it ended the lock itself.
#[derive(Clone, Copy, PartialEq)]
enum LockEnd {
    /// The document released the lock with exitPointerLock().
    ReleasedByDocument,
    /// The page ended the lock otherwise, as its target left the document.
    Released,
    /// The chrome took the lock away, as the user let go of the pointer.
    Lost,
}

/// https://w3c.github.io/pointerlock/#dfn-exit-pointer-lock, given the user agent's pointer-lock target.
fn exit_pointer_lock(vm: &Vm, page: PageStateRef, end: LockEnd) {
    let cx = on_main_thread(vm);
    let Some(state) = page.pointer_lock.state.replace(None) else {
        return;
    };
    let document = node_document(state.target, cx);

    // 1. The system mouse cursor must be displayed again and positioned at cursor position.
    // NB: The chrome shows the cursor again as it lets go of the pointer.
    if end != LockEnd::Lost {
        page.client.did_release_pointer_lock(end == LockEnd::ReleasedByDocument);
    }
    // NB: The hover catches up with where the pointer rests, which it did not follow while the pointer was locked.
    note_hover_may_be_stale_around(document);

    // 2. Queue an element task on the user interaction task source to fire an event named pointerlockchange at the
    //    given element's node document.
    // NB: That is the document the element was in as the lock ended, which an element that left it for another document
    //     no longer is by the time the task runs.
    queue_a_global_task(
        vm,
        state.realm.global_object(),
        TaskSource::UserInteraction,
        document,
        |_, document| fire_a_pointer_lock_event(document, "pointerlockchange"),
    );

    // 3. Exit the pointer lock state by setting pointer-lock target, pointer-lock options, and cursor position to null.
    // NB: The state was taken above.
}

/// https://w3c.github.io/pointerlock/#dom-document-exitpointerlock
pub(crate) fn exit_pointer_lock_of_document(vm: &Vm, document: DomNode) {
    let cx = on_main_thread(vm);
    let page = PageState::of_document_node(document);

    // 1. If the user agent's pointer-lock target is null, then return.
    let Some(target) = page.pointer_lock.target() else {
        return;
    };

    // 2. If pointer-lock target's shadow-including root is not equal to this's node document, return.
    if shadow_including_root(target, cx) != document {
        return;
    }

    // 3. Exit pointer lock with the user agent's pointer-lock target.
    exit_pointer_lock(vm, page, LockEnd::ReleasedByDocument);
}

/// https://w3c.github.io/pointerlock/#dom-documentorshadowroot-pointerlockelement
pub(crate) fn pointer_lock_element(document_or_shadow_root: DomNode, cx: impl OnMainThread) -> Option<DomNode> {
    // Returns null if lock is pending or if pointer is unlocked.
    // NB: A page whose lock request is pending has no pointer-lock target yet.
    let target = PageState::of_document_node(node_document(document_or_shadow_root, cx))
        .pointer_lock
        .target()?;
    dom_bindings::pointer_lock_element(cx, document_or_shadow_root.cell(), target.cell()).map(node_of)
}

/// Pointer lock must be exited if the pointer-lock target becomes disconnected.
///
/// NB: The target of a pending request is looked at as the chrome answers, see handle_lock_request_response().
pub(crate) fn removing_steps(vm: &Vm, document: DomNode) {
    let page = PageState::of_document_node(document);
    let target = page.pointer_lock.target();
    if target.is_some_and(|target| !is_connected(target, on_main_thread(vm))) {
        exit_pointer_lock(vm, page, LockEnd::Released);
    }
}

/// The pointer-lock target of an unloaded document is no longer on the screen.
///
/// NB: Nor does an unloaded document keep its pending lock request. The chrome hears that it let go of it.
pub(crate) fn unloading_cleanup_steps(vm: &Vm, document: DomNode) {
    let cx = on_main_thread(vm);
    let page = PageState::of_document_node(document);
    if page.pointer_lock.pending_request_document() == Some(document) {
        page.pointer_lock.pending_request.replace(None);
        page.client.did_release_pointer_lock(false);
    }
    if page
        .pointer_lock
        .target()
        .is_some_and(|target| node_document(target, cx) == document)
    {
        exit_pointer_lock(vm, page, LockEnd::Released);
    }
}

/// The chrome took the pointer lock of the page away, as the user let go of the pointer.
pub(crate) fn lose_pointer_lock(vm: &Vm, page: PageStateRef) {
    // NB: The activation that the user gave before taking the lock away does not lock the pointer again.
    if let Some(target) = page.pointer_lock.target()
        && let Some(window) = window_from_global_object(realm_of_node_document(target.cell()).global_object())
    {
        window.consume_user_activation();
    }
    exit_pointer_lock(vm, page, LockEnd::Lost);
}
