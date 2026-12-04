/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether the committed border box of a box, its size and its place, holds while layout work is pending elsewhere: a
//! read of the box's client rects can answer from the committed layout and leave the pending work to the next rendering
//! update.
//!
//! In block flow, a box is placed by its containing blocks and by the content before it in their block formatting
//! contexts. Content after it moves it only through a few features the walk refuses on the boxes it is placed in:
//! insets from the bottom, content alignment, percentage offsets from an automatic block size, collapsing through an
//! empty box, and scroll offsets that shrinking content clamps. Content before it moves it unless the change is shut
//! inside a box that keeps its margin box, collapses no margin through its top and lets no float out: an isolating box.

use crate::css::computed_value_types::ComputedLengthPercentageOrAuto;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{align_content, positioning};
use crate::css::style::RetainedState;
use crate::css::style::bridge::element_adjustment_fact;
use crate::css::style::tree::StyleNodeID;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::{
    AncestorFact, GENERATED_FOR_AFTER, GENERATED_FOR_BEFORE, NodeFlag, NodeKind, NodeSlotId, pseudo_kind_of,
};
use crate::layout::node_facts;
use crate::layout::tree_update_marks::layout_tree_update_reuse_reason;

/// A layout tree update mark that a layout tree build has not answered yet, as the marks hold it.
pub(crate) struct PendingLayoutTreeUpdateMark {
    pub(crate) node: StyleNodeID,
    pub(crate) reuse_reasons: u8,
    /// Whether the mark changes the counters, the quotes or the list item numbers after the node's box.
    pub(crate) moves_generated_content_after: bool,
}

/// Where a pending change is, as the boxes of the committed layout hold it.
#[derive(Clone, Copy)]
enum PendingChange {
    /// The box itself may change, in its size, its kind or its place.
    Box(NodeSlotId),
    /// The content of the box may change, while the box keeps its style.
    ContentOf(NodeSlotId),
}

/// Past this many pending changes, a read takes the full layout update rather than a long search.
const MOST_PENDING_CHANGES: usize = 512;

/// Past this many elements, the walk over what an isolating box holds gives up.
const MOST_ELEMENTS_WALKED_INSIDE: usize = 128;

/// Whether `value` is a length, which resolves without a containing block.
fn is_fixed_length(value: &ComputedLengthPercentageOrAuto) -> bool {
    !value.is_auto() && !value.contains_percentage()
}

/// Whether `value` is a length of zero.
fn is_zero_length(value: &ComputedLengthPercentageOrAuto) -> bool {
    is_fixed_length(value) && value.to_px(Default::default()) == Default::default()
}

/// Whether `style` gives its box a transform of any kind, a perspective, or sticky positioning, which place it by sizes
/// and scroll offsets that pending layout can change.
fn has_transform_or_sticky_position(style: ComputedValuesView<'_>) -> bool {
    let transform = style.transform();
    !transform.transformations.pointer.is_null()
        || !transform.rotate.pointer.is_null()
        || !transform.translate.pointer.is_null()
        || !transform.scale.pointer.is_null()
        || transform.has_offset_path
        || transform.has_perspective
        || style.position() == positioning::STICKY
}

/// What a box holds that may reach out of it, as one walk over its content finds it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ContentReach {
    /// Margins that are not zero, which may collapse through the box's top.
    Margins,
    /// Floats, which may stick out of the box.
    Floats,
}

/// What the walk over the content of a box sees of one element, pseudo-element or box.
struct ContentEntry<'a> {
    style: ComputedValuesView<'a>,
    /// Whether the entry is a box whose content is laid out in a formatting context of its own, or not laid out with the
    /// rest, so the walk does not go into it.
    keeps_content_to_itself: bool,
}

impl ContentEntry<'_> {
    /// Whether the entry reaches out of the box it is in, in the ways `reach` names. An entry that is out of flow, or
    /// displays nothing, reaches nothing out.
    fn reaches_out(&self, reach: &[ContentReach]) -> bool {
        let style = self.style;
        let display = style.display();
        if display.is_none() || style.is_absolutely_positioned() {
            return false;
        }
        if style.is_floating() {
            return reach.contains(&ContentReach::Floats);
        }
        if display.is_block_outside() && reach.contains(&ContentReach::Margins) {
            let margin = &style.surround().margin;
            return !is_zero_length(&margin.top) || !is_zero_length(&margin.bottom);
        }
        false
    }

    /// Whether the walk goes on into what the entry holds.
    fn holds_content_laid_out_with_its_parent(&self) -> bool {
        let style = self.style;
        let display = style.display();
        !(display.is_none()
            || style.is_absolutely_positioned()
            || style.is_floating()
            || self.keeps_content_to_itself
            || style.own_style_establishes_block_formatting_context()
            || !(display.is_flow_inside() || display.is_contents()))
    }
}

