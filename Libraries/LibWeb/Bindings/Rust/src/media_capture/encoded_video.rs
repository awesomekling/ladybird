/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Video as a track gives it to its sinks: encoded.

use core::cell::{OnceCell, RefCell};
use std::rc::Rc;

use ak::time::MonotonicTime;
use libjs_rust::api::Vm;
use libmedia_rust::codec_id::CodecID;
use libmediaclient_rust::remote_video_encoder::RemoteVideoEncoder;

use super::media_stream_track::{AnyMediaStreamTrack, WeakMediaStreamTrack};
use super::video_picture_source::{PictureSubscription, VideoPictureSource, live_tracks, remove_track};

/// One frame of a video track, as its source encoded it, or as the track encoded a picture its source gave.
#[derive(Clone, Copy)]
pub(crate) struct EncodedVideoFrame<'a> {
    pub(crate) codec_id: CodecID,
    pub(crate) is_key_frame: bool,
    pub(crate) captured_at: MonotonicTime,
    pub(crate) data: &'a [u8],
}

/// The codecs that there is a video encoder for, in preference order.
///
/// VP8 is one of the two codecs every WebRTC endpoint has to be able to receive, and the one of them that the bundled
/// FFmpeg can encode.
/// https://datatracker.ietf.org/doc/html/rfc7742#section-5
// FIXME: The other is H.264, which most calls settle on when they can. Its encoders are in the system's FFmpeg,
//        which the encoder doesn't use.
pub(crate) const ENCODABLE_CODECS: &[CodecID] = &[CodecID::VP8];

/// Has the pictures of a source encoded in the MediaServer.
pub(crate) struct VideoTrackEncoder {
    codec: CodecID,
    on_frame: Box<dyn Fn(EncodedVideoFrame<'_>)>,
    // NB: The encoder in the MediaServer goes before the source that it encodes.
    remote_encoder: RefCell<Option<Rc<RemoteVideoEncoder>>>,
    subscription: OnceCell<PictureSubscription>,
}

impl VideoTrackEncoder {
    /// Calls `on_frame` with each frame in turn, for as long as the encoder lives.
    pub(crate) fn create(
        codec: CodecID,
        source: &Rc<VideoPictureSource>,
        on_frame: impl Fn(EncodedVideoFrame<'_>) + 'static,
    ) -> Rc<Self> {
        let encoder = Rc::new(Self {
            codec,
            on_frame: Box::new(on_frame),
            remote_encoder: RefCell::new(None),
            subscription: OnceCell::new(),
        });
        let this = Rc::downgrade(&encoder);
        let subscription = source.subscribe(Rc::new(move |remote_source| {
            let Some(encoder) = this.upgrade() else { return };
            let this = this.clone();
            let remote_encoder = RemoteVideoEncoder::create(
                remote_source,
                codec,
                Box::new(move |is_key_frame, captured_at, data| {
                    if let Some(this) = this.upgrade() {
                        (this.on_frame)(EncodedVideoFrame {
                            codec_id: codec,
                            is_key_frame,
                            captured_at,
                            data,
                        });
                    }
                }),
            );
            encoder.remote_encoder.replace(Some(remote_encoder));
        }));
        assert!(encoder.subscription.set(subscription).is_ok());
        encoder
    }

    pub(super) fn codec(&self) -> CodecID {
        self.codec
    }

    pub(crate) fn request_key_frame(&self) {
        if let Some(subscription) = self.subscription.get() {
            subscription.source().replace_remote_source_if_lost();
        }
        if let Some(remote_encoder) = &*self.remote_encoder.borrow() {
            remote_encoder.request_keyframe();
        }
    }
}

/// Something that video comes from already encoded, like a WebRTC receiver, and the tracks it is the source of. A track
/// and its clones share a source, which gives them all its frames and hears all their requests for key frames.
/// https://w3c.github.io/mediacapture-main/#track-source
pub(crate) struct EncodedVideoSource {
    tracks: RefCell<Vec<WeakMediaStreamTrack>>,
    request_key_frame: RefCell<Rc<dyn Fn()>>,
}

impl EncodedVideoSource {
    pub(crate) fn new(request_key_frame: Rc<dyn Fn()>) -> Rc<Self> {
        Rc::new(Self {
            tracks: RefCell::default(),
            request_key_frame: RefCell::new(request_key_frame),
        })
    }

    pub(super) fn add_track(&self, track: AnyMediaStreamTrack) {
        self.tracks
            .borrow_mut()
            .push(WeakMediaStreamTrack::new(Vm::of_this_thread(), track));
    }

    pub(super) fn remove_track(&self, track: AnyMediaStreamTrack) {
        remove_track(&self.tracks, track);
    }

    pub(crate) fn has_tracks(&self) -> bool {
        self.tracks.borrow().iter().any(|track| track.get().is_some())
    }

    pub(crate) fn deliver(&self, frame: EncodedVideoFrame<'_>) {
        for &track in live_tracks(Vm::of_this_thread(), &self.tracks).values().iter() {
            track.deliver_video_frame(frame);
        }
    }

    pub(super) fn request_key_frame(&self) {
        let request_key_frame = Rc::clone(&self.request_key_frame.borrow());
        request_key_frame();
    }

    /// For a source whose frames come to it by another way than before, which it asks for key frames by.
    pub(crate) fn set_key_frame_request_handler(&self, request_key_frame: Rc<dyn Fn()>) {
        self.request_key_frame.replace(request_key_frame);
    }
}
