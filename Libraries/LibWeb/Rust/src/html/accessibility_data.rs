/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the accessibility tree says of a node, see accessibility_tree.rs, and how it goes to the platform accessibility
//! bridges, which take it as a WebView::AccessibilityNodeData.

use std::rc::Rc;

use ak::{Utf16FlyString, Utf16String, Utf16View};
use libipc_rust::wire::{Encode, EncodeError, Encoder, Utf8String};

use crate::html::document_accessibility::AccessibleText;

/// An integer rect, as Gfx::IntRect has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccessibilityRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub(crate) const CHECKED_STATE_NOT_APPLICABLE: u8 = 0;
pub(crate) const CHECKED_STATE_UNCHECKED: u8 = 1;
pub(crate) const CHECKED_STATE_CHECKED: u8 = 2;
pub(crate) const CHECKED_STATE_MIXED: u8 = 3;

pub(crate) const EXPANDED_STATE_NOT_APPLICABLE: u8 = 0;
pub(crate) const EXPANDED_STATE_COLLAPSED: u8 = 1;
pub(crate) const EXPANDED_STATE_EXPANDED: u8 = 2;

pub(crate) const PRESSED_STATE_NOT_APPLICABLE: u8 = 0;
pub(crate) const PRESSED_STATE_NOT_PRESSED: u8 = 1;
pub(crate) const PRESSED_STATE_PRESSED: u8 = 2;
pub(crate) const PRESSED_STATE_MIXED: u8 = 3;

/// What some elements' nodes hold beyond the fields every node has, see WebView::AccessibilityNodeDetails.
#[derive(Clone, PartialEq)]
pub(crate) struct NodeDetails {
    pub(crate) description: Utf16String,
    pub(crate) value: Utf16String,
    pub(crate) url: Utf16String,
    pub(crate) language: Utf16String,
    pub(crate) live: Option<&'static str>,
    pub(crate) keybinding: Utf16String,
    pub(crate) table_summary: Utf16String,
    pub(crate) column_span: i32,
    pub(crate) row_span: i32,
    pub(crate) cell_column_index: i32,
    pub(crate) table_row_index: i32,
    pub(crate) table_row_count: i32,
    pub(crate) table_column_count: i32,
    pub(crate) table_caption_id: i64,
    pub(crate) column_header_ids: Vec<i64>,
    pub(crate) row_header_ids: Vec<i64>,
    pub(crate) value_numeric: Option<f64>,
    pub(crate) value_minimum: Option<f64>,
    pub(crate) value_maximum: Option<f64>,
    pub(crate) value_step: Option<f64>,
}

impl Default for NodeDetails {
    fn default() -> Self {
        Self {
            description: Utf16String::default(),
            value: Utf16String::default(),
            url: Utf16String::default(),
            language: Utf16String::default(),
            live: None,
            keybinding: Utf16String::default(),
            table_summary: Utf16String::default(),
            column_span: 1,
            row_span: 1,
            cell_column_index: -1,
            table_row_index: -1,
            table_row_count: -1,
            table_column_count: -1,
            table_caption_id: -1,
            column_header_ids: Vec::new(),
            row_header_ids: Vec::new(),
            value_numeric: None,
            value_minimum: None,
            value_maximum: None,
            value_step: None,
        }
    }
}

/// The text formatting of a text leaf, see WebView::AccessibilityTextStyle. Many text leaves have the same, so they
/// share one.
#[derive(PartialEq, Eq, Hash)]
pub(crate) struct TextStyle {
    pub(crate) font_family: Utf16String,
    pub(crate) font_size: Utf16String,
    pub(crate) font_weight: Utf16String,
    pub(crate) font_style: &'static str,
    pub(crate) color: Utf16String,
    pub(crate) background_color: Utf16String,
    pub(crate) text_decoration: Utf16String,
}

const TEXT_GEOMETRY_HEADER_SIZE: usize = 2;

/// Where each character of a text leaf or control renders, see WebView::AccessibilityTextGeometry.
#[derive(PartialEq)]
pub(crate) struct PackedTextGeometry {
    /// OPTIMIZATION: Most text leaves are a few words on one line, so all of it is in one allocation: the line count,
    ///               whether every character's y follows (1) or each character's y is the top of its line (0), then
    ///               each line's start, top and height, then each character's x, then, when they follow, each
    ///               character's y.
    data: Box<[i32]>,
    line_end_x: Box<[i32]>,
}

