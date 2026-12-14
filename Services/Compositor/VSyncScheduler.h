/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/Time.h>

namespace Compositor {

class VSyncScheduler {
    AK_MAKE_NONCOPYABLE(VSyncScheduler);
    AK_MAKE_NONMOVABLE(VSyncScheduler);

public:
    virtual ~VSyncScheduler() = default;

    virtual void schedule(double refresh_rate) = 0;
    virtual Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) = 0;
    virtual void did_receive_input_that_next_frame_shows() { }
    // The window system said when the display last refreshed, and how often it refreshes. Where nothing else tells
    // the scheduler about the display, it ticks at the display's refreshes from then on. An interval of zero says that
    // the display's refreshes are no longer known, and the scheduler ticks at the rate it is asked for again.
    virtual void set_display_refresh(MonotonicTime, AK::Duration) { }

protected:
    VSyncScheduler() = default;
};

OwnPtr<VSyncScheduler> create_vsync_scheduler(Optional<u64> display_id, Function<void(MonotonicTime)>&&);

}
