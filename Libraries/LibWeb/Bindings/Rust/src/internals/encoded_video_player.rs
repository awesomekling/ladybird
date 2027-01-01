/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Plays the frames of a media file over and over, at the pace they were recorded at, to the tracks of a source.

use core::cell::{Cell, OnceCell};
use std::rc::{Rc, Weak};

use ak::Utf16String;
use ak::time::{Duration, MonotonicTime};
use libjs_rust::api::{CellRoot, EmbedderCell, EmbedderClass, EmbedderValue, Gc, RecordedOnceCell, Trace, Vm};
use libmedia_rust::codec_id::CodecID;
use libmediaclient_rust::client::{Client, DemuxedVideoFrame};

use crate::bindings::promise::WaitingSteps;
use crate::media_capture::encoded_video::{EncodedVideoFrame, EncodedVideoSource};
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrack, MediaStreamTrackKind};
use crate::platform::timer::CppTimer;

const DEFAULT_FRAME_DURATION: Duration = Duration::from_milliseconds(33);

#[derive(Trace)]
struct Player {
    #[gc(untraced)]
    codec_id: CodecID,
    #[gc(untraced)]
    frames: Vec<DemuxedVideoFrame>,
    #[gc(untraced)]
    next_frame_index: Cell<usize>,
    /// The source keeps the player alive, and the tracks of the source keep that one alive.
    #[gc(untraced)]
    source: OnceCell<Weak<EncodedVideoSource>>,
    timer: RecordedOnceCell<CppTimer>,
}

static PLAYER_CLASS: EmbedderClass<Player> = EmbedderClass::new("EncodedVideoPlayer");

impl EmbedderValue for Player {
    const CLASS: &'static EmbedderClass<Self> = &PLAYER_CLASS;
}

fn duration_of(frame: &DemuxedVideoFrame) -> Duration {
    if frame.duration <= Duration::zero() {
        return DEFAULT_FRAME_DURATION;
    }
    frame.duration
}

/// Returns None if the media has no video track that can be read.
pub(super) fn create_track(vm: &Vm, media: &[u8], answers_key_frame_requests: bool) -> Option<AnyMediaStreamTrack> {
    let video = Client::acquire().ok()?.demux_video_frames(media)?;
    if !video.frames.first()?.is_keyframe {
        return None;
    }
    let player = PLAYER_CLASS.allocate(vm, |_| Player {
        codec_id: video.codec_id,
        frames: video.frames,
        next_frame_index: Cell::new(0),
        source: OnceCell::new(),
        timer: RecordedOnceCell::new(),
    });

    // Whatever starts playing the track, or a clone of it, gets the frames from a key frame on.
    let source = EncodedVideoSource::new(Rc::new({
        let player = CellRoot::new(player);
        move || {
            let player = player.cell();
            while answers_key_frame_requests && !player.next_frame().is_keyframe {
                player.advance();
            }
        }
    }));
    assert!(player.source.set(Rc::downgrade(&source)).is_ok());
    let label = Utf16String::from_utf8("Encoded video for testing");
    let track = MediaStreamTrack::create(vm, MediaStreamTrackKind::Video, label, false);
    track.set_encoded_video_source(source);

    player
        .timer
        .get_or_init(|| CppTimer::create_restartable(DeliverNextFrame(player)));
    player.restart_timer(duration_of(player.next_frame()));
    Some(AnyMediaStreamTrack::MediaStreamTrack(track))
}

#[derive(Clone, Copy, Trace)]
struct DeliverNextFrame(Gc<EmbedderCell<Player>>);

impl WaitingSteps for DeliverNextFrame {
    fn run(self, _vm: &Vm) {
        self.0.deliver_next_frame();
    }
}

impl Player {
    fn next_frame(&self) -> &DemuxedVideoFrame {
        &self.frames[self.next_frame_index.get()]
    }

    fn advance(&self) {
        self.next_frame_index
            .set((self.next_frame_index.get() + 1) % self.frames.len());
    }

    fn deliver_next_frame(&self) {
        let source = self.source.get().and_then(Weak::upgrade);
        let Some(source) = source.filter(|source| source.has_tracks()) else {
            return;
        };
        let frame = self.next_frame();
        self.advance();
        source.deliver(EncodedVideoFrame {
            codec_id: self.codec_id,
            is_key_frame: frame.is_keyframe,
            captured_at: MonotonicTime::now(),
            data: &frame.data,
        });
        self.restart_timer(duration_of(frame));
    }

    fn restart_timer(&self, delay: Duration) {
        self.timer.get().expect("create_track() sets it").restart(delay);
    }
}
