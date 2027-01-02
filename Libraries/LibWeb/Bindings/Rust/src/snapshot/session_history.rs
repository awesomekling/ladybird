/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The browser process has the session history entries, and the loaded page has them from there. The file has the
//! objects that script knows them by, including those of entries that have since left the list.

use std::rc::Rc;

use ak::Utf16String;
use libsnapshot_rust::field::SavedBytes;
use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{BasicParseOptions, basic_parse};
use libweb_rust::dom::node_directory::unique_id_of;
use libweb_rust::html::directive_state::DirectiveState;
use libweb_rust::html::document_state::DocumentState;
use libweb_rust::html::session_history_entry::SessionHistoryEntry;
use libwebcommon_rust::referrer_policy::ReferrerPolicy;

use super::window::window_of;
use super::{PageLoader, PageWriter, Stage};
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::Ref;
use crate::bindings::world::{StoredValue, on_main_thread};
use crate::html::navigation::navigation_of_window;
use crate::html::navigation_activation::NavigationActivation;
use crate::html::navigation_history_entry::{NavigationHistoryEntry, hides_url_from_other_documents};

#[derive(Snapshot)]
pub(crate) struct SavedSessionHistory {
    #[snapshot("history.state")]
    pub(crate) state: StoredValue,
    #[snapshot("navigation.entries()")]
    pub(crate) entries: Vec<Ref<NavigationHistoryEntry>>,
    #[snapshot("navigation.activation")]
    pub(crate) activation: Option<Ref<NavigationActivation>>,
}

impl SavedSessionHistory {
    pub(super) fn of(page: &PageWriter<'_>) -> Self {
        let history = page.document.history_if_any();
        let navigation = window_of(page.realm).state().navigation_if_created();
        Self {
            state: history.map_or(StoredValue::NULL, |history| history.stored_state()),
            entries: navigation.map_or_else(Vec::new, |navigation| navigation.entry_list().borrow().clone()),
            activation: navigation.and_then(|navigation| navigation.activation_of()),
        }
    }

    pub(super) fn restore(self, page: &PageLoader<'_>) {
        page.document.history().set_state(self.state);
        // NB: The objects of the file may have no value yet when the window gets its record.
        page.in_stage(Stage::BeforeInsertion, move |page| {
            let navigation = navigation_of_window(page.vm, &window_of(page.realm));
            for entry in navigation.entry_list().borrow_mut(page.vm).iter_mut() {
                if let Some(saved) = self
                    .entries
                    .iter()
                    .find(|saved| Rc::ptr_eq(saved.session_history_entry(), entry.session_history_entry()))
                {
                    *entry = *saved;
                }
            }
            navigation.set_activation(self.activation);
            Ok(())
        });
    }
}

/// What script sees of an entry. The browser process no longer has one that has left the list, so only this tells of it.
#[derive(Snapshot)]
pub(crate) struct SavedSessionHistoryEntry {
    #[snapshot("URL")]
    url: UsvString,
    #[snapshot("key")]
    navigation_api_key: Utf16String,
    #[snapshot("ID")]
    navigation_api_id: Utf16String,
    #[snapshot("state")]
    navigation_api_state: SavedBytes,
    #[snapshot("is of the document")]
    is_of_document: bool,
    #[snapshot("hides its URL")]
    hides_url: bool,
}

impl StandsFor<Rc<SessionHistoryEntry>> for SavedSessionHistoryEntry {
    fn of(entry: &Rc<SessionHistoryEntry>, writer: &mut Writer<'_>) -> Self {
        let page = PageWriter::of(writer);
        let document_state = entry.document_state().expect("the entry has a document state");
        Self {
            url: UsvString::from_utf8(entry.url().serialize(ExcludeFragment::No)),
            navigation_api_key: entry.navigation_api_key(),
            navigation_api_id: entry.navigation_api_id(),
            navigation_api_state: SavedBytes(entry.navigation_api_state().to_vec()),
            is_of_document: entry.document_id() == Some(unique_id_of(on_main_thread(page.vm), page.document.cell())),
            hides_url: hides_url_from_other_documents(document_state.request_referrer_policy()),
        }
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<Rc<SessionHistoryEntry>, Refusal> {
        let page = PageLoader::of(loader);
        let navigation = navigation_of_window(page.vm, &window_of(page.realm));
        let entry = navigation
            .entry_list()
            .borrow()
            .iter()
            .map(|object| object.session_history_entry())
            .find(|entry| entry.navigation_api_id() == self.navigation_api_id)
            .cloned();
        if let Some(entry) = entry {
            return Ok(entry);
        }

        let url = basic_parse(self.url.units(), BasicParseOptions::new())
            .ok_or_else(|| Refusal::damaged("a session history entry has an invalid URL"))?;
        let document_state = if self.is_of_document {
            page.document
                .navigable()
                .and_then(|navigable| navigable.active_session_history_entry())
                .and_then(|entry| entry.document_state())
                .ok_or_else(|| Refusal::damaged("the document has no active session history entry"))?
        } else {
            let state = DocumentState::create(page.document.page().client().allocate_cross_process_id());
            if self.hides_url {
                state.set_request_referrer_policy(ReferrerPolicy::NoReferrer);
            }
            state
        };
        let entry = SessionHistoryEntry::create(DirectiveState::create(None, None));
        entry.set_url(url);
        entry.set_navigation_api_key(self.navigation_api_key);
        entry.set_navigation_api_id(self.navigation_api_id);
        entry.set_navigation_api_state(self.navigation_api_state.0);
        entry.set_document_state(Some(document_state));
        Ok(entry)
    }
}
