/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a page has asked the user interface for, and what it does with the answers. A cell of this holds the state of a
//! Page, which C++ creates along with the page, and traces.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;

use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Trace, Vm};
use libwebcommon_rust::html::cross_process_id::CrossProcessId;

use super::accessibility::AccessibilityUpdates;
use super::console::Console;
use super::dialogs::Dialogs;
use super::find_in_page::FindInPage;
use super::fullscreen::Fullscreen;
use super::geolocation::GeolocationRequests;
use super::media_context_menu::MediaContextMenu;
use super::media_elements::MediaElements;
use super::notifications::Notifications;
use super::page_client::CppPageClient;
use super::pickers::Pickers;
use super::text_services::TextServices;
use super::translation::Translation;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::promise::OnceSteps;
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_of};
use crate::dom::inspector_edits::node_with_id;
use crate::html::devtools_console::devtools_console_of;
use crate::html::navigable::CppNavigable;
use crate::ipc_types::web_content_client::messages::DidStartUsingGamepads;
use crate::ipc_types::web_content_test_client::messages::ResetGamepadAccessForTesting;
use crate::media_session::active_media_session::ActiveMediaSession;
use crate::picture_in_picture::picture_in_picture_controller::PictureInPictureController;
use crate::pointer_lock::PointerLock;
use crate::web_authentication::ceremony::PendingCeremony;
use crate::webdriver::input_commands::WebDriverInput;

unsafe extern "C" {
    fn web_page_state_of_document(document: *mut c_void) -> NonNull<c_void>;
    fn web_page_state_of_navigable(navigable: *mut c_void) -> NonNull<c_void>;
    /// Calls back with the active document of each navigable of the page that this process hosts.
    fn web_page_for_each_hosted_document(
        page: *mut c_void,
        context: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, NonNull<c_void>),
    );
    /// The navigable of the page that has the ID, or null.
    fn web_page_navigable_with_id(page: *mut c_void, id: &CrossProcessId) -> *mut c_void;
}

#[derive(Trace)]
pub(crate) struct PageState {
    pub(super) page: CppCell,
    pub(super) accessibility: AccessibilityUpdates,
    pub(crate) active_media_session: ActiveMediaSession,
    pub(crate) client: CppPageClient,
    #[gc(untraced)]
    pub(super) console: Console,
    /// The versions of the cookies of each domain that a document of the tab read, see `document_cookie`.
    #[gc(untraced)]
    pub(super) cookie_versions: RefCell<Option<SharedMemoryMapping>>,
    pub(super) dialogs: Dialogs,
    #[gc(untraced)]
    did_start_using_gamepads: Cell<bool>,
    /// The find-in-page session, once the page was searched.
    pub(super) find_in_page: GcRefCell<Option<Gc<EmbedderCell<FindInPage>>>>,
    pub(super) fullscreen: Fullscreen,
    pub(super) geolocation: GeolocationRequests,
    /// The element that is selected in the inspector of DevTools.
    pub(super) inspected_node: GcRefCell<Option<DomNode>>,
    pub(super) media_context_menu: MediaContextMenu,
    pub(super) media_elements: MediaElements,
    pub(super) notifications: Notifications,
    pub(super) pickers: Pickers,
    pub(crate) picture_in_picture: PictureInPictureController,
    pub(crate) pointer_lock: PointerLock,
    /// How many videos of the page hold a screen wake lock.
    pub(crate) screen_wake_lock_count: Cell<usize>,
    pub(super) text_services: TextServices,
    pub(super) translation: Translation,
    /// The ceremonies that the documents of the page wait for.
    pub(crate) web_authentication_ceremonies: GcRefCell<Vec<Gc<EmbedderCell<PendingCeremony>>>>,
    pub(crate) webdriver_input: WebDriverInput,
}

pub(crate) type PageStateRef = Gc<EmbedderCell<PageState>>;

static PAGE_STATE_CLASS: EmbedderClass<PageState> = EmbedderClass::new("PageState");

impl EmbedderValue for PageState {
    const CLASS: &'static EmbedderClass<Self> = &PAGE_STATE_CLASS;
}

pub(super) fn run_all(vm: &Vm, steps: &GcRefCell<Vec<OnceSteps>>) {
    let taken = MarkedVec::new(vm);
    taken.extend_from_slice(&core::mem::take(&mut *steps.borrow_mut(vm)));
    for steps in (0..).map_while(|index| taken.get(index)) {
        steps.run(vm);
    }
}

impl PageState {
    pub(crate) fn of_document(document: &CppDocument) -> PageStateRef {
        // SAFETY: The document is live, and its page has its state for as long as it lives.
        unsafe { Gc::from_non_null(web_page_state_of_document(document.as_ptr()).cast()) }
    }

    pub(crate) fn of_navigable(navigable: &CppNavigable) -> PageStateRef {
        // SAFETY: The navigable is live, and its page has its state for as long as it lives.
        unsafe { Gc::from_non_null(web_page_state_of_navigable(navigable.as_ptr()).cast()) }
    }

