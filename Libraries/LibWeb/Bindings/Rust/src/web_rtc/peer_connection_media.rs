/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Carries the media of an RTCPeerConnection between the tracks of its senders and receivers and the WebRTC helper. The
//! connection owns it, and settles with the remote end what is sent and received.

use core::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ak::time::{Duration, MonotonicTime};
use libipc_rust::wire::Utf8String;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, Trace, Vm};
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::stream_format_tracker::StreamFormatTracker;
use libwebrtcclient_rust::webrtc_client_client::messages as from_helper;
use libwebrtcclient_rust::webrtc_client_server::messages;

use super::agent::existing_helper;
use super::frame_source_log::FrameSources;
use super::outgoing_audio::OutgoingAudioPipeline;
use super::received_media_timing::ReceivedMediaTiming;
use super::rtc_encoded_video_frame::{RTCEncodedVideoFramePacket, RTCEncodedVideoFrameVideo};
use super::rtc_rtp_receiver::{RTCRtpReceiver, stop_routing_incoming_audio};
use super::rtc_rtp_script_transform::RTCRtpScriptTransform;
use super::rtc_rtp_sender::RTCRtpSender;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::{Ref, Wrapped, with_temporary_execution_context};
use crate::media_capture::encoded_video::{ENCODABLE_CODECS, EncodedVideoFrame, EncodedVideoSource, VideoTrackEncoder};
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrackKind};
use crate::media_capture::track_video::{TakesPictures, VideoFrameSink};
use crate::media_capture::video_picture_source::black_video_source;

const VIDEO_CLOCK_RATE: u32 = 90_000;

fn video_codec_from_name(name: &Utf8String) -> Option<CodecID> {
    match name.as_bytes() {
        b"VP8" => Some(CodecID::VP8),
        b"VP9" => Some(CodecID::VP9),
        b"H264" => Some(CodecID::H264),
        _ => None,
    }
}

fn name_of_video_codec(codec: CodecID) -> Option<&'static str> {
    match codec {
        CodecID::VP8 => Some("VP8"),
        CodecID::VP9 => Some("VP9"),
        CodecID::H264 => Some("H264"),
        _ => None,
    }
}

/// The backend stamps each frame with its own clock and then moves the clock on by the duration given with the frame.
/// Given the time since the frame before, the clock keeps the pace of the frames, one frame late, and goes on past the
/// time that nothing was sent, such as while a track's output was disabled.
fn duration_since_last_sent_frame_micros(last_sent_rtp_timestamp: Option<u32>, rtp_timestamp: u32) -> u32 {
    const FIRST_FRAME_DURATION_MICROS: u32 = 33_333;
    const MAXIMUM_FRAME_DURATION_MICROS: u32 = 5_000_000;
    let Some(last_sent_rtp_timestamp) = last_sent_rtp_timestamp else {
        return FIRST_FRAME_DURATION_MICROS;
    };
    // RTP timestamps wrap around, and so does their difference.
    let ticks = rtp_timestamp.wrapping_sub(last_sent_rtp_timestamp);
    let duration = u64::from(ticks) * 1_000_000 / u64::from(VIDEO_CLOCK_RATE);
    u32::try_from(duration).map_or(MAXIMUM_FRAME_DURATION_MICROS, |duration| {
        duration.min(MAXIMUM_FRAME_DURATION_MICROS)
    })
}

/// Received video stays encoded on its way to the receiver's track, and is decoded by whatever plays the track.
#[derive(Default)]
struct ReceivedVideo {
    timing: ReceivedMediaTiming,
    /// Frames are numbered as they arrive. Each one but a key frame needs the one before it, so when a transform
    /// doesn't hand a frame back, the ones after it are of no use until the next key frame.
    next_frame_id: u64,
    last_delivered_frame_id: Option<u64>,
    /// A request for a key frame can be lost, so it is made again for as long as none comes.
    last_key_frame_request_time: Option<MonotonicTime>,
}

