/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of the selection of a document besides its Range, which is an object that script can hold.

use core::ffi::c_void;
use core::ptr::NonNull;

use libsnapshot_rust::{Refusal, Snapshot, Writer};

use crate::dom::bindings::{may_run_script_and_node, node};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::reference_to_node::ReferenceToNode;
use crate::dom::range::{RangeCell, static_range_is_valid};
use crate::html::input_shadow_tree::{create_shadow_tree_if_needed, ensure_text_node};
use crate::html::text_control::{TEXT_AFFINITY_DOWNSTREAM, TEXT_AFFINITY_UPSTREAM};
use crate::selection::core::{SelectionDirection, selection_object_of};
use crate::stage::{MainThread, MayRunScript, OnMainThread};

#[derive(Snapshot)]
pub struct SavedSelection {
    #[snapshot("in a shadow tree of the user agent")]
    in_shadow_tree_of_user_agent: Option<SelectionInShadowTree>,
    #[snapshot("direction")]
    direction: SelectionDirection,
    /// Whether the focus, where a line wraps, is at the end of the line rather than at the start of the next one.
    #[snapshot("focus is upstream")]
    focus_is_upstream: bool,
    #[snapshot("inline coordinate that moves to other lines keep")]
    preferred_inline_coordinate: Option<i32>,
}

/// What is selected in a shadow tree of the user agent, where script sees a range in front of the host instead. No file
/// has such a tree, which is made again as a whole.
#[derive(Snapshot)]
struct SelectionInShadowTree {
    #[snapshot("host")]
    host: ReferenceToNode,
    #[snapshot("start")]
    start: PointInShadowTree,
    #[snapshot("end")]
    end: PointInShadowTree,
}

#[derive(Snapshot)]
struct PointInShadowTree {
    /// The index of each node on the way from the root of the tree to the node.
    #[snapshot("way")]
    way: Vec<u32>,
    #[snapshot("offset")]
    offset: u32,
}

impl PointInShadowTree {
    fn of((node, offset): (NodeRef, u32)) -> Self {
        let index_of = |node: NodeRef| core::iter::successors(node.previous_sibling(), |node| node.previous_sibling());
        let nodes_below_root =
            core::iter::successors(Some(node), |node| node.parent()).take_while(|node| node.parent().is_some());
        let mut way: Vec<_> = nodes_below_root.map(|node| index_of(node).count() as u32).collect();
        way.reverse();
        Self { way, offset }
    }

    fn find(&self, main_thread: &MainThread<'_>, root: NodeRef) -> Option<(NodeRef, u32)> {
        let mut way = self.way.iter();
        let node = way.try_fold(root, |parent, &index| parent.children().nth(index as usize))?;
        (self.offset as usize <= node.read(main_thread).length()).then_some((node, self.offset))
    }
}

impl SelectionInShadowTree {
    fn find(&self, main_thread: &mut MayRunScript<'_>) -> Option<((NodeRef, u32), (NodeRef, u32))> {
        let host = self.host.0;
        // NB: The first style of an input makes its shadow tree, and a loaded page has no style yet.
        if host.class_id() == NodeClassId::HTMLInputElement {
            create_shadow_tree_if_needed(main_thread, host);
            ensure_text_node(main_thread, host);
        }
        let root = host.shadow_root()?;
        Some((self.start.find(main_thread, root)?, self.end.find(main_thread, root)?))
    }
}

/// Refuses the page for what it has selected from one tree into another, as from a text into a control below it.
pub(super) fn refuse_selection_across_trees(document: NodeRef, writer: &mut Writer<'_>) {
    if selection_object_of(document).is_some_and(|selection| selection.composed_range().is_some()) {
        writer.refuse("a selection that starts and ends in different trees");
    }
}

/// The range of a selection in a shadow tree of the user agent, which is made again with the selection.
pub fn range_that_script_does_not_see(cx: impl OnMainThread, document: &NodeCell) -> Option<NonNull<c_void>> {
    let selection = selection_object_of(node(cx, document))?;
    let range = selection
        .range()
        .filter(|_| selection.range() != selection.range_for_script());
    range.map(NonNull::cast)
}

impl SavedSelection {
    /// The selection of the document, and its range as script sees it.
    pub fn of(cx: impl OnMainThread, document: NodeRef) -> Option<(NonNull<RangeCell>, Self)> {
        let selection = selection_object_of(document)?;
        let range = selection.range_for_script()?;
        let (start, end) = selection.points(&MainThread::of(cx))?;
        // NB: Without a host this leads to a node of the tree, which no file has, so that the page is refused.
        let host = start.0.root().host().unwrap_or(start.0);
        let in_shadow_tree_of_user_agent = (selection.range() != Some(range)).then(|| SelectionInShadowTree {
            host: ReferenceToNode(host),
            start: PointInShadowTree::of(start),
            end: PointInShadowTree::of(end),
        });
        let selection = Self {
            in_shadow_tree_of_user_agent,
            direction: selection.direction(),
            focus_is_upstream: selection.focus_affinity() != TEXT_AFFINITY_DOWNSTREAM,
            preferred_inline_coordinate: selection.preferred_inline_coordinate(),
        };
        Some((range, selection))
    }

    /// Selects what was selected, for once the form controls have their state. Nobody hears of it.
    pub fn restore(&self, cx: impl OnMainThread, document: &NodeCell, range: &RangeCell) -> Result<(), Refusal> {
        let (mut main_thread, document) = may_run_script_and_node(cx, document);
        let main_thread = &mut main_thread;
        let damaged = || Refusal::damaged("something is selected where the page has nothing");
        let points_in_shadow_tree = self.in_shadow_tree_of_user_agent.as_ref();
        let points_in_shadow_tree = points_in_shadow_tree
            .map(|selection| selection.find(main_thread).ok_or_else(damaged))
            .transpose()?;
        let focus_affinity = match self.focus_is_upstream {
            true => TEXT_AFFINITY_UPSTREAM,
            false => TEXT_AFFINITY_DOWNSTREAM,
        };
        let selection = selection_object_of(document).expect("a document is made with a selection");
        selection.restore(
            main_thread,
            range,
            points_in_shadow_tree,
            self.direction,
            focus_affinity,
        );
        selection.set_preferred_inline_coordinate(self.preferred_inline_coordinate);
        // SAFETY: The selection keeps its range alive.
        let is_valid = selection
            .range()
            .is_some_and(|range| unsafe { static_range_is_valid(main_thread, range.as_ref().core()) });
        is_valid.then_some(()).ok_or_else(damaged)
    }
}
