/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether the committed size of a box holds while layout work is pending elsewhere: a geometry read of such a box can
//! answer from the committed layout and leave the pending work to the next rendering update.
//!
//! A box qualifies when it and each of its ancestors take their sizes from their own styles, the viewport, and the sizes
//! of their ancestors alone, and none of them was marked to be laid out since the last complete layout. Then nothing an
//! insertion, a removal, a text change or a style change elsewhere in the tree lays out again can move the box's size:
//! the only boxes whose sizes depend on their content or their siblings are the ones the walk refuses, such as
//! shrink-to-fit boxes, boxes beside floats, flex and grid items, table parts, and boxes with an automatic block size.

use crate::css::computed_value_types::ComputedSize;
use crate::css::computed_value_views::ComputedValuesView;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::{AncestorFact, NodeFlag, NodeKind, NodeSlotId};
use crate::layout::node_facts;

/// The flags of a box whose size an internal layout of its own may decide, or that something other than its block
/// formatting context sizes.
const FLAGS_OF_BOXES_SIZED_BY_THEIR_CONTENT_OR_PARENT: [NodeFlag; 7] = [
    NodeFlag::Anonymous,
    NodeFlag::IsReplacedElement,
    NodeFlag::UsesButtonLayout,
    NodeFlag::IsHtmlInputElement,
    NodeFlag::IsInUserAgentShadowTree,
    NodeFlag::IsFlexItem,
    NodeFlag::IsGridItem,
];

/// Whether `size` is a length, a percentage, or a calculation of them, which resolve against the containing block
/// alone. `auto` and `none` are taken where the caller allows them.
fn size_is_extrinsic(size: &ComputedSize, allows_auto: bool, allows_none: bool) -> bool {
    if size.is_auto() {
        return allows_auto;
    }
    if size.is_none() {
        return allows_none;
    }
    size.is_length_percentage() && !size.contains_anchor_function() && size.calc_size().is_none()
}

/// Whether a box laid out with the style `old` takes the same inputs to its size from the style `new`, as far as this
/// module reads them, and stays in flow: a restyle from one to the other moves no committed size it answers for.
/// NB: Keep in step with `style_of_box_sized_by_its_style`, `inline_size_is_independent_of_content` and
///     `block_size_is_independent_of_content`.
pub(crate) fn style_change_keeps_size_inputs(old: ComputedValuesView<'_>, new: ComputedValuesView<'_>) -> bool {
    use crate::css::css_enums::positioning;
    let in_flow =
        |style: ComputedValuesView<'_>| matches!(style.position(), positioning::STATIC | positioning::RELATIVE);
    let borders_match = {
        let (old_border, new_border) = (old.border(), new.border());
        [
            (&old_border.border_left, &new_border.border_left),
            (&old_border.border_top, &new_border.border_top),
            (&old_border.border_right, &new_border.border_right),
            (&old_border.border_bottom, &new_border.border_bottom),
        ]
        .into_iter()
        .all(|(old_side, new_side)| old_side.width == new_side.width && old_side.line_style == new_side.line_style)
    };
    in_flow(old)
        && in_flow(new)
        && old.box_values() == new.box_values()
        && old.sizing() == new.sizing()
        && old.surround().margin == new.surround().margin
        && old.surround().padding == new.surround().padding
        && borders_match
        && old.anchor() == new.anchor()
        && old.float_() == new.float_()
        && old.clear() == new.clear()
        && old.box_sizing() == new.box_sizing()
        && old.overflow_x() == new.overflow_x()
        && old.overflow_y() == new.overflow_y()
        && old.writing_mode() == new.writing_mode()
        && old.direction() == new.direction()
        && old.effective_zoom() == new.effective_zoom()
        && old.content_visibility() == new.content_visibility()
        && old.own_style_establishes_block_formatting_context() == new.own_style_establishes_block_formatting_context()
}

/// Whether `size` resolves to a length without a containing block.
pub(super) fn size_is_fixed(size: &ComputedSize) -> bool {
    size_is_extrinsic(size, false, false) && !size.contains_percentage()
}

impl LayoutNodeArena {
    /// Notes that the box `row` was marked to be laid out, or built again, ahead of the next layout round.
    pub(crate) fn note_row_marked_for_layout_ahead_of_layout(&mut self, row: NodeSlotId) {
        // NB: Past this many, a read takes the full layout update rather than a long search.
        const MOST_ROWS_KEPT: usize = 256;
        let Some(rows) = &mut self.rows_marked_for_layout_ahead_of_layout else {
            return;
        };
        if rows.len() >= MOST_ROWS_KEPT {
            self.rows_marked_for_layout_ahead_of_layout = None;
            return;
        }
        rows.push(row);
    }

