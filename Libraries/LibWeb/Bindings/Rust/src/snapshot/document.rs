/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The document of a page. The navigation has made the one that the page is loaded into.

use core::ffi::{CStr, c_char, c_void};
use core::ptr::NonNull;

use libcompositing_rust::css_pixels::{CssPixels, FfiCssPixelSize};
use libjs_rust::api::snapshot::header;
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Snapshot, SnapshotInParts, Writer};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::dom::page_snapshot::reference_to_node::KIND_OF_DOCUMENT;
use libweb_rust::dom::page_snapshot::refuse_what_files_lack_of_node;
use libweb_rust::dom::page_snapshot::saved_dialog::SavedOpenDialogs;
use libweb_rust::dom::page_snapshot::saved_document::{
    DocumentHead, DocumentTimes, MonotonicClock, has_box_at_fallback_position, has_last_remembered_size,
    has_random_style, lay_out_loaded_page,
};
use libweb_rust::dom::page_snapshot::saved_editing::SavedEditing;
use libweb_rust::dom::page_snapshot::saved_focus::SavedFocus;
use libweb_rust::dom::page_snapshot::saved_images::SavedListOfAvailableImages;
use libweb_rust::dom::page_snapshot::saved_scrolling::SavedScrolling;
use libweb_rust::dom::page_snapshot::saved_selection::SavedSelection;
use libweb_rust::dom::page_snapshot::saved_style_element::refuse_style_sheets_without_their_text;
use libweb_rust::html::image_provider::SharedResourceRequestRef;
use libweb_rust::html::meta::referrer_policy_follows_from_meta_elements;

use super::listeners::SavedListeners;
use super::nodes::{self, SavedTree};
use super::observers::{SavedObserversOfDocument, SavedRegisteredObservers};
use super::policies::{SavedPolicy, expect_policies, policies_of, refuse_policies_of_meta_elements};
use super::window::window_of;
use super::{PageLoader, PageWriter, SavedCell, Stage, kind_of};
use crate::bindings::interface::Ref;
use crate::bindings::world::on_main_thread;
use crate::css::image_resources::refuse_images_without_request_of_document;
use crate::dom::abstract_range::cell_of_range;
use crate::dom::range::Range;
use crate::html::custom_element_registry::registry_of;
use crate::html::favicon::{SavedFavicon, wait_for_icons_being_decoded};
use crate::html::navigable_scrolling::page_snapshot::refuse_scrolls_under_way;
use crate::html::preload_entry::refuse_preloaded_resources;
use crate::html::shared_resource_request::{requests_to_save, restore_requests};
use crate::html::shared_responses::refuse_responses_that_requests_wait_for;
use crate::html::timers::unsafe_shared_current_time;
use crate::intersection_observer::document_intersection_observers::refuse_what_files_lack_of_intersection_observers;
use crate::navigation_timing::performance_timing::estimated_monotonic_time_of_the_unix_epoch;
use crate::page::unfinished_work::refuse_unfinished_work;
use crate::selection::selection::object_of_range;

unsafe extern "C" {
    fn web_dom_document_what_no_file_has(document: *mut c_void) -> *const c_char;
    /// Gives the window of the document the size, and writes the size that it had.
    fn web_html_exchange_viewport_size(document: *mut c_void, size: &mut FfiCssPixelSize);
    /// Gives the window of the document the size as the browser does when the user resizes it.
    fn web_html_resize_loaded_page(document: *mut c_void, size: &FfiCssPixelSize);
}

pub(super) static DOCUMENT: Kind = kind_of::<SavedDocument>();

