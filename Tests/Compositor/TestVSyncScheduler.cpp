/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <Compositor/VSyncScheduler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibTest/TestCase.h>

TEST_CASE(requests_before_a_tick_are_coalesced)
{
    Core::EventLoop event_loop;
    int tick_count = 0;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { event_loop.quit(0); });
    auto after_tick = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(50), [&] { event_loop.quit(0); });
    auto scheduler = Compositor::create_vsync_scheduler({}, [&](MonotonicTime) {
        ++tick_count;
        if (tick_count == 1)
            after_tick->start();
    });

    timeout->start();
    scheduler->schedule(120);
    scheduler->schedule(120);
    scheduler->schedule(120);
    event_loop.exec();

    EXPECT_EQ(tick_count, 1);
}

TEST_CASE(a_tick_callback_can_request_the_next_tick)
{
    Core::EventLoop event_loop;
    int tick_count = 0;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { event_loop.quit(0); });
    OwnPtr<Compositor::VSyncScheduler> scheduler;
    scheduler = Compositor::create_vsync_scheduler({}, [&](MonotonicTime) {
        if (++tick_count == 1)
            scheduler->schedule(120);
        else
            event_loop.quit(0);
    });

    timeout->start();
    scheduler->schedule(120);
    event_loop.exec();

    EXPECT_EQ(tick_count, 2);
}

TEST_CASE(a_refresh_rate_change_rearms_the_pending_tick)
{
    Core::EventLoop event_loop;
    int tick_count = 0;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { event_loop.quit(0); });
    auto scheduler = Compositor::create_vsync_scheduler({}, [&](MonotonicTime) {
        ++tick_count;
        event_loop.quit(0);
    });

    timeout->start();
    scheduler->schedule(0.1);
    scheduler->schedule(120);
    event_loop.exec();

    EXPECT_EQ(tick_count, 1);
}

static Vector<MonotonicTime> collect_ticks(Function<void(Compositor::VSyncScheduler&)> set_up, size_t count)
{
    Core::EventLoop event_loop;
    Vector<MonotonicTime> ticks;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { event_loop.quit(0); });
    OwnPtr<Compositor::VSyncScheduler> scheduler;
    scheduler = Compositor::create_vsync_scheduler({}, [&](MonotonicTime frame_time) {
        ticks.append(frame_time);
        if (ticks.size() < count)
            scheduler->schedule(60);
        else
            event_loop.quit(0);
    });

    timeout->start();
    set_up(*scheduler);
    event_loop.exec();
    return ticks;
}

static i64 nanoseconds_past_refresh(MonotonicTime time, MonotonicTime refresh_time, AK::Duration refresh_interval)
{
    auto remainder = (time - refresh_time).to_nanoseconds() % refresh_interval.to_nanoseconds();
    return remainder < 0 ? remainder + refresh_interval.to_nanoseconds() : remainder;
}

TEST_CASE(ticks_fall_on_the_refreshes_of_the_display)
{
    // NB: The display refreshes a little slower than the rate the scheduler is asked for.
    auto refresh_interval = AK::Duration::from_microseconds(17'000);
    auto refresh_time = MonotonicTime::now() - AK::Duration::from_microseconds(5'000);
    auto ticks = collect_ticks([&](auto& scheduler) {
        scheduler.set_display_refresh(refresh_time, refresh_interval);
        scheduler.schedule(60);
    },
        3);

    EXPECT_EQ(ticks.size(), 3u);
    for (auto tick : ticks)
        EXPECT_EQ(nanoseconds_past_refresh(tick, refresh_time, refresh_interval), 0);
}

TEST_CASE(a_pending_tick_moves_onto_the_refreshes_of_the_display)
{
    auto refresh_interval = AK::Duration::from_microseconds(16'000);
    MonotonicTime refresh_time;
    auto ticks = collect_ticks([&](auto& scheduler) {
        scheduler.schedule(60);
        refresh_time = MonotonicTime::now() - AK::Duration::from_microseconds(7'000);
        scheduler.set_display_refresh(refresh_time, refresh_interval);
    },
        2);

    EXPECT_EQ(ticks.size(), 2u);
    for (auto tick : ticks)
        EXPECT_EQ(nanoseconds_past_refresh(tick, refresh_time, refresh_interval), 0);
}

TEST_CASE(a_rate_below_the_display_ticks_at_every_few_refreshes)
{
    auto refresh_interval = AK::Duration::from_microseconds(8'000);
    auto refresh_time = MonotonicTime::now();
    auto ticks = collect_ticks([&](auto& scheduler) {
        scheduler.set_display_refresh(refresh_time, refresh_interval);
        scheduler.schedule(60);
    },
        3);

    EXPECT_EQ(ticks.size(), 3u);
    for (size_t i = 1; i < ticks.size(); ++i)
        EXPECT_EQ((ticks[i] - ticks[i - 1]).to_nanoseconds() % (2 * refresh_interval.to_nanoseconds()), 0);
}

TEST_CASE(a_display_refresh_told_again_at_every_tick_neither_repeats_nor_skips_a_tick)
{
    // NB: The window system tells each refresh again with a jitter of a sixteenth of a refresh either way, as a view
    //     does at most.
    auto refresh_interval = AK::Duration::from_microseconds(16'000);
    auto refresh_time = MonotonicTime::now();
    Array<i64, 4> jitter_microseconds { 1'000, -1'000, 0, -1'000 };
    size_t told = 0;
    OwnPtr<Compositor::VSyncScheduler> scheduler;
    Core::EventLoop event_loop;
    Vector<MonotonicTime> ticks;
    auto timeout = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(1000), [&] { event_loop.quit(0); });
    scheduler = Compositor::create_vsync_scheduler({}, [&](MonotonicTime frame_time) {
        ticks.append(frame_time);
        if (ticks.size() == 8) {
            event_loop.quit(0);
            return;
        }
        auto jitter = AK::Duration::from_microseconds(jitter_microseconds[told++ % jitter_microseconds.size()]);
        scheduler->set_display_refresh(frame_time + jitter, refresh_interval);
        scheduler->schedule(60);
    });

    timeout->start();
    scheduler->set_display_refresh(refresh_time, refresh_interval);
    scheduler->schedule(60);
    event_loop.exec();

    EXPECT_EQ(ticks.size(), 8u);
    for (size_t i = 1; i < ticks.size(); ++i) {
        auto interval = (ticks[i] - ticks[i - 1]).to_microseconds();
        EXPECT(interval >= 14'000 && interval <= 18'000);
    }
}

TEST_CASE(a_display_whose_refreshes_are_no_longer_known_ticks_at_the_rate_asked_for)
{
    auto ticks = collect_ticks([&](auto& scheduler) {
        scheduler.set_display_refresh(MonotonicTime::now(), AK::Duration::from_microseconds(8'000));
        scheduler.set_display_refresh(MonotonicTime::now(), AK::Duration::zero());
        scheduler.schedule(60);
    },
        3);

    EXPECT_EQ(ticks.size(), 3u);
    for (size_t i = 1; i < ticks.size(); ++i)
        EXPECT_EQ((ticks[i] - ticks[i - 1]).to_nanoseconds(), 16'666'667);
}