    /// Notes that the box `row` was marked to be laid out ahead of the next layout round for a change of its content
    /// alone, while it keeps its style.
    pub(crate) fn note_row_with_content_marked_for_layout_ahead_of_layout(&mut self, row: NodeSlotId) {
        // NB: Past this many, a read takes the full layout update rather than a long search.
        const MOST_ROWS_KEPT: usize = 256;
        let Some(rows) = &mut self.rows_with_content_marked_for_layout_ahead_of_layout else {
            return;
        };
        if rows.len() >= MOST_ROWS_KEPT {
            self.rows_with_content_marked_for_layout_ahead_of_layout = None;
            return;
        }
        rows.push(row);
    }

    /// Whether the committed size of the box `node` still holds while layout work is pending for boxes other than it and
    /// the boxes it is laid out in, for a read of its inline size and, where `reads_block_size`, its block size. `chain` names the elements whose boxes the box is laid out in now, from its own element up, and
    /// the box and its ancestors in the committed layout have to be theirs. The viewport the document is shown in has
    /// to be the one its last complete layout laid it out in.
    pub(crate) fn committed_box_size_is_independent_of_content(
        &self,
        node: NodeSlotId,
        chain: &[u32],
        viewport_size: (i32, i32),
        reads_block_size: bool,
        in_quirks_mode: bool,
    ) -> bool {
        let Some(marked_rows) = &self.rows_marked_for_layout_ahead_of_layout else {
            return false;
        };
        if self.needs_full_layout_tree_update() || self.settled_viewport_size != Some(viewport_size) {
            return false;
        }
        if node.is_invalid() || !self.slot_is_live(node) {
            return false;
        }
        if reads_block_size && !self.block_size_is_independent_of_content(node, in_quirks_mode) {
            return false;
        }
        // NB: A percentage or an automatic inline size reaches up the whole chain, so every ancestor is checked.
        let mut current = node;
        let mut chain = chain.iter();
        loop {
            let data = self.data(current);
            if data.kind.get() == NodeKind::Viewport {
                return chain.next().is_none();
            }
            let Some(style_node) = self.node_style_node(current) else {
                return false;
            };
            if chain.next() != Some(&style_node.raw())
                || marked_rows.contains(&current)
                || !(self.is_inline_box_blocks_lay_out_through(current)
                    || self.inline_size_is_independent_of_content(current))
            {
                return false;
            }
            current = data.parent.get();
            if current.is_invalid() {
                return false;
            }
        }
    }

