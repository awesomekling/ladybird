/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/kmalloc.h>
#include <Compositor/CompositorCoreRustFFI.h>
#include <Compositor/Forward.h>
#include <Compositor/OpenGLContext.h>
#include <LibThreading/Thread.h>

namespace Compositor {

// Has ANGLE set up its display before a page asks for a WebGL context, which takes long, and learns what a context of
// each version can do, so that WebContent need not ask. This happens on a thread of its own, once in a process.
class WebGLPreparation {
    AK_MAKE_NONCOPYABLE(WebGLPreparation);
    AK_MAKE_NONMOVABLE(WebGLPreparation);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Takes over the capabilities of a version, on a turn of the event loop of the thread that started this.
    using OnVersionReady = Function<void(RustFFI::WebGLCapabilities*)>;

    // Gives nothing if no thread can be had.
    static OwnPtr<WebGLPreparation> start(NonnullRefPtr<Gfx::SkiaBackendContext>, OnVersionReady);
    ~WebGLPreparation();

    // The contexts of a display share a device that only one thread may use at a time, so this comes before another
    // context is created.
    static void wait_until_done();

    // Lets ANGLE set up the display again for the next context, unless a page has a context on it. Answers whether that
    // is worth a try: the device of the display may be gone.
    static bool let_go_of_display();

private:
    WebGLPreparation(NonnullRefPtr<Gfx::SkiaBackendContext>, OnVersionReady);

    void run(Core::WeakEventLoopReference&);

    NonnullRefPtr<Gfx::SkiaBackendContext> m_skia_backend_context;
    OnVersionReady m_on_version_ready;
    // ANGLE gives up the display with its last context, so this one stays. Nothing draws with it.
    OwnPtr<OpenGLContext> m_context_that_keeps_display;
    NonnullRefPtr<Threading::Thread> m_thread;
};

}