#[derive(Snapshot)]
struct SavedDocument {
    #[snapshot("document")]
    head: DocumentHead,
    #[snapshot("times")]
    times: DocumentTimes,
    /// The page hears if this has changed while it was in its file.
    #[snapshot("had system focus")]
    had_system_focus: bool,
    #[snapshot("policies")]
    policies: Vec<SavedPolicy>,
    #[snapshot("requests for images")]
    requests_for_images: Vec<SharedResourceRequestRef>,
    #[snapshot("list of available images")]
    available_images: SavedListOfAvailableImages,
    /// The icon of the server, if it is there and no link element has one.
    #[snapshot("fallback icon")]
    fallback_icon: Option<SavedFavicon>,
    #[snapshot("tree")]
    tree: SavedTree,
    #[snapshot("editing")]
    editing: SavedEditing,
    /// With its range as script sees it.
    #[snapshot("selection")]
    selection: Option<(Ref<Range>, SavedSelection)>,
    #[snapshot("focus")]
    focus: SavedFocus,
    #[snapshot("open dialogs")]
    open_dialogs: SavedOpenDialogs,
    #[snapshot("scrolling")]
    scrolling: SavedScrolling,
    #[snapshot("listeners")]
    listeners: SavedListeners,
    #[snapshot("observers")]
    registered_observers: SavedRegisteredObservers,
    #[snapshot("observers of the page")]
    observers: SavedObserversOfDocument,
}

fn clock() -> MonotonicClock {
    MonotonicClock {
        now: unsafe_shared_current_time(),
        unix_epoch: estimated_monotonic_time_of_the_unix_epoch(),
    }
}

impl SavedCell for SavedDocument {
    const NAME: &'static str = KIND_OF_DOCUMENT;
    type Cell = NodeRef;

    fn cell_from(cell: AnyCell) -> NodeRef {
        nodes::as_node(header(cell)).expect("rule_of() gives this kind to the document")
    }

    fn refuse_what_files_lack(document: NodeRef, page: &PageWriter<'_>, writer: &mut Writer<'_>) {
        let cx = on_main_thread(page.vm);
        refuse_unfinished_work(page.vm, writer, &page.document);
        refuse_what_files_lack_of_node(document, writer);
        // SAFETY: The document is live, and the answer is a literal.
        unsafe {
            let refused = web_dom_document_what_no_file_has(page.document.as_ptr());
            if !refused.is_null() {
                writer.refuse(CStr::from_ptr(refused).to_string_lossy());
            }
        }
        refuse_policies_of_meta_elements(&page.document, writer);
        let referrer_policy = page.document.policy_container().referrer_policy();
        if !referrer_policy_follows_from_meta_elements(cx, document.cell(), referrer_policy) {
            writer.refuse("a referrer policy that the meta elements don't give again");
        }
        refuse_scrolls_under_way(document.cell(), writer);
        if has_random_style(cx, document.cell()) {
            writer.refuse("a value of random() in a style");
        }
        if has_last_remembered_size(cx, document.cell()) {
            writer.refuse("a size that an element remembers for contain-intrinsic-size: auto");
        }
        if has_box_at_fallback_position(cx, document.cell()) {
            writer.refuse("a box at a fallback position of position-try-fallbacks");
        }
        refuse_style_sheets_without_their_text(cx, document.cell(), writer);
        page.document.font_computer().refuse_what_files_lack(writer);
        page.document.history_if_any().refuse_what_files_lack(writer);
        refuse_images_without_request_of_document(&page.document, writer);
        wait_for_icons_being_decoded(&page.document, writer);
        refuse_preloaded_resources(&page.document, writer);
        refuse_what_files_lack_of_intersection_observers(&page.document, writer);
        refuse_responses_that_requests_wait_for(&page.document, writer);
        let registry = dom_bindings::look_up_a_custom_element_registry(on_main_thread(page.vm), document.cell());
        if let Some(registry) = registry {
            registry_of(registry).refuse_what_files_lack(writer);
        }
    }