impl LayoutNodeArena {
    /// Whether the committed border box of the box `node` still holds while layout work is pending for other boxes, for
    /// a read of its client rects: see this module. `chain` names the elements whose boxes the box is laid out in now,
    /// from its own element up, as for [`Self::committed_box_size_is_independent_of_content`], and `pending_marks` the
    /// layout tree update marks no build answered yet.
    pub(crate) fn committed_box_rect_is_independent_of_pending_changes(
        &self,
        engine: &RetainedState,
        pending_marks: &[PendingLayoutTreeUpdateMark],
        node: NodeSlotId,
        chain: &[u32],
        viewport_size: (i32, i32),
        in_quirks_mode: bool,
    ) -> bool {
        if !self.target_size_is_independent_of_content(node, chain, viewport_size, in_quirks_mode)
            || !self.box_is_placed_by_its_containing_blocks_alone(node)
        {
            return false;
        }
        let Some(changes) = self.pending_changes(engine, pending_marks) else {
            return false;
        };

        let mut target_ancestors: smallvec::SmallVec<[NodeSlotId; 32]> = smallvec::SmallVec::new();
        let mut ancestor = node;
        while !ancestor.is_invalid() {
            target_ancestors.push(ancestor);
            ancestor = self.data(ancestor).parent.get();
        }
        // NB: The committed boxes still have the styles they were laid out with, so a style change that only repaints
        //     one of them, such as a new transform, shows in the published style alone.
        let published_style_moves_box = target_ancestors.iter().any(|&ancestor| {
            self.node_style_node(ancestor).is_some_and(|element| {
                engine
                    .published_style_view(element, None)
                    .is_none_or(has_transform_or_sticky_position)
            })
        });
        if published_style_moves_box {
            return false;
        }
        let target_label = self.node_pre_order_label(node);
        let target_successor_label = self.pre_order_label_of_subtree_successor(node);
        let box_is_changed = |row: NodeSlotId| {
            changes
                .iter()
                .any(|change| matches!(change, PendingChange::Box(changed) if *changed == row))
        };

        let mut target_keeps_its_place_with_content_changes: Option<bool> = None;
        for &change in &changes {
            let (row, own_box_changes) = match change {
                PendingChange::Box(row) => (row, true),
                PendingChange::ContentOf(row) => (row, false),
            };
            let label = self.node_pre_order_label(row);
            if row == node && own_box_changes {
                return false;
            }
            if row == node || (target_label < label && label < target_successor_label) {
                // NB: The size of the box holds whatever it contains, but the margins of its content may collapse
                //     through its top.
                let keeps_its_place = *target_keeps_its_place_with_content_changes
                    .get_or_insert_with(|| self.content_cannot_move_box(engine, node, &[ContentReach::Margins]));
                if !keeps_its_place {
                    return false;
                }
                continue;
            }
            if target_ancestors.contains(&row) {
                // NB: A child of a box the target is placed in may enter or leave the list before the target.
                return false;
            }

            // The change is beside the target: below `branch`, a child of `meeting` whose subtree holds the target's.
            let mut branch = row;
            let mut meeting = self.data(row).parent.get();
            while !target_ancestors.contains(&meeting) {
                if meeting.is_invalid() {
                    return false;
                }
                branch = meeting;
                meeting = self.data(meeting).parent.get();
            }
            let Some(meeting_index) = target_ancestors
                .iter()
                .position(|&ancestor| ancestor == meeting)
                .filter(|&index| index != 0)
            else {
                return false;
            };
            let target_branch = target_ancestors[meeting_index - 1];
            if self.node_pre_order_label(branch) > self.node_pre_order_label(target_branch) {
                continue;
            }

            // A change before the target needs an isolating box between it and the boxes the target is placed in.
            // NB: An absolutely positioned box that stays one, or goes, moves no box in flow.
            if own_box_changes && self.box_stays_out_of_flow(engine, row) {
                continue;
            }
            let mut candidate = if own_box_changes {
                if row == branch {
                    return false;
                }
                self.data(row).parent.get()
            } else {
                row
            };
            loop {
                if self.box_isolates_changes_inside(engine, candidate, branch, &box_is_changed, in_quirks_mode) {
                    break;
                }
                if candidate == branch {
                    return false;
                }
                candidate = self.data(candidate).parent.get();
            }
        }
        true
    }

