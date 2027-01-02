/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the inspector of DevTools reads of the documents of a page, and the overlays that it has them paint.

use core::ffi::c_void;

use ak::Utf16String;
use libgfx_rust::Color;
use libjs_rust::api::Vm;
use libweb_rust::applied_rules::{
    AppliedRulesOptions, StyleSheetOwnerType, names_of_user_agent_style_sheets, style_sheet_identifiers,
    style_sheet_source, user_agent_style_sheet_source,
};
use libweb_rust::devtools_layout::{inspect_current_flexbox, inspect_current_grid, inspect_grid_layouts};
use libweb_rust::dom::bindings::{self as dom_bindings, is_in_quirks_mode};
use libweb_rust::dom::inspector_overlays::{
    GridOverlayOptions, InspectorOverlay, InspectorOverlayKind, put_inspector_overlay, remove_inspector_overlays,
};
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::parse_simple_color_ascii;
use serde_json::{Value, json};

use super::state::{PageState, PageStateRef};
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::on_main_thread;
use crate::css::devtools_inspection::inspect_element;
use crate::dom::document::CppDocument;
use crate::dom::inspector_edits::node_with_id;
use crate::dom::node::node_of;
use crate::ipc_types::web_content_server::messages::InspectDomNode;
use crate::ipc_types::{
    Web_CSS_StyleSheetIdentifier as StyleSheetIdentifier, Web_CSS_StyleSheetIdentifier_Type as StyleSheetType,
};

unsafe extern "C" {
    /// The user style sheet, which is empty if there is none. The caller takes the string.
    fn web_page_user_style(page: *mut c_void) -> usize;
}

/// Selects the element of the message in the inspector, and gives what the message asks about it, or null if it is no
/// such element.
pub(super) fn inspect_node(page: PageStateRef, message: &InspectDomNode) -> Value {
    let cx = on_main_thread(Vm::of_this_thread());
    let element =
        node_with_id(cx, message.node_id).filter(|node| dom_bindings::node_is_a(cx, node.cell(), NodeClassId::Element));
    page.inspected_node.replace(element);
    let options = &message.options.0;
    let rules = AppliedRulesOptions {
        include_inherited: options["inherited"].as_bool().unwrap_or(false),
        include_user_agent_styles: options["filter"] == "ua",
    };
    element.map_or(Value::Null, |element| {
        inspect_element(element.cell(), message.pseudo_element, message.property_type, rules)
    })
}

/// The element that is selected in the inspector, if it is in the document.
pub(crate) fn inspected_node_in(document: &CppDocument) -> Option<DomNode> {
    let cx = on_main_thread(Vm::of_this_thread());
    let element = (*PageState::of_document(document).inspected_node.borrow())?;
    (node_of(dom_bindings::node_document(cx, element.cell())) == DomNode::from(document.cell())).then_some(element)
}

/// The inspector lets go of an element with its document.
pub(crate) fn unloading_cleanup_steps(document: &CppDocument) {
    if inspected_node_in(document).is_some() {
        PageState::of_document(document).inspected_node.replace(None);
    }
}

/// The grid containers at and below the node.
pub(super) fn grid_layouts(node_id: i64) -> Value {
    let cx = on_main_thread(Vm::of_this_thread());
    node_with_id(cx, node_id).map_or(json!([]), |node| inspect_grid_layouts(cx, node.cell()))
}

/// The closest grid container from the node up.
pub(super) fn current_grid(node_id: i64) -> Value {
    let cx = on_main_thread(Vm::of_this_thread());
    node_with_id(cx, node_id).map_or(Value::Null, |node| inspect_current_grid(cx, node.cell()))
}

/// The closest flex container from the node up, or from its parent up.
pub(super) fn current_flexbox(node_id: i64, only_look_at_parents: bool) -> Value {
    let cx = on_main_thread(Vm::of_this_thread());
    node_with_id(cx, node_id).map_or(Value::Null, |node| {
        inspect_current_flexbox(cx, node.cell(), only_look_at_parents)
    })
}

fn put_overlay(node_id: i64, overlay: InspectorOverlay) {
    let cx = on_main_thread(Vm::of_this_thread());
    if let Some(node) = node_with_id(cx, node_id) {
        put_inspector_overlay(cx, node.cell(), overlay);
    }
}

/// Removes the overlays of the kind from the node, or all of them where its ID is 0.
pub(super) fn remove_overlays(page: PageStateRef, kind: InspectorOverlayKind, node_id: i64) {
    let vm = Vm::of_this_thread();
    let documents = page.hosted_documents(vm);
    for document in (0..).map_while(|index| documents.get(index)) {
        remove_inspector_overlays(on_main_thread(vm), document.cell(), kind, node_id);
    }
}

