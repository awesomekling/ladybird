/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NB: WebRTC/ReceivedMediaTiming.cpp does the same for audio, which C++ receives.

use ak::time::{Duration, MonotonicTime};

/// A frame that arrives this much later than its RTP timestamp puts it is taken to follow a stall or a jump in the
/// sender's clock, rather than a slow network.
const MAXIMUM_LATENESS: Duration = Duration::from_milliseconds(500);

/// Times received media by its RTP timestamps, which keep its frames as far apart as they were captured, from the
/// frame that arrived soonest after it was sent.
#[derive(Default)]
pub(super) struct ReceivedMediaTiming(Option<Timing>);

struct Timing {
    /// RTP timestamps wrap around every 13 hours or so, and are counted on from the first one received.
    last_rtp_timestamp: u32,
    elapsed_rtp_ticks: i64,
    anchor_rtp_ticks: i64,
    anchor_time: MonotonicTime,
}

impl ReceivedMediaTiming {
    pub(super) fn capture_time_of(
        &mut self,
        rtp_timestamp: u32,
        clock_rate: u32,
        arrived_at: MonotonicTime,
    ) -> MonotonicTime {
        let Some(timing) = &mut self.0 else {
            self.0 = Some(Timing {
                last_rtp_timestamp: rtp_timestamp,
                elapsed_rtp_ticks: 0,
                anchor_rtp_ticks: 0,
                anchor_time: arrived_at,
            });
            return arrived_at;
        };
        // Frames are close together, so the difference to the last one is small unless the timestamp wrapped around.
        let ticks = rtp_timestamp.wrapping_sub(timing.last_rtp_timestamp).cast_signed();
        timing.elapsed_rtp_ticks += i64::from(ticks);
        timing.last_rtp_timestamp = rtp_timestamp;

        // A frame can't have been captured after it arrived, so one that arrives sooner than the timing so far allows is
        // what the frames after it are timed from.
        let ticks_since_anchor = timing.elapsed_rtp_ticks - timing.anchor_rtp_ticks;
        let capture_time = timing.anchor_time + Duration::from_time_units(ticks_since_anchor, 1, clock_rate);
        if capture_time > arrived_at || arrived_at - capture_time > MAXIMUM_LATENESS {
            timing.anchor_rtp_ticks = timing.elapsed_rtp_ticks;
            timing.anchor_time = arrived_at;
            return arrived_at;
        }
        capture_time
    }
}
