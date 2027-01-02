/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The mask elements of SVG files that mask layers name, which are drawn as images of their own.
//! https://drafts.fxtf.org/css-masking-1/#the-mask-image

use crate::dom::element_factory::{CreatedElementName, create_html_element};
use crate::dom::entry_node::EntryNode;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::inline_style::set_inline_style_without_an_attribute;
use crate::dom::node_class::NodeClassId;
use crate::dom::pre_insert::append;
use crate::svg::use_element::decode_fragment_identifier;
use ak::Utf16StringUnits;

/// Has `document`, that of an SVG image which just got parsed, draw the mask element that `fragment`, the fragment of a
/// URL, names, over all of the image: as the alpha of a white rectangle. Answers whether it names one, and leaves the
/// document as it is otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn rust_svg_draw_mask_of_document(document: EntryNode<'_>, fragment: ak::Span<'_, u8>) -> bool {
    let (mut main_thread, document) = document.enter_to_run_script();
    let main_thread = &mut main_thread;
    let Ok(fragment) = core::str::from_utf8(fragment.as_slice()) else {
        return false;
    };
    let id = decode_fragment_identifier(fragment);
    let Some(file_root) = document
        .children()
        .find(|child| child.class_id() == NodeClassId::SVGSVGElement)
    else {
        return false;
    };
    if get_an_element_by_id(document, Utf16StringUnits::Utf16(&id))
        .is_none_or(|element| element.class_id() != NodeClassId::SVGMaskElement)
    {
        return false;
    }

    // NB: The units of the mask element are those of the masked box, so the root element of the file, with its size and
    //     its view box, only stays for its resources and its style sheets, whose rules must not reach the new elements.
    let root = create_html_element(main_thread, document, CreatedElementName::Svg);
    let defs = create_html_element(main_thread, document, CreatedElementName::SvgDefs);
    let rect = create_html_element(main_thread, document, CreatedElementName::SvgRect);
    set_inline_style_without_an_attribute(main_thread, root, "all: initial !important;");
    // NB: A URL escapes quotes, but not backslashes.
    let fragment = fragment.replace('\\', "\\\\");
    let style = format!(
        "all: initial !important; width: 100% !important; height: 100% !important; fill: white !important; \
         mask-image: url(\"#{fragment}\") !important;"
    );
    set_inline_style_without_an_attribute(main_thread, rect, &style);
    append(main_thread, root, defs);
    append(main_thread, root, rect);
    append(main_thread, defs, file_root);
    append(main_thread, document, root);
    true
}
