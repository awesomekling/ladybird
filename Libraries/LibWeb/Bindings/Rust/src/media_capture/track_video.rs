/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Carries the video of a track from its source to its sinks.

use core::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use ak::time::MonotonicTime;
use libjs_rust::api::Vm;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::gfx::IntSize;
use libmediaclient_rust::remote_live_picture_source::RemoteLivePictureSource;

use super::encoded_video::{EncodedVideoFrame, EncodedVideoSource, VideoTrackEncoder};
use super::media_devices::track_source_ended;
use super::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrack, MediaStreamTrackKind, WeakMediaStreamTrack};
use super::video_picture_source::{PictureSubscription, VideoPictureSource};

const MAXIMUM_KEPT_FRAMES: usize = 120;
const MAXIMUM_KEPT_BYTES: usize = 8 * 1024 * 1024;

/// What a sink takes from a track whose source gives pictures. A track that carries frames as its source encoded them
/// gives every sink those.
pub(crate) enum TakesPictures {
    /// The source of the pictures in the MediaServer, and any other that takes its place.
    FromSource(Rc<dyn Fn(&RemoteLivePictureSource)>),
    EncodedIn(CodecID),
}

/// Receives a track's video on the main thread, starting from a key frame and without gaps that would keep the frames
/// from being decoded. Whoever wants the video holds the sink, and the track gives it nothing once it is let go of.
pub(crate) struct VideoFrameSink {
    takes_pictures: TakesPictures,
    on_frame: Box<dyn Fn(EncodedVideoFrame<'_>)>,
    /// Called when the track's output is enabled or disabled, or it is muted, unmuted or ended.
    on_output_change: Box<dyn Fn()>,
    picture_subscription: RefCell<Option<PictureSubscription>>,
    /// Set while the frames since the last key frame have not all been delivered.
    needs_key_frame: Cell<bool>,
}

impl VideoFrameSink {
    pub(crate) fn new(
        takes_pictures: TakesPictures,
        on_frame: impl Fn(EncodedVideoFrame<'_>) + 'static,
        on_output_change: impl Fn() + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            takes_pictures,
            on_frame: Box::new(on_frame),
            on_output_change: Box::new(on_output_change),
            picture_subscription: RefCell::new(None),
            needs_key_frame: Cell::new(true),
        })
    }

    /// Has the sink start over from the next key frame.
    pub(crate) fn wait_for_key_frame(&self) {
        self.needs_key_frame.set(true);
    }

    fn codec_to_encode_in(&self) -> Option<CodecID> {
        match self.takes_pictures {
            TakesPictures::EncodedIn(codec) => Some(codec),
            TakesPictures::FromSource(_) => None,
        }
    }
}

#[derive(Clone)]
pub(super) enum VideoSource {
    Pictures(Rc<VideoPictureSource>),
    Encoded(Rc<EncodedVideoSource>),
}

#[derive(Clone)]
struct KeptFrame {
    codec_id: CodecID,
    captured_at: MonotonicTime,
    data: Rc<[u8]>,
}

/// The frames from the last key frame on, for sinks that are added before the next one.
#[derive(Default)]
struct KeptFrames {
    frames: Vec<KeptFrame>,
    byte_count: usize,
}

impl KeptFrames {
    fn keep(&mut self, frame: EncodedVideoFrame<'_>) {
        if frame.is_key_frame {
            *self = Self::default();
        } else if self.frames.is_empty() {
            return;
        }
        if self.frames.len() >= MAXIMUM_KEPT_FRAMES || self.byte_count + frame.data.len() > MAXIMUM_KEPT_BYTES {
            *self = Self::default();
            return;
        }
        self.frames.push(KeptFrame {
            codec_id: frame.codec_id,
            captured_at: frame.captured_at,
            data: frame.data.into(),
        });
        self.byte_count += frame.data.len();
    }
}

#[derive(Default)]
pub(super) struct TrackVideo {
    source: RefCell<Option<VideoSource>>,
    sinks: RefCell<Vec<Weak<VideoFrameSink>>>,
    kept_frames: RefCell<KeptFrames>,
    /// One for each codec that the sinks take the pictures of the source encoded in.
    encoders: RefCell<Vec<Rc<VideoTrackEncoder>>>,
}

impl TrackVideo {
    fn sinks(&self) -> Vec<Rc<VideoFrameSink>> {
        self.sinks.borrow().iter().filter_map(Weak::upgrade).collect()
    }

