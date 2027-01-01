/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/Page/Page.h>

extern "C" {
// Defined in Bindings/Rust/src/html/html_canvas_element.rs.
void web_html_canvas_element_bitmap_size(Web::DOM::Node const*, Gfx::IntSize* out_size);
bool web_html_canvas_element_canvas_id(Web::DOM::Node const*, u64* out_canvas_id);

// Declared in Bindings/Rust/src/html/html_canvas_element.rs.
Web::Compositor::CompositorConnection* web_html_canvas_element_compositor_connection(Web::DOM::Node*);
void web_html_canvas_element_queue_blob_serialization_task(Web::DOM::Node*, GC::Cell*, void (*steps)(void*));
}

namespace Web::HTML {

Gfx::IntSize canvas_bitmap_size(HTMLCanvasElement const& canvas)
{
    Gfx::IntSize size;
    web_html_canvas_element_bitmap_size(&canvas, &size);
    return size;
}

Optional<Compositing::CanvasId> compositor_canvas_id(HTMLCanvasElement const& canvas)
{
    u64 canvas_id = 0;
    if (!web_html_canvas_element_canvas_id(&canvas, &canvas_id))
        return {};
    return Compositing::CanvasId { canvas_id };
}

}

namespace Web::DOM {

void RustFFI::web_html_canvas_element_register(Node* canvas)
{
    canvas->document().page().register_canvas_element(canvas->unique_id());
}

void RustFFI::web_html_canvas_element_unregister(Node* canvas)
{
    canvas->document().page().unregister_canvas_element(canvas->unique_id());
}

}

Web::Compositor::CompositorConnection* web_html_canvas_element_compositor_connection(Web::DOM::Node* node)
{
    auto& page = node->document().page();
    return page.has_compositor_host() ? page.compositor_host().compositor_connection() : nullptr;
}

void web_html_canvas_element_queue_blob_serialization_task(Web::DOM::Node* node, GC::Cell* cell, void (*steps)(void*))
{
    auto& canvas = static_cast<Web::HTML::HTMLCanvasElement&>(*node);
    canvas.queue_an_element_task(Web::HTML::Task::Source::CanvasBlobSerializationTask, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}
