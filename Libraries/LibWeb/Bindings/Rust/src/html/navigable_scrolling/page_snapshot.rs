/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the scrolls of a navigable do as its page is saved.

use libsnapshot_rust::{SnapshotInParts, Writer};

use super::{NodeCell, scrolling_of_document};

/// Ends the scrolls of the document that are over, also those that the compositor has not answered yet. Their boxes are
/// where they went already.
pub(crate) fn end_scrolls_that_are_over(document: &NodeCell) {
    if let Some(scrolling) = scrolling_of_document(document) {
        let _call_in = scrolling.call_in();
        scrolling.finish_instant_scrolls(|_| true);
        scrolling.end_completed_scroll_sequences();
    }
}

pub(crate) fn refuse_scrolls_under_way(document: &NodeCell, writer: &mut Writer<'_>) {
    if let Some(scrolling) = scrolling_of_document(document) {
        scrolling.refuse_what_files_lack(writer);
    }
}
