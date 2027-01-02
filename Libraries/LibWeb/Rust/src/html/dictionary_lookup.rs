/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The text that the user looks up in the dictionary of the system, and how the page shows it.

use ak::Utf16String;
use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixelRect, CssPixelSize, CssPixels};

use super::content_viewport::map_rect_to_page;
use super::navigable_container::node_navigable;
use crate::dom::bindings::{OnMainThread, OnMainThreadByContract, may_run_script_and_node};
use crate::dom::cssom_view::{page_scales, range_bounding_client_rect};
use crate::dom::element::as_element;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::range::{RangeCell, range_boundary_points};
use crate::dom::visual_viewport::DocumentVisualViewport;
use crate::editing::clipboard::{selected_text, serialize_as_plain_text_for_clipboard};
use crate::html::focus::active_element;
use crate::selection::core::selection_range_of;
use crate::stage::MainThread;

/// A text to look up, and how the page shows it, for the browser to draw the same text over the page.
pub struct TextToLookUp {
    pub text: Utf16String,
    pub font: Option<ShownFont>,
    /// Where the baseline of the text starts on the page, if it shows in a box.
    pub baseline_origin: Option<CssPixelPoint>,
}

/// The font that a text shows in.
pub struct ShownFont {
    pub family: Utf16String,
    pub pixel_size: f32,
    ascent: f32,
    /// The value of the font's `opsz` axis, if it sets one.
    pub optical_size: Option<f32>,
    pub weight: u16,
    pub slope: u8,
}

/// The text of `range`, or what is selected in `document` where no range is given. None if there is no text. Updates the
/// layout.
pub fn text_to_look_up(cx: impl OnMainThread, document: &NodeCell, range: Option<&RangeCell>) -> Option<TextToLookUp> {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    let text = match range {
        Some(range) => {
            let ((start, start_offset), (end, end_offset)) = range_boundary_points(&main_thread, range);
            let (start, end) = ((NodeRef::from(start), start_offset), (NodeRef::from(end), end_offset));
            Utf16String::from_utf16(&serialize_as_plain_text_for_clipboard(&mut main_thread, start, end))
        }
        None => selected_text(&mut main_thread, document),
    };
    if text.is_empty() {
        return None;
    }

    // SAFETY: The selection keeps its range alive, and nothing below runs script.
    let range = range.or_else(|| selection_range_of(document).map(|range| unsafe { range.as_ref() }));
    // NB: Computing the range's rect can update the style that the font is read from below.
    let rect = range.map(|range| range_bounding_client_rect(&mut main_thread, range));
    let node = range.map_or_else(
        || active_element(document),
        |range| Some(range_boundary_points(&main_thread, range).0.0.into()),
    );
    let mut font = node.and_then(|node| shown_font(&main_thread, node));
    let baseline_origin = if let Some(font) = &font
        && let Some(rect) = rect
        && rect.width > 0.0
        && rect.height > 0.0
        && let Some(navigable) = node.and_then(|node| node_navigable(node.document()))
    {
        let baseline_origin = CssPixelPoint::new(
            CssPixels::nearest_value_for(rect.x),
            CssPixels::nearest_value_for(rect.y + f64::from(font.ascent)),
        );
        let baseline_origin = CssPixelRect::from_location_and_size(baseline_origin, CssPixelSize::default());
        Some(map_rect_to_page(&main_thread, navigable, baseline_origin).location())
    } else {
        None
    };
    if let Some(font) = &mut font {
        // The word is drawn over the page as the user sees it, which the local root's visual viewport may magnify.
        let root_document = node_navigable(document).and_then(|navigable| navigable.local_root().active_document());
        let magnification = root_document.map_or(1.0, |document| {
            DocumentVisualViewport::of(OnMainThreadByContract::of(&main_thread), document.cell()).scale()
        });
        font.pixel_size *= (page_scales(document).zoom_level * magnification) as f32;
    }
    Some(TextToLookUp {
        text,
        font,
        baseline_origin,
    })
}

/// The first available font, as the document sees the cascade now, of the closest element with a style from `node` up.
/// Loads no face.
/// https://drafts.csswg.org/css-fonts/#first-available-font
fn shown_font(main_thread: &MainThread<'_>, node: NodeRef) -> Option<ShownFont> {
    let style = core::iter::successors(Some(node), |node| node.parent_or_shadow_host())
        .filter(|node| node.is_element())
        .find_map(|element| as_element(main_thread, element).installed_style())?;
    let values = style.computed_values();
    let fonts = values.font().frozen_font_list.list();
    let font = fonts
        .expect("the style of a document has fonts")
        .live_first_available_font();
    let facts = font.facts();
    let axes = facts.request.variations.as_slice();
    Some(ShownFont {
        family: Utf16String::from(&font.typeface().facts().family),
        pixel_size: facts.pixel_size,
        ascent: facts.metrics.ascent,
        optical_size: axes.iter().find(|axis| axis.tag == *b"opsz").map(|axis| axis.value),
        weight: facts.style.weight,
        slope: facts.style.slope,
    })
}