/// The geometry of the characters and lines of a text leaf or control. `character_offsets` holds the x and the y of
/// each character, from the top left of the node's bounds.
#[derive(Default)]
pub(crate) struct TextGeometry {
    pub(crate) character_offsets: Vec<(i32, i32)>,
    pub(crate) line_break_character_offsets: Vec<i32>,
    pub(crate) line_tops: Vec<i32>,
    pub(crate) line_heights: Vec<i32>,
    pub(crate) line_end_x: Vec<i32>,
}

/// The line that the character at `index` is on: the last one that starts at or before it.
fn line_of(line_starts: &[i32], index: usize) -> usize {
    line_starts
        .partition_point(|&start| i64::from(start) <= index as i64)
        .saturating_sub(1)
}

impl TextGeometry {
    pub(crate) fn pack(self) -> PackedTextGeometry {
        let line_starts = &self.line_break_character_offsets;
        assert!(self.line_tops.len() == line_starts.len() && self.line_heights.len() == line_starts.len());
        let has_character_y = self
            .character_offsets
            .iter()
            .enumerate()
            .any(|(index, &(_, y))| self.line_tops.get(line_of(line_starts, index)) != Some(&y));
        let coordinates = if has_character_y { 2 } else { 1 };
        let mut data = Vec::with_capacity(
            TEXT_GEOMETRY_HEADER_SIZE + 3 * line_starts.len() + coordinates * self.character_offsets.len(),
        );
        data.extend([line_starts.len() as i32, i32::from(has_character_y)]);
        data.extend_from_slice(line_starts);
        data.extend_from_slice(&self.line_tops);
        data.extend_from_slice(&self.line_heights);
        data.extend(self.character_offsets.iter().map(|&(x, _)| x));
        if has_character_y {
            data.extend(self.character_offsets.iter().map(|&(_, y)| y));
        }
        PackedTextGeometry {
            data: data.into(),
            line_end_x: self.line_end_x.into(),
        }
    }
}

impl PackedTextGeometry {
    fn lines(&self, section: usize) -> &[i32] {
        let line_count = self.data[0] as usize;
        &self.data[TEXT_GEOMETRY_HEADER_SIZE + section * line_count..][..line_count]
    }

    pub(crate) fn line_break_character_offsets(&self) -> &[i32] {
        self.lines(0)
    }

    pub(crate) fn line_heights(&self) -> &[i32] {
        self.lines(2)
    }

    /// The position where each character starts.
    pub(crate) fn character_offsets(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        let line_count = self.data[0] as usize;
        let characters = &self.data[TEXT_GEOMETRY_HEADER_SIZE + 3 * line_count..];
        let (x, y) = if self.data[1] == 0 {
            (characters, None)
        } else {
            let (x, y) = characters.split_at(characters.len() / 2);
            (x, Some(y))
        };
        x.iter().enumerate().map(move |(index, &x)| match y {
            Some(y) => (x, y[index]),
            None => {
                let line = line_of(self.line_break_character_offsets(), index);
                (x, self.lines(1).get(line).copied().unwrap_or(0))
            }
        })
    }
}

/// The fields of a node's data that stay the same from one build to the next until a change to the node or its style
/// could alter them, which its document keeps as its record, see document_accessibility.rs.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct KeptNodeData {
    pub(crate) role: Option<&'static str>,
    pub(crate) name: Utf16String,
    /// An element's computed display, as getComputedStyle() serializes it. Empty for a text leaf.
    pub(crate) display: Utf16FlyString,
    pub(crate) details: Option<Rc<NodeDetails>>,
    /// The formatting of a text leaf.
    pub(crate) text_style: Option<Rc<TextStyle>>,
    pub(crate) heading_level: i32,
    /// aria-level on a treeitem, row or listitem: its depth.
    pub(crate) hierarchical_level: i32,
    pub(crate) checked_state: u8,
    pub(crate) expanded_state: u8,
    pub(crate) pressed_state: u8,
    pub(crate) is_disabled: bool,
    pub(crate) has_click_listener: bool,
    pub(crate) is_selected: bool,
    pub(crate) is_editable: bool,
    pub(crate) is_multi_line: bool,
    pub(crate) is_password: bool,
    pub(crate) is_read_only: bool,
    pub(crate) is_required: bool,
    pub(crate) is_invalid: bool,
    pub(crate) is_multi_selectable: bool,
}