    fn source(&self) -> Option<VideoSource> {
        self.source.borrow().clone()
    }

    fn picture_source(&self) -> Option<Rc<VideoPictureSource>> {
        match self.source()? {
            VideoSource::Pictures(source) => Some(source),
            VideoSource::Encoded(_) => None,
        }
    }

    fn stop_unwanted_encoders(&self) {
        let sinks = self.sinks();
        self.encoders.borrow_mut().retain(|encoder| {
            sinks
                .iter()
                .any(|sink| sink.codec_to_encode_in() == Some(encoder.codec()))
        });
    }

    /// Forgets the sinks that were let go of without being removed, as when their owner was collected.
    fn remove_detached_sinks(&self) {
        let has_detached_sink = self.sinks.borrow().iter().any(|sink| sink.strong_count() == 0);
        if has_detached_sink {
            self.sinks.borrow_mut().retain(|sink| sink.strong_count() != 0);
            self.stop_unwanted_encoders();
        }
    }

    /// Gives the frame to those sinks that `takes_frame` selects, each from a key frame on. Returns whether one of them
    /// is waiting for a key frame.
    // NB: A sink may remove itself, or add another, while it is given the frame.
    fn give_frame_to_sinks(
        &self,
        frame: EncodedVideoFrame<'_>,
        is_rendering: bool,
        takes_frame: impl Fn(&VideoFrameSink) -> bool,
    ) -> bool {
        let mut key_frame_is_needed = false;
        let sinks = self.sinks.borrow().clone();
        for sink in sinks.iter().filter_map(Weak::upgrade).filter(|sink| takes_frame(sink)) {
            if !is_rendering {
                sink.needs_key_frame.set(true);
            } else if sink.needs_key_frame.get() && !frame.is_key_frame {
                key_frame_is_needed = true;
            } else {
                sink.needs_key_frame.set(false);
                (sink.on_frame)(frame);
            }
        }
        key_frame_is_needed
    }
}

impl MediaStreamTrack {
    fn renders_video(&self) -> bool {
        self.is_live() && !self.is_muted()
    }

    pub(crate) fn add_video_sink(&self, sink: &Rc<VideoFrameSink>) {
        let video = self.video();
        video.remove_detached_sinks();
        sink.wait_for_key_frame();
        video.sinks.borrow_mut().push(Rc::downgrade(sink));
        if let (Some(source), TakesPictures::FromSource(on_subscribe)) = (video.picture_source(), &sink.takes_pictures)
        {
            let subscription = source.subscribe(Rc::clone(on_subscribe));
            sink.picture_subscription.replace(Some(subscription));
            return;
        }

        let kept_frames = video.kept_frames.borrow().frames.clone();
        if !self.renders_video() || kept_frames.is_empty() {
            self.request_video_key_frame();
            return;
        }
        sink.needs_key_frame.set(false);
        for (index, frame) in kept_frames.iter().enumerate() {
            (sink.on_frame)(EncodedVideoFrame {
                codec_id: frame.codec_id,
                is_key_frame: index == 0,
                captured_at: frame.captured_at,
                data: &frame.data,
            });
        }
    }

    pub(crate) fn remove_video_sink(&self, sink: &Rc<VideoFrameSink>) {
        let video = self.video();
        video
            .sinks
            .borrow_mut()
            .retain(|existing| !core::ptr::eq(existing.as_ptr(), Rc::as_ptr(sink)));
        video.stop_unwanted_encoders();
    }

    /// Asks the source for a key frame, for a sink that can't decode what it is given without one.
    pub(crate) fn request_video_key_frame(&self) {
        match self.video().source() {
            Some(VideoSource::Pictures(_)) => {
                let encoders = self.video().encoders.borrow().clone();
                for encoder in encoders {
                    encoder.request_key_frame();
                }
                self.ensure_video_encoders();
            }
            Some(VideoSource::Encoded(source)) => source.request_key_frame(),
            None => {}
        }
    }

    pub(super) fn notify_video_sinks_of_output_change(&self) {
        if self.kind_value() != MediaStreamTrackKind::Video {
            return;
        }
        if self.output_is_disabled() {
            self.video().encoders.take();
        } else {
            self.ensure_video_encoders();
        }
        // NB: A sink may remove itself, or add another, while it hears of the change.
        let sinks = self.video().sinks.borrow().clone();
        for sink in sinks.iter().filter_map(Weak::upgrade) {
            (sink.on_output_change)();
        }
    }

