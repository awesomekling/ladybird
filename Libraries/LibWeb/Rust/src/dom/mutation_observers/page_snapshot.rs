/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What page snapshots need to know of the registered observer lists of nodes.

use core::ptr::NonNull;

use libsnapshot_rust::{SnapshotFlags, SnapshotInParts, Writer};

use super::*;

#[derive(SnapshotFlags)]
#[repr(u8)]
pub enum MutationObserverOptions {
    #[snapshot("childList")]
    ChildList = OBSERVE_CHILD_LIST,
    #[snapshot("attributes")]
    Attributes = OBSERVE_ATTRIBUTES,
    #[snapshot("characterData")]
    CharacterData = OBSERVE_CHARACTER_DATA,
    #[snapshot("subtree")]
    Subtree = OBSERVE_SUBTREE,
    #[snapshot("attributeOldValue")]
    AttributeOldValue = OBSERVE_ATTRIBUTE_OLD_VALUE,
    #[snapshot("characterDataOldValue")]
    CharacterDataOldValue = OBSERVE_CHARACTER_DATA_OLD_VALUE,
    #[snapshot("attributeFilter is present")]
    HasAttributeFilter = OBSERVE_HAS_ATTRIBUTE_FILTER,
}

pub struct RegisteredObserverInList {
    pub observer: NonNull<MutationObserverCell>,
    pub options: u8,
    pub attribute_filter: Vec<ak::Utf16FlyString>,
}

/// Without the transient registered observers, which keep the page from being saved for now.
pub fn registered_observers_of(cx: impl OnMainThread, node: &NodeCell) -> Vec<RegisteredObserverInList> {
    let node = crate::dom::bindings::node(cx, node);
    let Some(list) = registered_observer_list(node) else {
        return Vec::new();
    };
    list.entries()
        .iter()
        .filter(|entry| !entry.is_transient())
        .map(|entry| RegisteredObserverInList {
            observer: NonNull::from(entry.observer()),
            options: entry.options.get(),
            attribute_filter: entry.clone_attribute_filter(),
        })
        .collect()
}

impl SnapshotInParts for RegisteredObserverList {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if self.entries().iter().any(RegisteredObserver::is_transient) {
            writer.refuse_for_now("a node that was removed while a MutationObserver observed it");
        }
    }
}