    pub(crate) fn of_document_node(document: DomNode) -> PageStateRef {
        Self::of_document(&CppDocument::from(document.downcast().expect("it is a document")))
    }

    pub(crate) fn page(&self) -> *mut c_void {
        self.page.as_ptr()
    }

    /// Has the Browser tell this process about its gamepads.
    pub(crate) fn did_start_using_gamepads(&self) {
        if !self.did_start_using_gamepads.replace(true) {
            self.client.post_to_browser(DidStartUsingGamepads {
                page_id: self.client.id(),
            });
        }
    }

    /// Takes the use of gamepads back, so that no test relies on that of an earlier one.
    pub(crate) fn reset_gamepad_access_for_testing(&self) {
        self.did_start_using_gamepads.set(false);
        if let Some(connection) = self.client.test_connection() {
            connection.post(ResetGamepadAccessForTesting {
                page_id: self.client.id(),
            });
        }
    }

    pub(crate) fn hosted_documents<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, CppDocument> {
        unsafe extern "C" fn append(documents: *mut c_void, document: NonNull<c_void>) {
            // SAFETY: LibWeb passes the list below on, along with a live document.
            unsafe {
                (*documents.cast::<MarkedVec<'_, CppDocument>>()).push(CppDocument::from_raw(document.as_ptr()));
            }
        }
        let mut documents = MarkedVec::new(vm);
        // SAFETY: The page is live, and the list outlives the call.
        unsafe { web_page_for_each_hosted_document(self.page.as_ptr(), (&raw mut documents).cast(), append) };
        documents
    }

    /// The node with the unique ID, if it is in a document of the page.
    pub(super) fn node_with_id(&self, id: i64) -> Option<DomNode> {
        let vm = Vm::of_this_thread();
        let node = node_with_id(on_main_thread(vm), id)?;
        let page_of_node = Self::of_document(&document_of(vm, node.cell()));
        (page_of_node.page() == self.page()).then_some(node)
    }

    pub(super) fn navigable_with_id(&self, id: CrossProcessId) -> Option<CppNavigable> {
        // SAFETY: The page is live.
        let navigable = NonNull::new(unsafe { web_page_navigable_with_id(self.page(), &id) })?;
        // SAFETY: LibWeb returns a live navigable.
        Some(unsafe { CppNavigable::from_raw(navigable.as_ptr()) })
    }

    pub(super) fn hosted_navigable_with_id(&self, id: CrossProcessId) -> Option<CppNavigable> {
        self.navigable_with_id(id).filter(CppNavigable::is_local)
    }

    /// The active document of the navigable, if this process hosts it.
    pub(super) fn active_document_of_hosted_navigable(&self, id: CrossProcessId) -> Option<CppDocument> {
        self.hosted_navigable_with_id(id)?.active_document()
    }

    /// The active document of the top-level traversable, if this process hosts it.
    pub(super) fn top_level_document(&self, vm: &Vm) -> Option<CppDocument> {
        let is_top_level = |document: &&CppDocument| {
            let navigable = document.navigable();
            navigable.is_some_and(|navigable| navigable.is_top_level_traversable())
        };
        self.hosted_documents(vm).values().iter().find(is_top_level).cloned()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_state_create(
    page: &LentCppCell<cpp_class::Cell>,
    client: &LentCppCell<cpp_class::PageClient>,
) -> NonNull<c_void> {
    let state = PAGE_STATE_CLASS.allocate(page.vm(), |_| PageState {
        page: CppCell::from_lent(page),
        accessibility: AccessibilityUpdates::default(),
        active_media_session: ActiveMediaSession::default(),
        client: CppPageClient::from_lent(client),
        console: Console::default(),
        cookie_versions: RefCell::default(),
        dialogs: Dialogs::default(),
        did_start_using_gamepads: Cell::default(),
        find_in_page: GcRefCell::default(),
        fullscreen: Fullscreen::default(),
        geolocation: GeolocationRequests::default(),
        inspected_node: GcRefCell::default(),
        media_context_menu: MediaContextMenu::default(),
        media_elements: MediaElements::default(),
        notifications: Notifications::default(),
        pickers: Pickers::default(),
        picture_in_picture: PictureInPictureController::default(),
        pointer_lock: PointerLock::default(),
        screen_wake_lock_count: Cell::default(),
        text_services: TextServices::default(),
        translation: Translation::default(),
        web_authentication_ceremonies: GcRefCell::default(),
        webdriver_input: WebDriverInput::default(),
    });
    state.active_media_session.set_page(page.vm(), state);
    state.as_non_null().cast()
}

/// The page has no DevTools client left to take messages, or to expand the objects of those logged for the last one.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_lose_devtools_client(page: PageStateRef) {
    page.stop_sending_console_output();
    for document in page.hosted_documents(Vm::of_this_thread()).values().iter() {
        if let Some(console) = devtools_console_of(document) {
            console.forget_logged_objects();
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_did_close(page: PageStateRef) {
    page.accessibility.stop();
    page.cancel_active_geolocation_request();
    page.cancel_picker_requests();
}
