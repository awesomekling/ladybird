/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The sources of the frames that an RTCRtpReceiver receives, from whichever thread has the frame.

use std::collections::VecDeque;
use std::sync::Mutex;

use crate::html::timers::unsafe_shared_current_time;

/// How long a source stays listed after its last frame was delivered, in milliseconds.
const SOURCE_LIFETIME: f64 = 10_000.0;

const MAXIMUM_PENDING_FRAMES: usize = 256;

/// The sources of a frame that was received, but not delivered to the track yet.
pub(super) struct FrameSources {
    pub(super) ssrc: u32,
    pub(super) rtp_timestamp: u32,
    pub(super) csrcs: Vec<u32>,
    pub(super) audio_level: Option<u8>,
    pub(super) csrc_levels: Vec<u8>,
}

/// A source, as of the last of its frames that was delivered to the track.
#[derive(Clone)]
pub(super) struct DeliveredSource {
    pub(super) id: u32,
    pub(super) rtp_timestamp: u32,
    pub(super) audio_level: Option<f64>,
    /// The unsafe shared current time of the delivery.
    pub(super) delivered_at: f64,
}

/// The sources that were delivered recently, the last one first.
#[derive(Clone, Default)]
pub(super) struct DeliveredSources {
    pub(super) contributing: Vec<DeliveredSource>,
    pub(super) synchronization: Vec<DeliveredSource>,
}

#[derive(Default)]
struct Frames {
    pending: VecDeque<FrameSources>,
    delivered: DeliveredSources,
}

#[derive(Default)]
pub(super) struct FrameSourceLog(Mutex<Frames>);

impl FrameSourceLog {
    pub(super) fn received_frame(&self, frame: FrameSources) {
        // A script transform can discard frames or return them later.
        let pending = &mut self.0.lock().unwrap().pending;
        if pending.len() >= MAXIMUM_PENDING_FRAMES {
            pending.pop_front();
        }
        pending.push_back(frame);
    }

    pub(super) fn delivered_frame(&self, ssrc: u32, rtp_timestamp: u32) {
        let Frames { pending, delivered } = &mut *self.0.lock().unwrap();
        let Some(index) = pending
            .iter()
            .rposition(|frame| frame.ssrc == ssrc && frame.rtp_timestamp == rtp_timestamp)
        else {
            return;
        };
        let frame = pending.remove(index).expect("the frame is at the index");

        let delivered_at = unsafe_shared_current_time();
        let update = |sources: &mut Vec<DeliveredSource>, id: u32, level: Option<u8>| {
            sources.retain(|source| source.id != id && source.delivered_at >= delivered_at - SOURCE_LIFETIME);
            let audio_level = level.map(|level| match level {
                127 => 0.0,
                level => ak::math::pow(10.0, -f64::from(level) / 20.0),
            });
            let source = DeliveredSource {
                id,
                rtp_timestamp,
                audio_level,
                delivered_at,
            };
            sources.insert(0, source);
        };
        update(&mut delivered.synchronization, frame.ssrc, frame.audio_level);
        for (index, &csrc) in frame.csrcs.iter().enumerate() {
            update(&mut delivered.contributing, csrc, frame.csrc_levels.get(index).copied());
        }
    }

    pub(super) fn recently_delivered_sources(&self) -> DeliveredSources {
        let delivered = &mut self.0.lock().unwrap().delivered;
        let cutoff = unsafe_shared_current_time() - SOURCE_LIFETIME;
        for sources in [&mut delivered.contributing, &mut delivered.synchronization] {
            sources.retain(|source| source.delivered_at >= cutoff);
        }
        delivered.clone()
    }
}