// OPTIMIZATION: A document keeps one of these for every node of the tree.
const _: () = assert!(size_of::<KeptNodeData>() <= 72);

impl KeptNodeData {
    pub(crate) fn details(&mut self) -> &mut NodeDetails {
        Rc::make_mut(self.details.get_or_insert_with(Rc::default))
    }

    pub(crate) fn set_name_and_description(&mut self, text: AccessibleText) {
        self.name = text.name;
        if !text.description.is_empty() {
            self.details().description = text.description;
        }
    }
}

/// The selection of a text control, as offsets in UTF-16 code units, and where its first caret is, from the top left of
/// the control's bounds.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct TextControlSelection {
    pub(crate) start_utf16: u32,
    pub(crate) end_utf16: u32,
    pub(crate) origin: (i32, i32),
}

/// What the accessibility tree says of a node.
#[derive(Clone, PartialEq)]
pub(crate) struct NodeData {
    pub(crate) id: i64,
    pub(crate) parent_id: i64,
    pub(crate) child_ids: Vec<i64>,
    pub(crate) kept: KeptNodeData,
    /// The node's box, relative to the nearest ancestor that has bounds, see WebView::AccessibilityNodeData.
    pub(crate) bounds: AccessibilityRect,
    pub(crate) is_focused: bool,
    pub(crate) caret_offset: i32,
    pub(crate) selection_start: i32,
    pub(crate) selection_end: i32,
    pub(crate) text_control_selection: Option<TextControlSelection>,
    pub(crate) text_geometry: Option<Rc<PackedTextGeometry>>,
}

impl NodeData {
    pub(crate) fn new(id: i64) -> Self {
        Self {
            id,
            parent_id: -1,
            child_ids: Vec::new(),
            kept: KeptNodeData::default(),
            bounds: AccessibilityRect::default(),
            is_focused: false,
            caret_offset: -1,
            selection_start: -1,
            selection_end: -1,
            text_control_selection: None,
            text_geometry: None,
        }
    }
}

fn utf8(string: &Utf16String) -> Utf8String {
    string.into()
}

// NB: These lay a node out as AccessibilityNodeData.cpp and AccessibilityNodeData.ipc of LibWebCommon have it decoded.

fn encode_details(
    details: &NodeDetails,
    selection: Option<TextControlSelection>,
    encoder: &mut Encoder,
) -> Result<(), EncodeError> {
    encoder.encode(&utf8(&details.description))?;
    encoder.encode(&utf8(&details.value))?;
    encoder.encode(&selection.is_some())?;
    if let Some(selection) = selection {
        encoder.encode(&selection.start_utf16)?;
        encoder.encode(&selection.end_utf16)?;
    }
    let origin = selection.map_or((0, 0), |selection| selection.origin);
    encoder.encode(&origin.0)?;
    encoder.encode(&origin.1)?;
    encoder.encode(&utf8(&details.url))?;
    encoder.encode(&utf8(&details.language))?;
    encoder.encode(details.live.unwrap_or_default())?;
    encoder.encode(&utf8(&details.keybinding))?;
    encoder.encode(&details.column_span)?;
    encoder.encode(&details.row_span)?;
    encoder.encode(&details.cell_column_index)?;
    encoder.encode(&details.table_row_index)?;
    encoder.encode(&details.table_row_count)?;
    encoder.encode(&details.table_column_count)?;
    encoder.encode(&details.table_caption_id)?;
    encoder.encode(&utf8(&details.table_summary))?;
    encoder.encode(&details.column_header_ids)?;
    encoder.encode(&details.row_header_ids)?;
    encoder.encode(&details.value_numeric)?;
    encoder.encode(&details.value_minimum)?;
    encoder.encode(&details.value_maximum)?;
    encoder.encode(&details.value_step)
}

impl Encode for TextStyle {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&utf8(&self.font_family))?;
        encoder.encode(&utf8(&self.font_size))?;
        encoder.encode(&utf8(&self.font_weight))?;
        encoder.encode(self.font_style)?;
        encoder.encode(&utf8(&self.color))?;
        encoder.encode(&utf8(&self.background_color))?;
        encoder.encode(&utf8(&self.text_decoration))
    }
}

