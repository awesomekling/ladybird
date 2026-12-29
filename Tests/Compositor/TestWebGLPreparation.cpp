/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/CanvasHost.h>
#include <Compositor/SkiaBackendContext.h>
#include <Compositor/WebGLPreparation.h>
#include <LibCore/EventLoop.h>
#include <LibTest/TestCase.h>

using Compositor::CanvasHost;
using Compositor::OpenGLContext;
using Compositor::WebGLPreparation;

static constexpr OpenGLContext::DrawingBufferOptions s_options { .depth = true, .stencil = false, .antialias = true, .premultiplied_alpha = true };

static bool create_and_destroy_context(CanvasHost& host, u64 id, OpenGLContext::WebGLVersion version)
{
    Compositing::CanvasId canvas_id { id };
    if (!host.create_webgl_context(canvas_id, version, s_options, { 16, 16 }))
        return false;
    auto& context = host.webgl_context(canvas_id);
    context.make_current();
    auto has_drawing_buffer = context.drawing_buffer_surface() != nullptr;
    host.destroy_webgl_context(canvas_id);
    return has_drawing_buffer;
}

TEST_CASE(contexts_work_after_another_thread_set_up_the_display)
{
    auto backend = Gfx::SkiaBackendContext::create_independent_gpu_backend();
    if (!backend) {
        warnln("Skipping the test, as there is no GPU backend");
        return;
    }

    Core::EventLoop event_loop;
    size_t versions_ready = 0;
    auto preparation = WebGLPreparation::start(*backend, [&](Compositor::RustFFI::WebGLCapabilities* capabilities) {
        EXPECT(capabilities);
        ++versions_ready;
    });
    VERIFY(preparation);

    // This does not wait for the event loop, so the thread is likely to be at it still.
    CanvasHost host { backend };
    EXPECT(create_and_destroy_context(host, 1, OpenGLContext::WebGLVersion::WebGL1));
    EXPECT_EQ(versions_ready, 0u);
    event_loop.spin_until([&] { return versions_ready == 2; });

    EXPECT(create_and_destroy_context(host, 2, OpenGLContext::WebGLVersion::WebGL2));

    // As after a context could not be created: the next one has ANGLE set up the display again.
    EXPECT(WebGLPreparation::let_go_of_display());
    EXPECT(!WebGLPreparation::let_go_of_display());
    EXPECT(create_and_destroy_context(host, 3, OpenGLContext::WebGLVersion::WebGL2));
}
