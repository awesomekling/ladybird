/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dumps of a page that the Browser asks for, some of which Internals hands to tests too.

use core::ffi::c_void;

use ak::Utf16String;
use libipc_rust::wire::Utf8String;
use libjs_rust::api::Vm;
use libweb_rust::FfiDisplayListDumpOptions;
use libweb_rust::dom::bindings::{self as dom_bindings, AccessibilityReport, OnMainThread, accessibility_report};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::render_state_testing;
use libweb_rust::html::inner_text::get_the_text_steps;

use super::state::PageState;
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::ipc_types::WebView_PageInfoType as PageInfoType;

unsafe extern "C" {
    /// Brings the layout of the document of the node and of the documents nested in it up to date.
    fn web_internals_update_layout_of_hosted_documents(node: *mut c_void);
    fn web_internals_dump_display_list(document: *mut c_void, options: &FfiDisplayListDumpOptions) -> usize;
    fn web_internals_dump_gc_graph() -> usize;
}

/// The layout tree of the node, once the layout of its document and of the documents nested in it is up to date, or none
/// where it has no layout node.
pub(crate) fn dump_layout_tree(cx: impl OnMainThread, node: &NodeCell) -> Option<Utf16String> {
    // SAFETY: The node is live.
    unsafe { web_internals_update_layout_of_hosted_documents(core::ptr::from_ref(node).cast_mut().cast()) };
    render_state_testing::dump_layout_tree(cx, node)
}

pub(crate) fn dump_display_list(document: &CppDocument, options: &FfiDisplayListDumpOptions) -> Utf16String {
    // SAFETY: The document is live, and the callee gives up the string.
    unsafe { Utf16String::from_raw_owned(web_internals_dump_display_list(document.as_ptr(), options)) }
}

pub(crate) fn dump_gc_graph() -> Utf16String {
    // SAFETY: The callee gives up the string.
    unsafe { Utf16String::from_raw_owned(web_internals_dump_gc_graph()) }
}

fn text_of(vm: &Vm, document: &CppDocument) -> Utf16String {
    let cx = on_main_thread(vm);
    dom_bindings::document_body(cx, document.cell()).map_or_else(
        || Utf16String::from_ascii(b"(no body)"),
        |body| get_the_text_steps(cx, body.cell()),
    )
}

type Dump = fn(&Vm, &CppDocument) -> Utf16String;

const DUMPS_OF_DOCUMENT: [(PageInfoType, Dump); 5] = [
    (PageInfoType::Text, text_of),
    (PageInfoType::LayoutTree, |vm, document| {
        dump_layout_tree(on_main_thread(vm), document.cell())
            .unwrap_or_else(|| Utf16String::from_ascii(b"(no layout tree)"))
    }),
    (PageInfoType::StackingContextTree, |vm, document| {
        Utf16String::from_utf8(&render_state_testing::dump_stacking_context_tree(
            on_main_thread(vm),
            document.cell(),
        ))
    }),
    (PageInfoType::DisplayList, |_, document| {
        let options = FfiDisplayListDumpOptions {
            owners: true,
            text: true,
            fonts: false,
            record_ids: false,
            chunks: false,
            raw_node_indices: false,
            jsonl: false,
        };
        dump_display_list(document, &options)
    }),
    (PageInfoType::AccessibilityTree, |vm, document| {
        accessibility_report(on_main_thread(vm), document.cell(), AccessibilityReport::Lines)
    }),
];

impl PageState {
    /// The dumps that were asked for of the document of the tab, in UTF-8.
    pub(super) fn dump(&self, info: PageInfoType) -> Vec<u8> {
        let vm = Vm::of_this_thread();
        let document = self.top_level_document(vm);
        let mut dumps: Vec<Utf8String> = Vec::new();
        for (_, dump) in DUMPS_OF_DOCUMENT.iter().filter(|(kind, _)| info.contains(*kind)) {
            dumps.push(match &document {
                Some(document) => (&dump(vm, document)).into(),
                None => "(no DOM tree)".into(),
            });
        }
        if info.contains(PageInfoType::GCGraph) {
            dumps.push((&dump_gc_graph()).into());
        }
        let dumps: Vec<&[u8]> = dumps.iter().map(Utf8String::as_bytes).collect();
        dumps.join(&b'\n')
    }
}