    /// Gives the sinks a frame as the source encoded it.
    pub(super) fn deliver_video_frame(&self, frame: EncodedVideoFrame<'_>) {
        let video = self.video();
        video.remove_detached_sinks();
        let is_rendering = self.renders_video();
        if is_rendering {
            video.kept_frames.borrow_mut().keep(frame);
        } else {
            video.kept_frames.take();
        }
        if video.give_frame_to_sinks(frame, is_rendering, |_| true) {
            self.request_video_key_frame();
        }
    }

    fn deliver_encoded_picture(&self, frame: EncodedVideoFrame<'_>) {
        let video = self.video();
        video.remove_detached_sinks();
        let key_frame_is_needed = video.give_frame_to_sinks(frame, self.is_live(), |sink| {
            sink.codec_to_encode_in() == Some(frame.codec_id)
        });
        if key_frame_is_needed {
            let encoders = video.encoders.borrow().clone();
            if let Some(encoder) = encoders.iter().find(|encoder| encoder.codec() == frame.codec_id) {
                encoder.request_key_frame();
            }
        }
    }

    // A sender takes a track's video encoded, and says which codec it sends.
    // FIXME: A sender should encode for itself, at the bitrate that was negotiated for it and that the network allows.
    fn ensure_video_encoders(&self) {
        let video = self.video();
        video.remove_detached_sinks();
        let Some(source) = video.picture_source() else {
            return;
        };
        if self.output_is_disabled() || !self.is_live() {
            return;
        }
        for codec in video.sinks().iter().filter_map(|sink| sink.codec_to_encode_in()) {
            if video.encoders.borrow().iter().any(|encoder| encoder.codec() == codec) {
                continue;
            }
            let track = WeakMediaStreamTrack::new(Vm::of_this_thread(), self.as_any());
            let encoder = VideoTrackEncoder::create(codec, &source, move |frame| {
                if let Some(track) = track.get() {
                    track.deliver_encoded_picture(frame);
                }
            });
            video.encoders.borrow_mut().push(encoder);
        }
    }

    pub(super) fn set_video_picture_source(&self, source: Rc<VideoPictureSource>) {
        assert!(self.kind_value() == MediaStreamTrackKind::Video);
        let previous_source = self
            .video()
            .source
            .replace(Some(VideoSource::Pictures(Rc::clone(&source))));
        assert!(previous_source.is_none());
        source.add_track(self.as_any());
    }

    /// Makes the track one of a source that gives frames already encoded, which the track passes on to its sinks.
    pub(crate) fn set_encoded_video_source(&self, source: Rc<EncodedVideoSource>) {
        assert!(self.kind_value() == MediaStreamTrackKind::Video);
        let previous_source = self
            .video()
            .source
            .replace(Some(VideoSource::Encoded(Rc::clone(&source))));
        assert!(previous_source.is_none());
        source.add_track(self.as_any());
    }

    /// Has the clone, which is live, use the source of this track.
    pub(super) fn share_video_source_with(&self, clone: AnyMediaStreamTrack) {
        match self.video().source() {
            // NB: The clone shows the source's latest picture without waiting for a new one.
            Some(VideoSource::Pictures(source)) => clone.set_video_picture_source(source),
            // NB: The clone of a track whose source gives encoded frames starts from that source's next key frame,
            //     which its sinks ask for as they are added.
            Some(VideoSource::Encoded(source)) => clone.set_encoded_video_source(source),
            None => {}
        }
    }

    /// The size of the source's pictures, if known, even while the track is disabled.
    pub(crate) fn video_picture_size(&self) -> Option<IntSize> {
        self.video().picture_source()?.picture_size()
    }

    /// Lets go of the source, for a track that ends or is destroyed.
    pub(super) fn leave_video_source(&self) {
        let video = self.video();
        video.encoders.take();
        video.kept_frames.take();
        match video.source.take() {
            Some(VideoSource::Pictures(source)) => {
                for sink in video.sinks() {
                    sink.picture_subscription.take();
                }
                source.remove_track(self.as_any());
            }
            Some(VideoSource::Encoded(source)) => source.remove_track(self.as_any()),
            None => {}
        }
    }

    /// The source has permanently stopped giving pictures.
    /// https://w3c.github.io/mediacapture-main/#track-ended
    pub(super) fn video_source_ended(&self) {
        self.video().encoders.take();
        track_source_ended(self.as_any());
    }
}