    /// Whether the size of the box `node` holds as [`Self::committed_box_size_is_independent_of_content`] says, for both
    /// axes, where a replaced box with a fixed width and height takes its size from them alone.
    fn target_size_is_independent_of_content(
        &self,
        node: NodeSlotId,
        chain: &[u32],
        viewport_size: (i32, i32),
        in_quirks_mode: bool,
    ) -> bool {
        if node.is_invalid() || !self.slot_is_live(node) || !self.replaced_box_size_is_fixed(node) {
            return self.committed_box_size_is_independent_of_content(node, chain, viewport_size, true, in_quirks_mode);
        }
        let Some(marked_rows) = &self.rows_marked_for_layout_ahead_of_layout else {
            return false;
        };
        let Some((own_element, ancestors)) = chain.split_first() else {
            return false;
        };
        if marked_rows.contains(&node) || self.node_style_node(node).map(StyleNodeID::raw) != Some(*own_element) {
            return false;
        }
        self.committed_box_size_is_independent_of_content(
            self.data(node).parent.get(),
            ancestors,
            viewport_size,
            false,
            in_quirks_mode,
        )
    }

    /// Whether `node` is the box of a canvas or an image whose width and height are both fixed lengths, which no natural
    /// size and no containing block change.
    fn replaced_box_size_is_fixed(&self, node: NodeSlotId) -> bool {
        let data = self.data(node);
        if !matches!(data.kind.get(), NodeKind::CanvasBox | NodeKind::ImageBox)
            || node_facts::has_flag(data, NodeFlag::IsFlexItem)
            || node_facts::has_flag(data, NodeFlag::IsGridItem)
            || node_facts::has_flag(data, NodeFlag::IsInUserAgentShadowTree)
            || node_facts::has_ancestor_fact(data, AncestorFact::ParentLaysOutInColumns)
            || node_facts::has_ancestor_fact(data, AncestorFact::ParentUsesMathLayout)
            || node_facts::node_uses_anchor_positioning(data)
        {
            return false;
        }
        let Some(style) = node_facts::node_style_view(data) else {
            return false;
        };
        style.display().is_block_outside()
            && style.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB
            && super::content_independent_size::size_is_fixed(style.width())
            && super::content_independent_size::size_is_fixed(style.height())
            && style.min_width().is_auto()
            && style.min_height().is_auto()
            && style.max_width().is_none()
            && style.max_height().is_none()
    }

