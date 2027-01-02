/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of a dialog element, and of the dialogs of a document that are open. None of them is modal.

use ak::Utf16String;
use libsnapshot_rust::{Refusal, Snapshot, SnapshotFlags};

use crate::dom::bindings::{main_thread_and_node, node};
use crate::dom::element_core::DIALOG_IS_MODAL;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::reference_to_node::ReferenceToNode;
use crate::html::dialog::{open_dialogs, restore_dialog, restore_open_dialogs, saved_dialog};
use crate::stage::OnMainThread;

#[derive(Snapshot)]
pub struct SavedDialog {
    #[snapshot("return value")]
    pub(crate) return_value: Utf16String,
    #[snapshot("request close return value")]
    pub(crate) request_close_return_value: Option<Utf16String>,
    #[snapshot("request close source element")]
    pub(crate) request_close_source_element: Option<ReferenceToNode>,
    #[snapshot("previously focused element")]
    pub(crate) previously_focused_element: Option<ReferenceToNode>,
    /// SavedCloseWatcherManager has the close watcher.
    #[snapshot("has a close watcher")]
    pub(crate) has_close_watcher: bool,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(super) enum DialogFlags {
    #[snapshot(refused = "a modal dialog that is open")]
    IsModal = DIALOG_IS_MODAL,
}

pub(crate) fn is_dialog(ReferenceToNode(node): &ReferenceToNode) -> bool {
    node.class_id() == NodeClassId::HTMLDialogElement
}

impl SavedDialog {
    pub(super) fn of(element: NodeRef) -> Option<Self> {
        is_dialog(&ReferenceToNode(element)).then(|| saved_dialog(element))
    }

    pub fn restore(self, cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
        let element = node(cx, element);
        if !is_dialog(&ReferenceToNode(element)) {
            return Err(Refusal::damaged("the state of a dialog in another element"));
        }
        restore_dialog(element, self);
        Ok(())
    }
}

/// https://html.spec.whatwg.org/multipage/interactive-elements.html#open-dialogs-list
#[derive(Snapshot)]
pub struct SavedOpenDialogs {
    /// The one that was opened first comes first.
    #[snapshot("list")]
    pub(crate) list: Vec<ReferenceToNode>,
}

impl SavedOpenDialogs {
    pub fn of(document: NodeRef) -> Self {
        Self {
            list: open_dialogs(document).into_iter().map(ReferenceToNode).collect(),
        }
    }

    pub fn restore(&self, cx: impl OnMainThread, document: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, document) = main_thread_and_node(cx, document);
        if !self.list.iter().all(is_dialog) {
            return Err(Refusal::damaged("an open dialog that is no dialog"));
        }
        restore_open_dialogs(&mut main_thread, document, self.list.iter().map(|dialog| dialog.0));
        Ok(())
    }
}