/// The codec that a video sender was told to send in, and the payload type it goes out under.
#[derive(Clone, Copy)]
struct SentVideoCodec {
    codec: CodecID,
    payload_type: u8,
}

/// A sender's video comes from its track already encoded, and goes out as it comes, by way of the sender's transform if
/// it has one.
struct OutgoingVideo {
    sink: Rc<VideoFrameSink>,
    codec: SentVideoCodec,
    /// Frames are stamped with how long after the first one they were captured.
    first_captured_at: Cell<Option<MonotonicTime>>,
    next_frame_id: Cell<u64>,
    /// The backend moves its clock on by a duration after each frame, which is the time from the frame before.
    last_sent_rtp_timestamp: Cell<Option<u32>>,
    has_warned_about_codec: Cell<bool>,
    pipeline: u64,
    /// Follows the track's key frames for the size of their pictures, which black frames are sent at.
    key_frame_format_tracker: RefCell<Option<Box<StreamFormatTracker>>>,
    /// While the track's output is disabled, or the track has ended, black frames are sent instead of its own. The
    /// encoder starts once there is a size to send them at.
    sends_black: Cell<bool>,
    black_frame_encoder: RefCell<Option<Rc<VideoTrackEncoder>>>,
}

#[derive(Clone, Trace)]
struct OutgoingVideoOfTrack {
    track: AnyMediaStreamTrack,
    #[gc(untraced)]
    video: Rc<OutgoingVideo>,
}

impl OutgoingVideoOfTrack {
    fn request_key_frame(&self) {
        let black_frame_encoder = self.video.black_frame_encoder.borrow().clone();
        match black_frame_encoder {
            Some(encoder) => encoder.request_key_frame(),
            None => self.track.request_video_key_frame(),
        }
    }
}

#[derive(Trace)]
pub(super) struct PeerConnectionMedia {
    #[gc(untraced)]
    weak_self: OnceCell<GcWeak<EmbedderCell<Self>>>,
    settings_object: CppEnvironmentSettingsObject,
    #[gc(untraced)]
    pc_id: u64,
    #[gc(untraced)]
    is_closed: Cell<bool>,

    receivers_by_id: GcRefCell<HashMap<u64, Ref<RTCRtpReceiver>>>,
    #[gc(untraced)]
    received_video: RefCell<HashMap<u64, ReceivedVideo>>,
    #[gc(untraced)]
    receivers_with_undeliverable_video: RefCell<HashSet<u64>>,
    /// The transform whose written frames go to each receiver ID. A receiver can be given another source under another
    /// ID while its transform keeps going, and the transform's frames then go to that one.
    #[gc(untraced)]
    script_transforms_writing_to_receiver: RefCell<HashMap<u64, GcWeak<EmbedderCell<Wrapped<RTCRtpScriptTransform>>>>>,

    /// The senders that the helper was asked to give something to send through, and those of them that it has.
    requested_senders: GcRefCell<HashMap<u64, Ref<RTCRtpSender>>>,
    #[gc(untraced)]
    ready_senders: RefCell<HashSet<u64>>,
    #[gc(untraced)]
    outgoing_audio: RefCell<HashMap<u64, Rc<OutgoingAudioPipeline>>>,
    outgoing_video: GcRefCell<HashMap<u64, OutgoingVideoOfTrack>>,
    #[gc(untraced)]
    next_outgoing_video_pipeline: Cell<u64>,
    #[gc(untraced)]
    sender_video_codecs: RefCell<HashMap<u64, SentVideoCodec>>,
}

static PEER_CONNECTION_MEDIA_CLASS: EmbedderClass<PeerConnectionMedia> = EmbedderClass::new("PeerConnectionMedia");

impl EmbedderValue for PeerConnectionMedia {
    const CLASS: &'static EmbedderClass<Self> = &PEER_CONNECTION_MEDIA_CLASS;
}

impl Drop for PeerConnectionMedia {
    fn drop(&mut self) {
        if !self.is_closed.get() {
            self.stop_routing_all_incoming_audio();
        }
    }
}

