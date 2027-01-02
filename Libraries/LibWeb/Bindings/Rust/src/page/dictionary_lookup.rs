/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Browser looks up in the dictionary of the system.

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libgfx_rust::IntPoint;
use libjs_rust::api::Vm;
use libweb_rust::html::dictionary_lookup::{self, TextToLookUp};

use super::editing_commands::focused_document;
use super::pointers::key_input::dictionary_lookup_range_at;
use super::state::PageStateRef;
use crate::bindings::world::on_main_thread;
use crate::ipc_types::{
    WebView_DictionaryLookup as DictionaryLookup, WebView_DictionaryLookupTextStyle as DictionaryLookupTextStyle,
};

/// The words at `position` in the page, or the selected text of the focused document where no position is given.
pub(crate) fn text_to_look_up(page: PageStateRef, position: Option<CssPixelPoint>) -> Option<TextToLookUp> {
    let vm = Vm::of_this_thread();
    let document = focused_document(&page.page, None)?;
    let range = match position {
        Some(position) => {
            let local_root = document.navigable()?.local_root();
            let root_document = local_root.active_document()?;
            // NB: The containers of other processes around the local root can be zoomed.
            let zoom = local_root.as_local_navigable_ref().zoom_from_containers();
            let unzoomed = |position: CssPixels| CssPixels::nearest_value_for(position.to_double() / zoom);
            let position = CssPixelPoint::new(unzoomed(position.x), unzoomed(position.y));
            Some(dictionary_lookup_range_at(vm, &root_document, position)?)
        }
        None => None,
    };
    // SAFETY: The range is live, and the stack keeps it alive for the call.
    let range = range.as_ref().map(|range| unsafe { range.as_ref() });
    dictionary_lookup::text_to_look_up(on_main_thread(vm), document.cell(), range)
}

pub(super) fn look_up(page: PageStateRef, position: Option<IntPoint>) -> Option<DictionaryLookup> {
    let scale = page.client.device_pixels_per_css_pixel();
    let in_css_pixels = |device_pixels: i32| CssPixels::nearest_value_for(f64::from(device_pixels) / scale);
    let in_device_pixels = |css_pixels: CssPixels| (css_pixels.to_double() * scale) as i32;

    let position = position.map(|position| CssPixelPoint::new(in_css_pixels(position.x), in_css_pixels(position.y)));
    let shown = text_to_look_up(page, position)?;
    Some(DictionaryLookup {
        text: (&shown.text).into(),
        style: shown.font.map(|font| DictionaryLookupTextStyle {
            font_family: (&font.family).into(),
            ui_point_size: font.pixel_size,
            optical_size: font.optical_size,
            weight: font.weight,
            slope: font.slope,
        }),
        baseline_origin: shown.baseline_origin.map(|origin| IntPoint {
            x: in_device_pixels(origin.x),
            y: in_device_pixels(origin.y),
        }),
    })
}
