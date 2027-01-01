/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

class DedicatedWorkerThreadLink : public AtomicRefCounted<DedicatedWorkerThreadLink> {
public:
    virtual ~DedicatedWorkerThreadLink() = default;

    virtual void terminate() = 0;

    // Runs the task on the worker's thread, in the execution context of its global scope, unless the worker is closed by
    // then. If its script has not run yet, the task waits for that, or is dropped if it is not to wait. Called on any
    // thread.
    enum class WaitsForScript : u8 {
        No,
        Yes,
    };
    virtual void post_task(WaitsForScript, Function<void()>) = 0;

    // Called on the render clock's thread.
    virtual void display_ticked() = 0;
    virtual void display_tick_was_refused() = 0;
};

}