impl Encode for NodeData {
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        let kept = &self.kept;
        encoder.encode(&self.id)?;
        encoder.encode(&self.parent_id)?;
        encoder.encode(&self.child_ids)?;
        encoder.encode(&Utf16View::Latin1(kept.role.unwrap_or_default().as_bytes()))?;
        encoder.encode(&utf8(&kept.name))?;
        encoder.encode(&Utf16View::from(kept.display.as_units()))?;
        let bounds = self.bounds;
        encoder.encode(&bounds.x)?;
        encoder.encode(&bounds.y)?;
        encoder.encode(&bounds.width)?;
        encoder.encode(&bounds.height)?;
        encoder.encode(&self.is_focused)?;
        encoder.encode(&kept.is_disabled)?;
        encoder.encode(&kept.has_click_listener)?;
        encoder.encode(&kept.heading_level)?;
        encoder.encode(&kept.hierarchical_level)?;
        encoder.encode(&kept.is_selected)?;
        encoder.encode(&kept.checked_state)?;
        encoder.encode(&kept.expanded_state)?;
        encoder.encode(&kept.is_editable)?;
        encoder.encode(&kept.is_multi_line)?;
        encoder.encode(&kept.is_password)?;
        encoder.encode(&kept.is_read_only)?;
        encoder.encode(&kept.is_required)?;
        encoder.encode(&kept.is_invalid)?;
        encoder.encode(&kept.is_multi_selectable)?;
        encoder.encode(&kept.pressed_state)?;
        encoder.encode(&self.caret_offset)?;
        encoder.encode(&self.selection_start)?;
        encoder.encode(&self.selection_end)?;

        let selection = self.text_control_selection;
        let has_details = kept.details.is_some() || selection.is_some();
        encoder.encode(&has_details)?;
        if has_details {
            encode_details(
                kept.details.as_deref().unwrap_or(&NodeDetails::default()),
                selection,
                encoder,
            )?;
        }
        encoder.encode(&kept.text_style.is_some())?;
        if let Some(style) = &kept.text_style {
            encoder.encode(&**style)?;
        }
        encoder.encode(&self.text_geometry.is_some())?;
        if let Some(geometry) = &self.text_geometry {
            encoder.encode(&geometry.data)?;
            encoder.encode(&geometry.line_end_x)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(character_offsets: Vec<(i32, i32)>, line_starts: Vec<i32>, line_tops: Vec<i32>) -> TextGeometry {
        TextGeometry {
            line_heights: vec![10; line_starts.len()],
            character_offsets,
            line_break_character_offsets: line_starts,
            line_tops,
            line_end_x: Vec::new(),
        }
    }

    #[test]
    fn characters_at_the_tops_of_their_lines_keep_no_y() {
        let offsets = vec![(0, 0), (5, 0), (0, 12), (7, 12)];
        let packed = geometry(offsets.clone(), vec![0, 2], vec![0, 12]).pack();
        assert_eq!(packed.data.len(), TEXT_GEOMETRY_HEADER_SIZE + 6 + 4);
        assert_eq!(packed.line_break_character_offsets(), [0, 2]);
        assert_eq!(packed.line_heights(), [10, 10]);
        assert!(packed.character_offsets().eq(offsets));
    }

    #[test]
    fn a_character_off_the_top_of_its_line_keeps_every_y() {
        let offsets = vec![(0, 3), (5, 0), (0, 12)];
        let packed = geometry(offsets.clone(), vec![0, 2], vec![0, 12]).pack();
        assert_eq!(packed.data.len(), TEXT_GEOMETRY_HEADER_SIZE + 6 + 6);
        assert!(packed.character_offsets().eq(offsets));
    }

    #[test]
    fn geometry_without_lines_or_characters() {
        let packed = TextGeometry::default().pack();
        assert!(packed.line_break_character_offsets().is_empty());
        assert_eq!(packed.character_offsets().count(), 0);
        let offsets = vec![(1, 2)];
        let packed = geometry(offsets.clone(), Vec::new(), Vec::new()).pack();
        assert!(packed.character_offsets().eq(offsets));
    }
}