    /// Whether the place of the box `node` follows from the places and the inline sizes of its containing blocks, and
    /// the content before it in block flow: each box from it up is a block-level box in block flow, or an absolutely
    /// positioned box placed by its left and top insets, none of them floats, is offset by percentages, uses anchor
    /// positioning or is transformed, and no block container they are in aligns its content.
    fn box_is_placed_by_its_containing_blocks_alone(&self, node: NodeSlotId) -> bool {
        let mut current = node;
        loop {
            let data = self.data(current);
            if data.kind.get() == NodeKind::Viewport {
                return true;
            }
            if node_facts::has_flag(data, NodeFlag::Anonymous) || node_facts::node_uses_anchor_positioning(data) {
                return false;
            }
            let Some(style) = node_facts::node_style_view(data) else {
                return false;
            };
            // NB: A block-level box inside an inline box is laid out in the block container the inline box is in, after
            //     the content of the inline box before it.
            if data.kind.get() == NodeKind::InlineNode {
                if !self.is_inline_box_blocks_lay_out_through(current)
                    || style.position() != positioning::STATIC
                    || has_transform_or_sticky_position(style)
                {
                    return false;
                }
                current = data.parent.get();
                continue;
            }
            if node_facts::node_is_floating(data, Some(style))
                || has_transform_or_sticky_position(style)
                || style.position() == positioning::FIXED
            {
                return false;
            }
            let inset = &style.surround().inset;
            if style.is_absolutely_positioned() {
                // https://drafts.csswg.org/css2/#abs-non-replaced-width
                // With left, width and the margins not auto, and right auto, the box is placed by left; likewise top.
                let margin = &style.surround().margin;
                if !is_fixed_length(&inset.left)
                    || !is_fixed_length(&inset.top)
                    || !inset.right.is_auto()
                    || !inset.bottom.is_auto()
                    || margin.left.is_auto()
                    || margin.top.is_auto()
                {
                    return false;
                }
                current = self.containing_block_by_walking_ancestors(current);
                if current.is_invalid()
                    || !matches!(
                        self.data(current).kind.get(),
                        NodeKind::Viewport | NodeKind::BlockContainer | NodeKind::Box | NodeKind::ListItemBox
                    )
                {
                    return false;
                }
                continue;
            }
            if !style.display().is_block_outside() {
                return false;
            }
            if style.position() == positioning::RELATIVE
                && ![&inset.top, &inset.right, &inset.bottom, &inset.left]
                    .into_iter()
                    .all(|inset| inset.is_auto() || is_fixed_length(inset))
            {
                return false;
            }
            let mut parent = data.parent.get();
            let parent_box = loop {
                if parent.is_invalid() {
                    return false;
                }
                if !self.is_inline_box_blocks_lay_out_through(parent) {
                    break parent;
                }
                parent = self.data(parent).parent.get();
            };
            let parent_data = self.data(parent_box);
            match parent_data.kind.get() {
                NodeKind::Viewport => {}
                NodeKind::BlockContainer | NodeKind::ListItemBox => {
                    if node_facts::has_flag(parent_data, NodeFlag::Anonymous) {
                        return false;
                    }
                    let Some(parent_style) = node_facts::node_style_view(parent_data) else {
                        return false;
                    };
                    let parent_display = parent_style.display();
                    if !(parent_display.is_flow_inside() || parent_display.is_flow_root_inside())
                        || parent_style.align_content() != align_content::NORMAL
                    {
                        return false;
                    }
                }
                _ => return false,
            }
            current = data.parent.get();
        }
    }

    /// The layout work pending for the committed layout, as the boxes it changes or changes the content of. `None` where
    /// it cannot tell, or a change moves what comes after it in ways only a full build finds.
    fn pending_changes(
        &self,
        engine: &RetainedState,
        pending_marks: &[PendingLayoutTreeUpdateMark],
    ) -> Option<Vec<PendingChange>> {
        let marked_rows = self.rows_marked_for_layout_ahead_of_layout.as_ref()?;
        if marked_rows.len() + pending_marks.len() > MOST_PENDING_CHANGES {
            return None;
        }
        let mut changes = Vec::with_capacity(marked_rows.len() + pending_marks.len());
        for &row in marked_rows {
            if !self.slot_is_live(row) {
                return None;
            }
            changes.push(PendingChange::Box(row));
        }
        let content_rows = self.rows_with_content_marked_for_layout_ahead_of_layout.as_ref()?;
        for &row in content_rows {
            if !self.slot_is_live(row) {
                return None;
            }
            changes.push(PendingChange::ContentOf(row));
        }
        for mark in pending_marks {
            if mark.moves_generated_content_after || Some(mark.node) == self.document_style_node() {
                return None;
            }
            let row = self.bound_row(mark.node);
            if !row.is_invalid() {
                // NB: An insertion and a removal mark the node that enters the list and the parent whose list it is,
                //     and a pseudo-element change the element whose box holds it.
                let only_content_changes =
                    mark.reuse_reasons != 0 && mark.reuse_reasons & layout_tree_update_reuse_reason::RESTYLE == 0;
                changes.push(match only_content_changes {
                    true => PendingChange::ContentOf(row),
                    false => PendingChange::Box(row),
                });
                continue;
            }
            // NB: What a node without a box comes to render goes into the box of its nearest flat-tree ancestor that
            //     has one, through the elements that do not have one yet or display their contents only.
            let mut current = mark.node;
            loop {
                if current.element_index().is_some() {
                    if engine.element_adjustment_facts(current) & element_adjustment_fact::RENDERED_IN_TOP_LAYER != 0 {
                        return None;
                    }
                    if engine
                        .element_published_box_facts(current)
                        .is_some_and(|facts| facts.display.is_none())
                    {
                        break;
                    }
                }
                if current != mark.node {
                    let row = self.bound_row(current);
                    if !row.is_invalid() {
                        changes.push(PendingChange::ContentOf(row));
                        break;
                    }
                }
                let next = engine
                    .assigned_slot_of(current)
                    .or_else(|| match current.text_index() {
                        Some(_) => engine.text_parent(current),
                        None => engine.parent_element_or_host(current),
                    })
                    .or_else(|| engine.host_of(current));
                let Some(next) = next else {
                    // NB: A node in no tree of the document renders nothing. The document element is the document's.
                    if engine.dom_parent(current).is_some() {
                        return None;
                    }
                    break;
                };
                current = next;
            }
        }
        Some(changes)
    }