impl PeerConnectionMedia {
    /// The media of the connection of the ID, whose relevant settings object is the one given.
    pub(super) fn create(vm: &Vm, settings_object: CppEnvironmentSettingsObject, pc_id: u64) -> Gc<EmbedderCell<Self>> {
        let media = PEER_CONNECTION_MEDIA_CLASS.allocate(vm, |_| Self {
            weak_self: OnceCell::new(),
            settings_object,
            pc_id,
            is_closed: Cell::new(false),
            receivers_by_id: GcRefCell::default(),
            received_video: RefCell::default(),
            receivers_with_undeliverable_video: RefCell::default(),
            script_transforms_writing_to_receiver: RefCell::default(),
            requested_senders: GcRefCell::default(),
            ready_senders: RefCell::default(),
            outgoing_audio: RefCell::default(),
            outgoing_video: GcRefCell::default(),
            // NB: A frame that was received is of pipeline 0.
            next_outgoing_video_pipeline: Cell::new(1),
            sender_video_codecs: RefCell::default(),
        });
        assert!(media.weak_self.set(GcWeak::new(vm.heap(), media)).is_ok());
        media
    }

    fn weak_self(&self) -> GcWeak<EmbedderCell<Self>> {
        self.weak_self.get().expect("create() sets it").clone()
    }

    pub(super) fn close(&self) {
        self.is_closed.set(true);
        self.outgoing_audio.take();
        let sender_ids: Vec<u64> = self.outgoing_video.borrow().keys().copied().collect();
        for sender_id in sender_ids {
            self.stop_outgoing_video(sender_id);
        }
        self.sender_video_codecs.take();
        self.stop_routing_all_incoming_audio();
        self.received_video.take();
        self.script_transforms_writing_to_receiver.take();
    }

    fn requested_sender(&self, sender_id: u64) -> Option<Ref<RTCRtpSender>> {
        self.requested_senders.borrow().get(&sender_id).copied()
    }

    fn outgoing_video_of(&self, sender_id: u64) -> Option<OutgoingVideoOfTrack> {
        self.outgoing_video.borrow().get(&sender_id).cloned()
    }

    fn stop_outgoing_audio(&self, sender_id: u64) {
        // NB: Letting go of the pipeline calls C++, so the map is free again first.
        let pipeline = self.outgoing_audio.borrow_mut().remove(&sender_id);
        drop(pipeline);
    }

    /// Starts capturing audio only once there is a sender to feed.
    pub(super) fn on_sender_track_changed(&self, sender: Ref<RTCRtpSender>) {
        if self.is_closed.get() {
            return;
        }
        let sender_id = sender.sender_id();
        self.stop_outgoing_audio(sender_id);
        self.stop_outgoing_video(sender_id);
        let Some(track) = sender.track_value() else {
            return;
        };
        if self.ready_senders.borrow().contains(&sender_id) {
            match track.kind_value() {
                MediaStreamTrackKind::Audio => self.start_outgoing_audio(sender),
                MediaStreamTrackKind::Video => self.start_outgoing_video(sender),
            }
            return;
        }
        if self.requested_sender(sender_id).is_some() {
            return;
        }
        self.requested_senders
            .borrow_mut(Vm::of_this_thread())
            .insert(sender_id, sender);
        let Some(helper) = existing_helper() else {
            return;
        };
        let pc_id = self.pc_id;
        match track.kind_value() {
            MediaStreamTrackKind::Audio => helper.post(messages::AddAudioTrack { pc_id, sender_id }),
            MediaStreamTrackKind::Video => helper.post(messages::AddVideoTrack {
                pc_id,
                sender_id,
                codecs: ENCODABLE_CODECS
                    .iter()
                    .filter_map(|&codec| name_of_video_codec(codec))
                    .map(Utf8String::from)
                    .collect(),
            }),
        }
    }