    fn of(document: NodeRef, page: &PageWriter<'_>) -> Self {
        Self {
            head: DocumentHead::of(on_main_thread(page.vm), document.cell()),
            times: DocumentTimes::of(on_main_thread(page.vm), document.cell(), clock()),
            had_system_focus: page.document.page().had_system_focus_when_frozen(),
            policies: policies_of(&page.document),
            requests_for_images: requests_to_save(&page.document),
            available_images: SavedListOfAvailableImages::of(on_main_thread(page.vm), document.cell()),
            fallback_icon: SavedFavicon::fallback_of(&page.document),
            tree: SavedTree::of(document),
            editing: SavedEditing::of(on_main_thread(page.vm), document),
            // SAFETY: The selection keeps its range alive.
            selection: SavedSelection::of(on_main_thread(page.vm), document)
                .map(|(range, selection)| (object_of_range(unsafe { range.as_ref() }), selection)),
            focus: SavedFocus::of(document),
            open_dialogs: SavedOpenDialogs::of(document),
            scrolling: SavedScrolling::of(on_main_thread(page.vm), document, window_of(page.realm).core()),
            listeners: SavedListeners::of(NonNull::from(document.cell()).cast()),
            registered_observers: SavedRegisteredObservers::of(page, document.cell()),
            observers: SavedObserversOfDocument::of(page),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        let document = nodes::cell_of(PageLoader::of(loader).document.cell());
        Ok(document.as_non_null().cast())
    }

    fn restore(self, document: NodeRef, page: &PageLoader<'_>) -> Result<(), Refusal> {
        let Self {
            head,
            times,
            requests_for_images,
            available_images,
            fallback_icon,
            editing,
            selection,
            focus,
            open_dialogs,
            scrolling,
            ..
        } = self;
        expect_policies(&self.policies, &page.document)?;
        let (width, height) = head.viewport_size;
        page.viewport_size_of_styles.set(FfiCssPixelSize {
            width: CssPixels::from_raw(width),
            height: CssPixels::from_raw(height),
        });
        page.document
            .page()
            .set_had_system_focus_when_frozen(self.had_system_focus);
        page.in_stage(Stage::BeforeInsertion, move |page| {
            let (cx, document) = (on_main_thread(page.vm), page.document.cell());
            head.restore(cx, document)?;
            times.restore(cx, document, clock())?;
            restore_requests(page.vm, &page.document, requests_for_images)?;
            available_images.restore(cx, document);
            editing.restore_before_insertion(cx, document);
            page.in_stage(Stage::Interaction, move |page| {
                let (cx, document) = (on_main_thread(page.vm), page.document.cell());
                if let Some((range, selection)) = selection {
                    selection.restore(cx, document, cell_of_range(&range))?;
                }
                focus.restore(cx, document);
                open_dialogs.restore(cx, document)?;
                editing.restore_command_overrides(cx, document);
                scrolling.restore(cx, document, window_of(page.realm).core())
            });
            page.in_stage(Stage::OnceLoaded, |page| {
                let (cx, document) = (on_main_thread(page.vm), page.document.cell());
                SavedFocus::tell_what_follows_it(cx, document);
                SavedEditing::tell_browser_of_user_edits(cx, document);
                Ok(())
            });
            // NB: The elements give the document its style sheets in the same stage, so this waits until they are done.
            page.in_stage(Stage::StyleSheets, |page| {
                page.in_stage(Stage::StyleSheets, |page| {
                    head.restore_preferred_css_style_sheet_set_name(on_main_thread(page.vm), page.document.cell());
                    Ok(())
                });
                Ok(())
            });
            Ok(())
        });
        if let Some(icon) = fallback_icon {
            page.in_stage(Stage::OnceLoaded, |page| icon.restore_fallback(page.vm, &page.document));
        }
        self.tree.restore(page, document);
        self.listeners.restore(page, NonNull::from(document.cell()).cast());
        self.registered_observers.restore(page, document);
        self.observers.restore(page);
        Ok(())
    }
}

/// Gives the elements of the loaded page the styles and the boxes that they had. If the window has another size by now,
/// they change from these as they do in any window that is resized.
pub(super) fn lay_out(page: &PageLoader<'_>) {
    let mut size = page.viewport_size_of_styles.get();
    // SAFETY: The document is live and the active one of its navigable.
    unsafe { web_html_exchange_viewport_size(page.document.as_ptr(), &mut size) };
    lay_out_loaded_page(on_main_thread(page.vm), page.document.cell());
    // SAFETY: As above.
    unsafe { web_html_resize_loaded_page(page.document.as_ptr(), &size) };
}
