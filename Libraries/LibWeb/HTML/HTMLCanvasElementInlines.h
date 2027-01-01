/*
 * Copyright (c) 2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

// NB: The shell HTMLCanvasElement.h, which Rust/build.rs generates, ends by including this.

#include <AK/Optional.h>
#include <LibCompositing/ResourceIds.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Size.h>
#include <LibWeb/DOM/RustFFI.h>

// Defined in Bindings/Rust/src/html/html_canvas_element.rs.
extern "C" {
Gfx::DecodedImageFrame const* web_html_canvas_element_bitmap_renderer_frame(Web::DOM::Node const*);
void web_html_canvas_element_prepare_for_compositing(Web::DOM::Node*);
void web_html_canvas_element_present(Web::DOM::Node*);
}

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-context-mode
using CanvasContextMode = DOM::RustFFI::CanvasContextMode;
inline CanvasContextMode canvas_context_mode(HTMLCanvasElement const& canvas)
{
    return DOM::RustFFI::rust_html_canvas_context_mode(&canvas);
}

Gfx::IntSize canvas_bitmap_size(HTMLCanvasElement const&);

// Valid until the output bitmap changes.
inline Gfx::DecodedImageFrame const* canvas_bitmap_renderer_frame(HTMLCanvasElement const& canvas)
{
    return web_html_canvas_element_bitmap_renderer_frame(&canvas);
}

Optional<Compositing::CanvasId> compositor_canvas_id(HTMLCanvasElement const&);

inline void prepare_canvas_for_compositing(HTMLCanvasElement& canvas)
{
    web_html_canvas_element_prepare_for_compositing(&canvas);
}

inline void present_canvas_context(HTMLCanvasElement& canvas)
{
    web_html_canvas_element_present(&canvas);
}

}