/// Highlights the node, or its pseudo-element, in place of what is.
pub(super) fn highlight_node(page: PageStateRef, node_id: i64, pseudo_element: Option<u8>) {
    remove_overlays(page, InspectorOverlayKind::Highlight, 0);
    put_overlay(node_id, InspectorOverlay::Highlight { pseudo_element });
}

fn color_of(options: &Value, fallback: Color) -> Color {
    options["color"]
        .as_str()
        .and_then(|color| parse_simple_color_ascii(color.as_bytes()))
        .map_or(fallback, |[red, green, blue, alpha]| {
            Color::from_rgba(red, green, blue, alpha)
        })
}

pub(super) fn highlight_flexbox(node_id: i64, options: &Value) {
    let color = color_of(options, Color::from_rgb(148, 0, 255));
    put_overlay(node_id, InspectorOverlay::Flexbox(color));
}

pub(super) fn highlight_grid(node_id: i64, options: &Value) {
    // NB: DevTools names some of the options in several ways.
    let option = |names: &[&str], default| {
        let mut set = names.iter().filter_map(|name| options[name].as_bool());
        set.next().unwrap_or(default)
    };
    let options = GridOverlayOptions {
        color: color_of(options, Color::from_rgb(76, 179, 212)),
        show_area_names: option(&["showGridAreasOverlay"], true),
        show_line_numbers: option(&["showGridLineNumbers"], true),
        show_track_sizes: option(
            &["showGridTrackSizes", "showGridTrackSizeLabels", "showTrackSizes"],
            false,
        ),
        show_infinite_lines: option(&["showInfiniteLines"], false),
    };
    put_overlay(node_id, InspectorOverlay::Grid(options));
}

fn user_style(page: PageStateRef) -> Option<Utf16String> {
    // SAFETY: The page is live, and the callee gives up the string.
    let style = unsafe { Utf16String::from_raw_owned(web_page_user_style(page.page())) };
    (!style.is_empty()).then_some(style)
}

/// What DevTools names the style sheets of the page by.
pub(super) fn style_sheets(page: PageStateRef) -> Vec<StyleSheetIdentifier> {
    let vm = Vm::of_this_thread();
    let cx = on_main_thread(vm);
    let document = page.top_level_document(vm);
    let of_document = document
        .iter()
        .flat_map(|document| style_sheet_identifiers(cx, document.cell()));
    let of_document = of_document.map(|identifier| StyleSheetIdentifier {
        r#type: match identifier.owner_type {
            StyleSheetOwnerType::StyleElement => StyleSheetType::StyleElement,
            StyleSheetOwnerType::LinkElement => StyleSheetType::LinkElement,
            StyleSheetOwnerType::ImportRule => StyleSheetType::ImportRule,
        },
        dom_element_unique_id: identifier.dom_element_unique_id,
        url: identifier.url.as_ref().map(Into::into),
        rule_count: identifier.rule_count,
    });
    let of_process = |r#type, url| StyleSheetIdentifier {
        r#type,
        dom_element_unique_id: None,
        url,
        rule_count: 0,
    };
    let in_quirks_mode = document
        .as_ref()
        .is_some_and(|document| is_in_quirks_mode(cx, document.cell()));
    of_document
        .chain(user_style(page).map(|_| of_process(StyleSheetType::UserStyle, None)))
        .chain(
            names_of_user_agent_style_sheets(in_quirks_mode)
                .map(|name| of_process(StyleSheetType::UserAgent, Some(name.into()))),
        )
        .collect()
}

pub(super) fn text_of_style_sheet(page: PageStateRef, sheet: &StyleSheetIdentifier) -> Option<Utf16String> {
    let vm = Vm::of_this_thread();
    let cx = on_main_thread(vm);
    let document = page.top_level_document(vm)?;
    let url = sheet.url.clone().map(Utf16String::from);
    match sheet.r#type {
        StyleSheetType::StyleElement | StyleSheetType::LinkElement | StyleSheetType::ImportRule => {
            let element = sheet.dom_element_unique_id.and_then(|id| node_with_id(cx, id));
            style_sheet_source(cx, document.cell(), element.as_ref().map(DomNode::cell), url.as_ref())
        }
        StyleSheetType::UserAgent => user_agent_style_sheet_source(&url?),
        StyleSheetType::UserStyle => user_style(page),
    }
}
