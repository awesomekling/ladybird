/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <Compositor/SkiaBackendContext.h>
#include <Compositor/WebGLPreparation.h>
#include <LibCore/EventLoop.h>

namespace Compositor {

static WebGLPreparation* s_the;

OwnPtr<WebGLPreparation> WebGLPreparation::start(NonnullRefPtr<Gfx::SkiaBackendContext> skia_backend_context, OnVersionReady on_version_ready)
{
    VERIFY(!s_the);
    auto preparation = adopt_own(*new WebGLPreparation(move(skia_backend_context), move(on_version_ready)));
    if (auto result = preparation->m_thread->try_start(); result.is_error()) {
        dbgln("Could not start the thread that prepares WebGL: {}", result.error());
        return {};
    }
    return preparation;
}

WebGLPreparation::WebGLPreparation(NonnullRefPtr<Gfx::SkiaBackendContext> skia_backend_context, OnVersionReady on_version_ready)
    : m_skia_backend_context(move(skia_backend_context))
    , m_on_version_ready(move(on_version_ready))
    , m_thread(Threading::Thread::construct("WebGLPreparation"sv, [this, event_loop = Core::EventLoop::current_weak()] -> intptr_t {
        run(event_loop);
        return 0;
    }))
{
    // The painting thread may come to wait for this.
    m_thread->set_qos(Core::Platform::ThreadQoS::Default);
    s_the = this;
}

WebGLPreparation::~WebGLPreparation()
{
    wait_until_done();
    s_the = nullptr;
}

void WebGLPreparation::wait_until_done()
{
    if (s_the && s_the->m_thread->needs_to_be_joined())
        (void)s_the->m_thread->join();
}

bool WebGLPreparation::let_go_of_display()
{
    if (!s_the)
        return false;
    wait_until_done();
    return exchange(s_the->m_context_that_keeps_display, {}) != nullptr;
}

void WebGLPreparation::run(Core::WeakEventLoopReference& event_loop_reference)
{
    using WebGLVersion = Compositing::WebGL::WebGLVersion;
    for (auto version : { WebGLVersion::WebGL1, WebGLVersion::WebGL2 }) {
        auto context = OpenGLContext::create(m_skia_backend_context, version, { .depth = true, .stencil = false, .antialias = true, .premultiplied_alpha = true });
        if (!context)
            continue;
        context->make_current_without_drawing_buffer();
        auto* capabilities = RustFFI::compositor_webgl_capabilities_of_current_context(version == WebGLVersion::WebGL2, [](char const* name) { return OpenGLContext::address_of_function(name); });
        if (!m_context_that_keeps_display)
            m_context_that_keeps_display = move(context);
        // The process does not go on without its event loop, so it does not matter that the capabilities stay then.
        if (!capabilities)
            continue;
        if (auto event_loop = event_loop_reference.take()) {
            event_loop->deferred_invoke([capabilities] {
                if (s_the)
                    s_the->m_on_version_ready(capabilities);
            });
        }
    }
    OpenGLContext::release_current_thread();
}

}