    /// Whether the box `node` is absolutely positioned in the style it was laid out with, and its element in the style it
    /// has now, or displays nothing now.
    fn box_stays_out_of_flow(&self, engine: &RetainedState, node: NodeSlotId) -> bool {
        let data = self.data(node);
        if data.generated_for.get() != 0
            || !node_facts::node_style_view(data).is_some_and(|style| style.is_absolutely_positioned())
        {
            return false;
        }
        let Some(element) = self.node_style_node(node) else {
            return false;
        };
        engine
            .published_style_view(element, None)
            .is_some_and(|style| style.is_absolutely_positioned() || style.display().is_none())
    }

    /// Whether the box `node` keeps its margin box, collapses no margin through its top and lets no float out, whatever
    /// changes inside it: such a box shuts the changes in from the boxes after it. `outermost` is the ancestor-or-self of
    /// the box that the boxes up to are checked to keep their inline sizes, and `box_is_changed` tells the boxes that
    /// a pending change reaches themselves.
    fn box_isolates_changes_inside(
        &self,
        engine: &RetainedState,
        node: NodeSlotId,
        outermost: NodeSlotId,
        box_is_changed: &impl Fn(NodeSlotId) -> bool,
        in_quirks_mode: bool,
    ) -> bool {
        let data = self.data(node);
        if box_is_changed(node)
            || node_facts::has_flag(data, NodeFlag::Anonymous)
            || !node_facts::kind_is_box(data.kind.get())
        {
            return false;
        }
        let Some(style) = node_facts::node_style_view(data) else {
            return false;
        };
        // NB: An absolutely positioned box moves no box in flow, whatever it holds.
        if style.is_absolutely_positioned() {
            return true;
        }
        if node_facts::node_is_floating(data, Some(style))
            || !self.block_size_is_independent_of_content(node, in_quirks_mode)
        {
            return false;
        }
        let mut ancestor = node;
        loop {
            if box_is_changed(ancestor) || !self.inline_size_is_independent_of_content(ancestor) {
                return false;
            }
            if ancestor == outermost {
                break;
            }
            ancestor = self.data(ancestor).parent.get();
        }
        // https://drafts.csswg.org/css2/#collapsing-margins
        // The top margin of a box collapses with the top margin of its first in-flow child, unless the box has top
        // border or top padding, or establishes a new block formatting context. Its bottom margin collapses with that
        // of its last in-flow child only where its height is auto, which a box that keeps its size does not have.
        let establishes_formatting_context = style.own_style_establishes_block_formatting_context()
            || style.display().is_flex_inside()
            || style.display().is_grid_inside();
        if establishes_formatting_context {
            return true;
        }
        let border_top = &style.border().border_top;
        let top_is_sealed = (border_top.width > Default::default()
            && !matches!(
                border_top.line_style,
                crate::css::css_enums::line_style::NONE | crate::css::css_enums::line_style::HIDDEN
            ))
            || (is_fixed_length(&style.surround().padding.top) && !is_zero_length(&style.surround().padding.top));
        let reach: &[ContentReach] = match top_is_sealed {
            true => &[ContentReach::Floats],
            false => &[ContentReach::Floats, ContentReach::Margins],
        };
        self.content_cannot_move_box(engine, node, reach)
    }