    /// The backend has given a sender what it sends through, and says which SSRC that goes out under.
    pub(super) fn on_sender_track_ready(&self, sender_id: u64, ssrc: u32) {
        if self.is_closed.get() {
            return;
        }
        let Some(sender) = self.requested_sender(sender_id) else {
            return;
        };
        sender.set_ssrc(ssrc);
        let pipeline = self.outgoing_audio.borrow().get(&sender_id).cloned();
        if let Some(pipeline) = &pipeline {
            pipeline.set_ssrc(ssrc);
        }
        self.ready_senders.borrow_mut().insert(sender_id);
        match sender.track_value().map(|track| track.kind_value()) {
            Some(MediaStreamTrackKind::Audio) if pipeline.is_none() => self.start_outgoing_audio(sender),
            Some(MediaStreamTrackKind::Video) if self.outgoing_video_of(sender_id).is_none() => {
                self.start_outgoing_video(sender);
            }
            _ => {}
        }
    }

    pub(super) fn on_sender_transform_changed(&self, sender: Ref<RTCRtpSender>) {
        let sender_id = sender.sender_id();
        let pipeline = self.outgoing_audio.borrow().get(&sender_id).cloned();
        if let Some(pipeline) = pipeline {
            pipeline.update_route(&sender);
        }
        let Some(script_transform) = sender.script_transform() else {
            return;
        };
        if script_transform.has_frame_written_callback() {
            return;
        }
        let weak_self = self.weak_self();
        script_transform.set_on_frame_written(Rc::new(move |packet, payload| {
            if let Some(this) = weak_self.get() {
                this.on_outgoing_encrypted_video_frame(sender_id, packet, payload);
            }
        }));
    }

    pub(super) fn stop_sender(&self, sender: Ref<RTCRtpSender>) {
        let sender_id = sender.sender_id();
        self.stop_outgoing_audio(sender_id);
        self.stop_outgoing_video(sender_id);
        let was_requested = self
            .requested_senders
            .borrow_mut(Vm::of_this_thread())
            .remove(&sender_id)
            .is_some();
        if was_requested && let Some(helper) = existing_helper() {
            helper.post(messages::RemoveTrack {
                pc_id: self.pc_id,
                sender_id,
            });
        }
        self.ready_senders.borrow_mut().remove(&sender_id);
    }

    fn start_outgoing_audio(&self, sender: Ref<RTCRtpSender>) {
        let sender_id = sender.sender_id();
        let Some(track) = sender.track_value() else {
            return;
        };
        let Some(pipeline) = OutgoingAudioPipeline::create(&sender, track) else {
            return;
        };
        self.outgoing_audio.borrow_mut().insert(sender_id, Rc::clone(&pipeline));
        let weak_self = self.weak_self();
        pipeline.start(track, move || {
            if let Some(this) = weak_self.get() {
                this.stop_outgoing_audio(sender_id);
            }
        });
    }

    fn start_outgoing_video(&self, sender: Ref<RTCRtpSender>) {
        let sender_id = sender.sender_id();
        let Some(track) = sender
            .track_value()
            .filter(|track| track.kind_value() == MediaStreamTrackKind::Video)
        else {
            return;
        };
        // Nothing is sent until the session has a codec for the sender that there is an encoder for.
        let Some(codec) = self.sender_video_codecs.borrow().get(&sender_id).copied() else {
            return;
        };

        let sink = VideoFrameSink::new(
            TakesPictures::EncodedIn(codec.codec),
            {
                let weak_self = self.weak_self();
                move |frame| {
                    if let Some(this) = weak_self.get() {
                        this.route_outgoing_video_frame(sender_id, frame);
                    }
                }
            },
            {
                let weak_self = self.weak_self();
                move || {
                    if let Some(this) = weak_self.get() {
                        this.update_black_video(sender_id);
                    }
                }
            },
        );
        let pipeline = self.next_outgoing_video_pipeline.get();
        self.next_outgoing_video_pipeline.set(pipeline + 1);
        let video = Rc::new(OutgoingVideo {
            sink: Rc::clone(&sink),
            codec,
            first_captured_at: Cell::new(None),
            next_frame_id: Cell::new(0),
            last_sent_rtp_timestamp: Cell::new(None),
            has_warned_about_codec: Cell::new(false),
            pipeline,
            key_frame_format_tracker: RefCell::new(None),
            sends_black: Cell::new(false),
            black_frame_encoder: RefCell::new(None),
        });
        self.outgoing_video
            .borrow_mut(Vm::of_this_thread())
            .insert(sender_id, OutgoingVideoOfTrack { track, video });
        // The sink is given the track's recent frames as it is added, so a disabled track must be sending black first.
        self.update_black_video(sender_id);
        track.add_video_sink(&sink);
    }

