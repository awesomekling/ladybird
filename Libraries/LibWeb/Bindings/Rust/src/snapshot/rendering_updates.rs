/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What is over in a page, and what otherwise only its next rendering update would finish. A page that is hidden or
//! frozen has none.

use core::ffi::c_void;

use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::page_snapshot::process_top_layer_removals_before_saving;

use crate::bindings::world::on_main_thread;
use crate::html::navigable_scrolling::page_snapshot::end_scrolls_that_are_over;

/// # Safety
///
/// `document` must be a live DOM::Document.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_snapshot_finish_without_rendering_update(document: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    let document = unsafe { &*document.cast::<NodeCell>() };
    process_top_layer_removals_before_saving(on_main_thread(Vm::of_this_thread()), document);
    end_scrolls_that_are_over(document);
}
