/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// The backend stamps each frame with its own clock and then moves the clock on by the duration given with the frame.
/// Given the time since the frame before, the clock keeps the pace of the frames, one frame late, and goes on past the
/// time that nothing was sent, such as while a track's output was disabled.
pub(super) struct SentFrameClock {
    clock_rate: u32,
    first_frame_duration_micros: u32,
    last_rtp_timestamp: Option<u32>,
}

impl SentFrameClock {
    pub(super) fn new(clock_rate: u32, first_frame_duration_micros: u32) -> Self {
        Self {
            clock_rate,
            first_frame_duration_micros,
            last_rtp_timestamp: None,
        }
    }

    /// Returns the duration to give with the frame, in microseconds.
    pub(super) fn advance_to(&mut self, rtp_timestamp: u32) -> u32 {
        const MAXIMUM_FRAME_DURATION_MICROS: u64 = 5_000_000;
        let Some(last_rtp_timestamp) = self.last_rtp_timestamp.replace(rtp_timestamp) else {
            return self.first_frame_duration_micros;
        };
        // RTP timestamps wrap around, and so does their difference.
        let ticks = rtp_timestamp.wrapping_sub(last_rtp_timestamp);
        let duration = u64::from(ticks) * 1_000_000 / u64::from(self.clock_rate);
        duration.min(MAXIMUM_FRAME_DURATION_MICROS) as u32
    }
}