    /// The style of `node` where the box is one whose sizes this module reasons about: a block-level box laid out by a
    /// block, flex or grid formatting context of its own, in a horizontal writing mode, outside any multi-column
    /// container, with no preferred aspect ratio, no anchor positioning, and its contents rendered.
    fn style_of_box_sized_by_its_style(&self, node: NodeSlotId) -> Option<ComputedValuesView<'_>> {
        let data = self.data(node);
        if !matches!(
            data.kind.get(),
            NodeKind::BlockContainer | NodeKind::Box | NodeKind::ListItemBox
        ) {
            return None;
        }
        if FLAGS_OF_BOXES_SIZED_BY_THEIR_CONTENT_OR_PARENT
            .iter()
            .any(|&flag| node_facts::has_flag(data, flag))
            || node_facts::has_ancestor_fact(data, AncestorFact::ParentLaysOutInColumns)
            || node_facts::has_ancestor_fact(data, AncestorFact::ParentUsesMathLayout)
            || node_facts::node_uses_anchor_positioning(data)
        {
            return None;
        }
        let style = node_facts::node_style_view(data)?;
        let display = style.display();
        if !display.is_block_outside()
            || !(display.is_flow_inside()
                || display.is_flow_root_inside()
                || display.is_flex_inside()
                || display.is_grid_inside())
            || style.writing_mode() != crate::css::css_enums::writing_mode::HORIZONTAL_TB
            || style.establishes_multi_column_container()
            || style.content_visibility() != crate::css::css_enums::content_visibility::VISIBLE
            || style.box_values().aspect_ratio.has_preferred_ratio
            || style.anchor().position_try_fallbacks.length != 0
            || !size_is_extrinsic(style.min_width(), true, false)
            || !size_is_extrinsic(style.max_width(), false, true)
        {
            return None;
        }
        Some(style)
    }

    /// Whether `node` is the box of an inline element, which a block-level box inside it interrupts: such a box is laid
    /// out in the block container the inline box is in, and takes nothing of its size from the inline box.
    pub(super) fn is_inline_box_blocks_lay_out_through(&self, node: NodeSlotId) -> bool {
        let data = self.data(node);
        if data.kind.get() != NodeKind::InlineNode
            || node_facts::has_flag(data, NodeFlag::Anonymous)
            || node_facts::has_flag(data, NodeFlag::IsInUserAgentShadowTree)
            || node_facts::has_ancestor_fact(data, AncestorFact::ParentUsesMathLayout)
        {
            return false;
        }
        let Some(style) = node_facts::node_style_view(data) else {
            return false;
        };
        let display = style.display();
        display.is_inline_outside() && display.is_flow_inside()
    }

    /// Whether the inline size of the box `node` follows from its style and the inline size of its containing block.
    pub(super) fn inline_size_is_independent_of_content(&self, node: NodeSlotId) -> bool {
        let Some(style) = self.style_of_box_sized_by_its_style(node) else {
            return false;
        };
        let data = self.data(node);
        let width = style.width();
        // https://drafts.csswg.org/css2/#abs-non-replaced-width
        // https://drafts.csswg.org/css2/#float-width
        // An absolutely positioned or floating box with an automatic width shrinks to fit its contents.
        if style.is_absolutely_positioned() || node_facts::node_is_floating(data, Some(style)) {
            return size_is_extrinsic(width, false, false);
        }

        // An in-flow box takes the inline size of the block container it is laid out in, through the inline boxes it
        // interrupts.
        let mut parent = data.parent.get();
        while !parent.is_invalid() && self.is_inline_box_blocks_lay_out_through(parent) {
            parent = self.data(parent).parent.get();
        }
        if parent.is_invalid() {
            return false;
        }
        let parent_data = self.data(parent);
        if node_facts::has_flag(parent_data, NodeFlag::Anonymous) {
            return false;
        }
        match parent_data.kind.get() {
            NodeKind::Viewport => {}
            NodeKind::BlockContainer | NodeKind::ListItemBox => {
                let Some(parent_style) = node_facts::node_style_view(parent_data) else {
                    return false;
                };
                let parent_display = parent_style.display();
                if !(parent_display.is_flow_inside() || parent_display.is_flow_root_inside()) {
                    return false;
                }
            }
            _ => return false,
        }

        // https://drafts.csswg.org/css2/#bfc-next-to-float
        // A box that establishes an independent formatting context may be made narrower to fit beside the floats of
        // the block formatting context it is in, which content elsewhere in that context brings, unless its width is
        // fixed. The root element has nothing to float beside it.
        let avoids_floats = style.own_style_establishes_block_formatting_context()
            || style.display().is_flex_inside()
            || style.display().is_grid_inside();
        if avoids_floats && !node_facts::has_flag(data, NodeFlag::IsHtmlHtmlElement) {
            return size_is_fixed(width);
        }
        size_is_extrinsic(width, true, false)
    }

    /// Whether the block size of the box `node` follows from its style and the sizes of its containing blocks: a fixed
    /// length, or a percentage of a containing block whose own block size does.
    pub(super) fn block_size_is_independent_of_content(&self, node: NodeSlotId, in_quirks_mode: bool) -> bool {
        let mut current = node;
        // NB: Each step goes to a containing block, which is an ancestor, so the walk ends at the viewport.
        loop {
            let data = self.data(current);
            if data.kind.get() == NodeKind::Viewport {
                return true;
            }
            let Some(style) = self.style_of_box_sized_by_its_style(current) else {
                return false;
            };
            if !(style.min_height().is_auto() || size_is_fixed(style.min_height()))
                || !(style.max_height().is_none() || size_is_fixed(style.max_height()))
            {
                return false;
            }
            let height = style.height();
            if size_is_fixed(height) {
                return true;
            }
            // https://drafts.csswg.org/css2/#the-height-property
            // A percentage is calculated with respect to the height of the generated box's containing block. If the
            // height of the containing block is not specified explicitly, the value computes to auto.
            // NB: The quirks mode percentage height calculation looks further up, so it is left alone.
            if in_quirks_mode || !size_is_extrinsic(height, false, false) {
                return false;
            }
            current = self.containing_block_by_walking_ancestors(current);
            if current.is_invalid() {
                return false;
            }
        }
    }
}
