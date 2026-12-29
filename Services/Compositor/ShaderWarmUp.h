/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullRefPtr.h>
#include <AK/OwnPtr.h>
#include <AK/kmalloc.h>
#include <LibThreading/Thread.h>

namespace Compositor {

// Compiles the shaders that most pages need on a thread of its own, so that the painting thread finds them in the cache.
// It draws what they are for with a context of its own, whose results nobody looks at.
class ShaderWarmUp {
    AK_MAKE_NONCOPYABLE(ShaderWarmUp);
    AK_MAKE_NONMOVABLE(ShaderWarmUp);

public:
    AK_ALLOC_WITH_KMALLOC;

    // Gives nothing if the cache of the process is warmed up already, or no thread can be had.
    static OwnPtr<ShaderWarmUp> start();

    // Waits for the thread, which stops after the shader it is at.
    ~ShaderWarmUp();

private:
    ShaderWarmUp();

    void run();

    Atomic<bool> m_should_stop { false };
    NonnullRefPtr<Threading::Thread> m_thread;
};

}
