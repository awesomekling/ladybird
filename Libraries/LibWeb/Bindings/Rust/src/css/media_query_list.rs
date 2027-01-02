/*
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! MediaQueryList, https://drafts.csswg.org/cssom-view/#the-mediaquerylist-interface

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::snapshot::RealmLoader;
use libjs_rust::api::{Gc, Realm, Trace, Vm};
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};
use libweb_rust::dom::cssom_view::update_layout_for_media_queries_of_a_frame;
use libweb_rust::{NativeMediaList, NativeMediaQueries, media_queries_match_document};

use crate::bindings::WebIdlResult;
use crate::bindings::callback::CallbackInterface;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::css::document_media_query_lists::add_media_query_list;
use crate::css::media_query_list_event::{MediaQueryListEvent, MediaQueryListEventInit};
use crate::dom::document::CppDocument;
use crate::dom::event::EventInit;
use crate::dom::event_target::{FlattenedOptions, add_an_event_listener};
use crate::snapshot::observers::DocumentOfPage;

const CHANGE: &str = "change";

/// What matchMedia() made of a text. Files have the text, as the serialization of the queries rounds their numbers.
pub(crate) struct ParsedMediaQueryList {
    text: Utf16String,
    queries: NativeMediaQueries,
}

impl ParsedMediaQueryList {
    pub(crate) fn parse(text: Utf16String) -> Self {
        let queries = NativeMediaList::parse(text.as_units()).queries();
        Self { text, queries }
    }
}

impl SnapshotField for ParsedMediaQueryList {
    fn wire() -> Wire {
        Utf16String::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let Self { text, queries: _ } = self;
        text.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        Utf16String::read(loader).map(Self::parse)
    }
}

// https://drafts.csswg.org/cssom-view/#the-mediaquerylist-interface
#[derive(Snapshot, Trace)]
pub(crate) struct MediaQueryList {
    #[snapshot("event target")]
    event_target: CppEventTarget,
    #[snapshot(made_again = "the realm of the page", init = RealmLoader::of(loader).realm)]
    realm: Gc<Realm>,

    // A MediaQueryList object has an associated media query list and an associated document set on creation.
    #[snapshot("document", with = DocumentOfPage)]
    document: CppDocument,
    #[gc(untraced)]
    #[snapshot("media")]
    media: ParsedMediaQueryList,

    // NB: Whether the media query list matched as of its last evaluation.
    #[snapshot("matches")]
    matches: Cell<bool>,
    #[snapshot("has changed state")]
    has_changed_state: Cell<bool>,
}

impl Wrappable for MediaQueryList {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl MediaQueryList {
    /// A new MediaQueryList of `document`, whose media query list is `media`.
    pub(crate) fn create(vm: &Vm, document: CppDocument, media: ParsedMediaQueryList) -> Ref<Self> {
        let object = allocate(vm, |_| MediaQueryList {
            event_target: CppEventTarget::new(),
            realm: document.relevant_settings_object().realm(),
            document,
            media,
            matches: Cell::new(false),
            has_changed_state: Cell::new(false),
        });
        object.evaluate(vm);
        add_media_query_list(vm, on_main_thread(vm), object.document.cell(), object);
        object
    }

    fn evaluate(&self, vm: &Vm) -> bool {
        let matches = media_queries_match_document(on_main_thread(vm), self.document.cell(), &self.media.queries, true);
        self.matches.set(matches);
        matches
    }

    fn current_matches(&self, vm: &Vm) -> bool {
        let did_match = self.matches.get();

        // NB: If our document is inside a frame, we need to update layout since that may cause our frame (and thus
        //     viewport) to resize.
        if let Some(container_document) = self
            .document
            .navigable()
            .and_then(|navigable| navigable.container_document())
        {
            update_layout_for_media_queries_of_a_frame(on_main_thread(vm), container_document.cell());
            self.evaluate(vm);
        }

        let now_matches = self.matches.get();
        if did_match != now_matches {
            self.has_changed_state.set(true);
        }
        now_matches
    }

    /// Whether the list has to outlive its last script reference, to receive change events.
    pub(crate) fn has_change_listener(&self) -> bool {
        self.event_target.has_event_listener(CHANGE)
    }

    // https://drafts.csswg.org/cssom-view/#evaluate-media-queries-and-report-changes
    pub(crate) fn evaluate_and_report_change(&self, vm: &Vm) {
        let did_match = self.current_matches(vm);
        let now_matches = self.evaluate(vm);
        let did_change_internally = self.has_changed_state.replace(false);

        // 1. If target’s matches state has changed since the last time these steps were run, fire an event at target
        //    using the MediaQueryListEvent constructor, with its type attribute initialized to change, its isTrusted
        //    attribute initialized to true, its media attribute initialized to target’s media, and its matches
        //    attribute initialized to target’s matches state.
        if did_change_internally || did_match != now_matches {
            let event_init = MediaQueryListEventInit {
                parent: EventInit::default(),
                matches: now_matches,
                media: self.media.queries.media_text(),
            };
            let event = MediaQueryListEvent::create(vm, &Utf16String::from_ascii(CHANGE.as_bytes()), event_init);
            self.event_target.dispatch_event(event);
        }
    }

    // https://drafts.csswg.org/cssom-view/#dom-mediaquerylist-media
    pub(crate) fn media(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.media.queries.media_text())
    }

    // https://drafts.csswg.org/cssom-view/#dom-mediaquerylist-matches
    pub(crate) fn matches(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.current_matches(cx.vm()))
    }

    // https://www.w3.org/TR/cssom-view/#dom-mediaquerylist-addlistener
    pub(crate) fn add_listener(
        &self,
        cx: &BrandedCallContext<'_>,
        callback: Option<CallbackInterface>,
    ) -> WebIdlResult<()> {
        // 1. If listener is null, terminate these steps.
        let Some(callback) = callback else {
            return Ok(());
        };

        // 2. Append an event listener to the associated list of event listeners with type set to change, callback set
        //    to listener, and capture set to false, unless there already is an event listener in that list with the
        //    same type, callback, and capture.
        //    (NOTE: capture is set to false by default)
        let callback = callback.cell();
        add_an_event_listener(
            cx.vm(),
            self.event_target.cell(),
            Utf16FlyString::from_utf8(CHANGE),
            Some((callback.callback_object(), callback.callback_context())),
            None,
            FlattenedOptions::default(),
        );
        Ok(())
    }

    // https://www.w3.org/TR/cssom-view/#dom-mediaquerylist-removelistener
    pub(crate) fn remove_listener(
        &self,
        _: &BrandedCallContext<'_>,
        callback: Option<CallbackInterface>,
    ) -> WebIdlResult<()> {
        // 1. Remove an event listener from the associated list of event listeners, whose type is change, callback is
        //    listener, and capture is false.
        // NB: While the spec doesn't technically use remove_event_listener and instead manipulates the list directly,
        //     every major engine uses remove_event_listener. This means if an event listener removes another event
        //     listener that comes after it, the removed event listener will not be invoked.
        if let Some(callback) = callback {
            self.event_target
                .remove_event_listener_without_options(CHANGE, &callback);
        }
        Ok(())
    }
}