    /// Whether nothing the box `node` holds, as the committed layout holds it and as the published styles of the
    /// elements it now holds say, reaches out of it in the ways `reach` names.
    fn content_cannot_move_box(&self, engine: &RetainedState, node: NodeSlotId, reach: &[ContentReach]) -> bool {
        let data = self.data(node);
        if data.kind.get() == NodeKind::CanvasBox || data.kind.get() == NodeKind::ImageBox {
            return data.first_child.get().is_invalid();
        }
        if data.generated_for.get() != 0 {
            return false;
        }
        let Some(element) = self.node_style_node(node) else {
            return false;
        };
        self.committed_content_cannot_move_box(node, reach) && published_content_cannot_move_box(engine, element, reach)
    }

    /// Whether no box inside the box `node` in the committed layout reaches out of it in the ways `reach` names.
    fn committed_content_cannot_move_box(&self, node: NodeSlotId, reach: &[ContentReach]) -> bool {
        let mut walked = 0;
        let mut stack: smallvec::SmallVec<[NodeSlotId; 16]> = smallvec::SmallVec::new();
        let mut child = self.data(node).first_child.get();
        while !child.is_invalid() {
            stack.push(child);
            child = self.data(child).next_sibling.get();
        }
        while let Some(current) = stack.pop() {
            walked += 1;
            if walked > MOST_ELEMENTS_WALKED_INSIDE {
                return false;
            }
            let data = self.data(current);
            let kind = data.kind.get();
            if matches!(
                kind,
                NodeKind::TextNode | NodeKind::BreakNode | NodeKind::WordBreakOpportunityNode
            ) {
                continue;
            }
            let Some(style) = node_facts::node_style_view(data) else {
                return false;
            };
            let entry = ContentEntry {
                style,
                keeps_content_to_itself: !matches!(
                    kind,
                    NodeKind::BlockContainer | NodeKind::ListItemBox | NodeKind::InlineNode
                ),
            };
            // NB: An anonymous box takes its parent's style for its own, but has no margins of its own.
            if !node_facts::has_flag(data, NodeFlag::Anonymous) && entry.reaches_out(reach) {
                return false;
            }
            if node_facts::has_flag(data, NodeFlag::Anonymous) || entry.holds_content_laid_out_with_its_parent() {
                let mut child = data.first_child.get();
                while !child.is_invalid() {
                    stack.push(child);
                    child = self.data(child).next_sibling.get();
                }
            }
        }
        true
    }
}

/// Whether no element inside the element `element`, nor a `::before` or `::after` pseudo-element of one, reaches out of
/// its box in the ways `reach` names, as their published styles say. An element that holds a shadow tree or is a slot is
/// not looked into.
fn published_content_cannot_move_box(engine: &RetainedState, element: StyleNodeID, reach: &[ContentReach]) -> bool {
    let mut walked = 0;
    let mut stack: smallvec::SmallVec<[StyleNodeID; 16]> = smallvec::SmallVec::new();
    let pseudo_elements_reach_out = |element: StyleNodeID| {
        [GENERATED_FOR_BEFORE, GENERATED_FOR_AFTER]
            .into_iter()
            .any(|generated_for| {
                engine
                    .published_style_view(element, Some(pseudo_kind_of(generated_for)))
                    .is_some_and(|style| {
                        !style.content_is_keyword()
                            && ContentEntry {
                                style,
                                keeps_content_to_itself: false,
                            }
                            .reaches_out(reach)
                    })
            })
    };
    if engine.shadow_root_of(element).is_some() || pseudo_elements_reach_out(element) {
        return false;
    }
    let mut child = engine.first_element_child(element);
    while let Some(current) = child {
        stack.push(current);
        child = engine.next_element_sibling(current);
    }
    while let Some(current) = stack.pop() {
        walked += 1;
        if walked > MOST_ELEMENTS_WALKED_INSIDE || engine.element_is_slot(current) {
            return false;
        }
        let Some(style) = engine.published_style_view(current, None) else {
            return false;
        };
        let entry = ContentEntry {
            style,
            keeps_content_to_itself: false,
        };
        if entry.reaches_out(reach) {
            return false;
        }
        if !entry.holds_content_laid_out_with_its_parent() {
            continue;
        }
        if engine.shadow_root_of(current).is_some() || pseudo_elements_reach_out(current) {
            return false;
        }
        let mut child = engine.first_element_child(current);
        while let Some(grandchild) = child {
            stack.push(grandchild);
            child = engine.next_element_sibling(grandchild);
        }
    }
    true
}