    fn stop_outgoing_video(&self, sender_id: u64) {
        let outgoing_video = self.outgoing_video.borrow_mut(Vm::of_this_thread()).remove(&sender_id);
        if let Some(OutgoingVideoOfTrack { track, video }) = outgoing_video {
            track.remove_video_sink(&video.sink);
        }
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
    fn update_black_video(&self, sender_id: u64) {
        let Some(OutgoingVideoOfTrack { track, video }) = self.outgoing_video_of(sender_id) else {
            return;
        };

        // If track is ended, or if the track's output is disabled, i.e. the track is disabled and/or muted, the
        // RTCRtpSender MUST send black frames (video) and MUST NOT send (audio). In the case of video, the RTCRtpSender
        // SHOULD send one black frame per second.
        // NB: The MediaServer repeats a source's latest picture every second.
        if !track.output_is_disabled() && track.is_live() {
            if !video.sends_black.replace(false) {
                return;
            }
            video.black_frame_encoder.take();
            // NB: The track's own frames go out again from a key frame.
            video.sink.wait_for_key_frame();
            track.request_video_key_frame();
            return;
        }

        video.sends_black.set(true);
        if video.black_frame_encoder.borrow().is_some() {
            return;
        }
        // NB: Black frames are sent at the size of the track's latest key frame, or of the pictures of a track that
        //     hasn't given one.
        let size_of_key_frame = video
            .key_frame_format_tracker
            .borrow()
            .as_ref()
            .and_then(|tracker| tracker.picture_size());
        let Some(size) = size_of_key_frame
            .or_else(|| track.video_picture_size())
            .filter(|size| !size.is_empty())
        else {
            return;
        };
        let weak_self = self.weak_self();
        let encoder = VideoTrackEncoder::create(video.codec.codec, &black_video_source(size), move |frame| {
            if let Some(this) = weak_self.get() {
                this.send_outgoing_video_frame(sender_id, frame);
            }
        });
        video.black_frame_encoder.replace(Some(encoder));
    }

    fn route_outgoing_video_frame(&self, sender_id: u64, frame: EncodedVideoFrame<'_>) {
        let Some(OutgoingVideoOfTrack { video, .. }) = self.outgoing_video_of(sender_id) else {
            return;
        };

        // FIXME: A track that carries what another connection received may be in another codec, which this should
        //        decode and encode again in the sender's.
        if frame.codec_id != video.codec.codec {
            if !video.has_warned_about_codec.replace(true) {
                ak::dbgln!(
                    "PeerConnectionMedia: Not sending a track's video, which is in {:?} and would have to be in {:?}",
                    frame.codec_id,
                    video.codec.codec
                );
            }
            return;
        }

        // The parameter sets that give a size come with key frames, so the frames between them are left unread.
        if frame.is_key_frame {
            let mut tracker = video.key_frame_format_tracker.borrow_mut();
            if tracker.is_none() {
                *tracker = StreamFormatTracker::create(&ParsedCodec::new(frame.codec_id), &[]).ok();
            }
            if let Some(tracker) = &mut *tracker {
                let _ = tracker.apply_frame_data(frame.data);
            }
        }
        if video.sends_black.get() {
            // The black frames start once a key frame has given their size.
            self.update_black_video(sender_id);
            return;
        }
        self.send_outgoing_video_frame(sender_id, frame);
    }

    fn send_outgoing_video_frame(&self, sender_id: u64, frame: EncodedVideoFrame<'_>) {
        let Some(OutgoingVideoOfTrack { video, .. }) = self.outgoing_video_of(sender_id) else {
            return;
        };
        let Some(sender) = self.requested_sender(sender_id) else {
            return;
        };

        let first_captured_at = video.first_captured_at.get().unwrap_or(frame.captured_at);
        video.first_captured_at.set(Some(first_captured_at));
        let elapsed = frame.captured_at - first_captured_at;
        let frame_id = video.next_frame_id.get();
        video.next_frame_id.set(frame_id + 1);
        let packet = RTCEncodedVideoFramePacket {
            ssrc: sender.ssrc(),
            payload_type: video.codec.payload_type,
            // NB: RTP timestamps wrap around.
            rtp_timestamp: (elapsed.to_microseconds() * i64::from(VIDEO_CLOCK_RATE) / 1_000_000) as u32,
            video: RTCEncodedVideoFrameVideo {
                codec: frame.codec_id,
                is_key_frame: frame.is_key_frame,
                frame_id,
                sender_pipeline: video.pipeline,
                receiver_id: 0,
            },
        };

        // https://w3c.github.io/webrtc-encoded-transform/#stream-processing
        // The frame goes through the sender's transform, if it has one, and what the transform writes is what is sent.
        if let Some(script_transform) = sender.script_transform() {
            RTCRtpScriptTransform::enqueue_video_frame(script_transform, &packet, frame.data);
            return;
        }
        // FIXME: An SFrame transform should encrypt the frame, rather than keep it from being sent.
        if !sender.has_transform() {
            self.on_outgoing_encrypted_video_frame(sender_id, &packet, frame.data);
        }
    }

    /// Hands the backend a video frame that is ready for the wire: encoded, and transformed if the sender has a
    /// transform.
    fn on_outgoing_encrypted_video_frame(&self, sender_id: u64, packet: &RTCEncodedVideoFramePacket, payload: &[u8]) {
        let Some(helper) = existing_helper() else {
            return;
        };
        let Some(OutgoingVideoOfTrack { video, .. }) = self.outgoing_video_of(sender_id) else {
            return;
        };
        if packet.video.sender_pipeline != video.pipeline {
            return;
        }
        let last_sent_rtp_timestamp = video.last_sent_rtp_timestamp.replace(Some(packet.rtp_timestamp));
        helper.post(messages::VideoTrackEncodedFrame {
            sender_id,
            duration_micros: duration_since_last_sent_frame_micros(last_sent_rtp_timestamp, packet.rtp_timestamp),
            payload: payload.to_vec(),
        });
    }

    /// The session has settled on what a sender's video is sent in, or on something else than before.
    pub(super) fn on_video_sender_codec(&self, message: &from_helper::OnVideoSenderCodec) {
        if self.is_closed.get() {
            return;
        }
        let sender_id = message.sender_id;
        let was_sending = self.outgoing_video_of(sender_id).is_some();
        let codec = video_codec_from_name(&message.codec).filter(|codec| ENCODABLE_CODECS.contains(codec));
        if let Some(codec) = codec {
            let codec = SentVideoCodec {
                codec,
                payload_type: message.payload_type,
            };
            self.sender_video_codecs.borrow_mut().insert(sender_id, codec);
        } else {
            if was_sending {
                ak::dbgln!(
                    "PeerConnectionMedia: The session has no codec to send video in that there is an encoder for"
                );
            }
            self.sender_video_codecs.borrow_mut().remove(&sender_id);
        }

        self.stop_outgoing_video(sender_id);
        if let Some(sender) = self.requested_sender(sender_id)
            && (was_sending || self.ready_senders.borrow().contains(&sender_id))
        {
            self.start_outgoing_video(sender);
        }
    }

    /// The end receiving a sender's video has lost too much of it to go on decoding.
    pub(super) fn on_key_frame_requested(&self, sender_id: u64) {
        if let Some(outgoing_video) = self.outgoing_video_of(sender_id) {
            outgoing_video.request_key_frame();
        }
    }

    pub(super) fn request_key_frames_for_all_outgoing_video(&self) {
        let sender_ids: Vec<u64> = self.outgoing_video.borrow().keys().copied().collect();
        for sender_id in sender_ids {
            self.on_key_frame_requested(sender_id);
        }
    }

    /// A receiver can be given another source, under another ID, before the one it had is over.
    pub(super) fn start_receiving(&self, receiver_id: u64, receiver: Ref<RTCRtpReceiver>) {
        self.receivers_by_id
            .borrow_mut(Vm::of_this_thread())
            .insert(receiver_id, receiver);
        receiver.route_incoming_audio(self.pc_id, receiver_id);

        if receiver.track_value().kind_value() == MediaStreamTrackKind::Video {
            // Whatever starts playing the track, or a clone of it, partway through needs a frame to start decoding from.
            let pc_id = self.pc_id;
            let request_key_frame = Rc::new(move || {
                if let Some(helper) = existing_helper() {
                    helper.post(messages::RequestKeyFrame { pc_id, receiver_id });
                }
            });
            if let Some(source) = receiver.encoded_video_source() {
                source.set_key_frame_request_handler(request_key_frame);
            } else {
                let source = EncodedVideoSource::new(request_key_frame);
                receiver.set_encoded_video_source(Rc::clone(&source));
                receiver.track_value().set_encoded_video_source(source);
            }
        }
    }

    /// Returns the receiver if that leaves it with nothing to receive.
    pub(super) fn stop_receiving(&self, receiver_id: u64) -> Option<Ref<RTCRtpReceiver>> {
        self.received_video.borrow_mut().remove(&receiver_id);
        self.receivers_with_undeliverable_video
            .borrow_mut()
            .remove(&receiver_id);
        self.script_transforms_writing_to_receiver
            .borrow_mut()
            .remove(&receiver_id);
        stop_routing_incoming_audio(self.pc_id, receiver_id);

        let mut receivers_by_id = self.receivers_by_id.borrow_mut(Vm::of_this_thread());
        let receiver = receivers_by_id.remove(&receiver_id)?;
        // The receiver may already be receiving the source that took this one's place.
        let receives_another_source = receivers_by_id.values().any(|&other| other == receiver);
        (!receives_another_source).then_some(receiver)
    }

    fn stop_routing_all_incoming_audio(&self) {
        for &receiver_id in self.receivers_by_id.borrow().keys() {
            stop_routing_incoming_audio(self.pc_id, receiver_id);
        }
    }

    pub(super) fn on_encoded_video_frame_received(&self, message: &from_helper::OnEncodedVideoFrame) {
        if self.is_closed.get() {
            return;
        }
        let receiver_id = message.receiver_id;
        let Some(receiver) = self.receivers_by_id.borrow().get(&receiver_id).copied() else {
            return;
        };

        let codec = video_codec_from_name(&message.codec);
        let script_transform = receiver.script_transform();
        // FIXME: Pass video through SFrame transforms too.
        let has_sframe_transform = script_transform.is_none() && receiver.has_transform();
        let Some(codec) = codec.filter(|_| !has_sframe_transform) else {
            let is_first = self.receivers_with_undeliverable_video.borrow_mut().insert(receiver_id);
            if is_first {
                ak::dbgln!(
                    "PeerConnectionMedia: Unable to deliver {} video of receiver {receiver_id}{}",
                    String::from_utf8_lossy(message.codec.as_bytes()),
                    if codec.is_some() {
                        ", which has an SFrame transform"
                    } else {
                        ""
                    }
                );
            }
            return;
        };

        receiver.frame_source_log().received_frame(FrameSources {
            ssrc: message.ssrc,
            rtp_timestamp: message.rtp_timestamp,
            csrcs: message.csrcs.clone(),
            audio_level: None,
            csrc_levels: Vec::new(),
        });
        let frame_id = {
            let mut received_video = self.received_video.borrow_mut();
            let received = received_video.entry(receiver_id).or_default();
            let frame_id = received.next_frame_id;
            received.next_frame_id += 1;
            frame_id
        };
        let packet = RTCEncodedVideoFramePacket {
            ssrc: message.ssrc,
            payload_type: message.payload_type,
            rtp_timestamp: message.rtp_timestamp,
            video: RTCEncodedVideoFrameVideo {
                codec,
                is_key_frame: message.is_key_frame,
                frame_id,
                sender_pipeline: 0,
                receiver_id,
            },
        };
        let Some(script_transform) = script_transform else {
            self.deliver_received_video_frame(receiver_id, &packet, &message.payload);
            return;
        };

        self.deliver_received_video_written_by(script_transform, receiver_id);
        RTCRtpScriptTransform::enqueue_video_frame(script_transform, &packet, &message.payload);
    }

    fn deliver_received_video_written_by(&self, script_transform: Ref<RTCRtpScriptTransform>, receiver_id: u64) {
        let mut transforms = self.script_transforms_writing_to_receiver.borrow_mut();
        let writing = transforms.get(&receiver_id).and_then(GcWeak::get);
        if script_transform.has_frame_written_callback() && writing == Some(script_transform) {
            return;
        }
        transforms.insert(receiver_id, GcWeak::new(Vm::of_this_thread().heap(), script_transform));
        let weak_self = self.weak_self();
        script_transform.set_on_frame_written(Rc::new(move |packet, payload| {
            if packet.video.receiver_id == receiver_id
                && let Some(this) = weak_self.get()
            {
                this.deliver_received_video_frame(receiver_id, packet, payload);
            }
        }));
    }

    fn deliver_received_video_frame(&self, receiver_id: u64, packet: &RTCEncodedVideoFramePacket, payload: &[u8]) {
        if self.is_closed.get() {
            return;
        }
        let Some(receiver) = self.receivers_by_id.borrow().get(&receiver_id).copied() else {
            return;
        };
        let video = &packet.video;
        let captured_at = {
            let mut received_video = self.received_video.borrow_mut();
            let received = received_video.entry(receiver_id).or_default();
            let now = MonotonicTime::now();

            // The backend only lets through frames that follow on from each other, and a transform is free to undo that:
            // its script may drop a frame, or fall behind until frames are dropped for it.
            let is_stale = received
                .last_delivered_frame_id
                .is_some_and(|last| video.frame_id <= last);
            let follows_the_last_frame = received
                .last_delivered_frame_id
                .is_some_and(|last| video.frame_id == last + 1);
            if is_stale || (!video.is_key_frame && !follows_the_last_frame) {
                const KEY_FRAME_REQUEST_INTERVAL: Duration = Duration::from_milliseconds(500);
                let is_time_for_request = received
                    .last_key_frame_request_time
                    .is_none_or(|last| now - last >= KEY_FRAME_REQUEST_INTERVAL);
                if !is_stale && is_time_for_request {
                    received.last_key_frame_request_time = Some(now);
                    if let Some(helper) = existing_helper() {
                        helper.post(messages::RequestKeyFrame {
                            pc_id: self.pc_id,
                            receiver_id,
                        });
                    }
                }
                return;
            }
            received.last_delivered_frame_id = Some(video.frame_id);
            received.last_key_frame_request_time = None;
            received
                .timing
                .capture_time_of(packet.rtp_timestamp, VIDEO_CLOCK_RATE, now)
        };

        with_temporary_execution_context(self.settings_object.realm(), || {
            // NB: The receiver's track and its clones share the source, so they all get the frame.
            let Some(source) = receiver.encoded_video_source() else {
                return;
            };
            receiver
                .frame_source_log()
                .delivered_frame(packet.ssrc, packet.rtp_timestamp);
            source.deliver(EncodedVideoFrame {
                codec_id: video.codec,
                is_key_frame: video.is_key_frame,
                captured_at,
                data: payload,
            });
        });
    }
}
