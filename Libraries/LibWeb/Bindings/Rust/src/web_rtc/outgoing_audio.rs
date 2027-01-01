/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The audio that an RTCRtpSender sends, on its way from its track to the WebRTC helper.

use core::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use libmedia_rust::codec_id::CodecID;
use libmediaclient_rust::remote_audio_encoder::RemoteAudioEncoder;
use libwebrtcclient_rust::webrtc_client_server::messages::AudioTrackEncodedFrame;

use super::agent::existing_helper;
use super::helper_connection::ConnectionToHelper;
use super::rtc_encoded_audio_frame::RTCEncodedAudioFramePacket;
use super::rtc_rtp_sender::RTCRtpSender;
use super::sent_frame_clock::SentFrameClock;
use super::transformed_audio::{AudioDestination, Route, RoutedAudio, TransformedAudioSink};
use crate::media_capture::media_stream_track::AnyMediaStreamTrack;
use crate::media_capture::track_audio::{AudioFrameFanout, AudioSubscription};

const OPUS_PAYLOAD_TYPE: u8 = 111;

struct SendToHelper {
    sender_id: u64,
    helper: Arc<ConnectionToHelper>,
    clock: SentFrameClock,
    track: Arc<AudioFrameFanout>,
    ssrc: u32,
    next_sequence_number: u16,
    timestamp_origin: Option<u64>,
}

impl AudioDestination for SendToHelper {
    fn deliver(&mut self, packet: &RTCEncodedAudioFramePacket, payload: &[u8]) {
        // NB: The helper may be gone by now.
        let _ = self.helper.post(AudioTrackEncodedFrame {
            sender_id: self.sender_id,
            duration_micros: self.clock.advance_to(packet.rtp_timestamp),
            payload: payload.to_vec(),
        });
    }
}

impl RoutedAudio<SendToHelper> {
    fn send_packet(&mut self, first_sample_index: u64, payload: &[u8]) {
        let sender = &mut self.destination;
        let timestamp_origin = *sender.timestamp_origin.get_or_insert(first_sample_index);

        // https://w3c.github.io/webrtc-pc/#dom-rtcrtpsender-track
        // A disabled, muted or ended track sends nothing. Its sample clock keeps running.
        if sender.track.is_silenced() || matches!(self.route, Route::Nowhere) {
            return;
        }

        let packet = RTCEncodedAudioFramePacket {
            ssrc: sender.ssrc,
            payload_type: OPUS_PAYLOAD_TYPE,
            // NB: RTP timestamps wrap around.
            rtp_timestamp: first_sample_index.wrapping_sub(timestamp_origin) as u32,
            sequence_number: sender.next_sequence_number,
        };
        sender.next_sequence_number = sender.next_sequence_number.wrapping_add(1);
        self.pass_on(&packet, payload);
    }
}

// NB: The encoder in the MediaServer goes before the source that it encodes.
pub(super) struct OutgoingAudioPipeline {
    encoder: RefCell<Option<Rc<RemoteAudioEncoder>>>,
    subscription: OnceCell<AudioSubscription>,
    sink: Arc<TransformedAudioSink<SendToHelper>>,
}

impl Drop for OutgoingAudioPipeline {
    fn drop(&mut self) {
        // The encoder's thread and the worker of a script transform may both still hold on to the sink.
        self.sink.lock().route = Route::Nowhere;
    }
}

impl OutgoingAudioPipeline {
    /// Returns None if there is no helper to send to.
    pub(super) fn create(sender: &RTCRtpSender, track: AnyMediaStreamTrack) -> Option<Rc<Self>> {
        // Opus is sent at 48 kHz, which is also its RTP clock rate.
        const CLOCK_RATE: u32 = 48_000;
        const FRAME_DURATION_MICROS: u32 = 20_000;
        let destination = SendToHelper {
            sender_id: sender.sender_id(),
            helper: Arc::clone(existing_helper()?.connection()),
            clock: SentFrameClock::new(CLOCK_RATE, FRAME_DURATION_MICROS),
            track: Arc::clone(track.audio_fanout()),
            ssrc: sender.ssrc(),
            next_sequence_number: 0,
            timestamp_origin: None,
        };
        let pipeline = Rc::new(Self {
            encoder: RefCell::new(None),
            subscription: OnceCell::new(),
            sink: TransformedAudioSink::new(Route::Nowhere, destination),
        });
        pipeline.update_route(sender);
        Some(pipeline)
    }

    /// Starts encoding the audio of the track. Calls `on_refused` if the MediaServer does not encode it.
    pub(super) fn start(self: &Rc<Self>, track: AnyMediaStreamTrack, on_refused: impl Fn() + Clone + 'static) {
        let this = Rc::downgrade(self);
        let subscription = track.subscribe_to_audio(move |source| {
            let Some(pipeline) = this.upgrade() else { return };
            let sink = Arc::clone(&pipeline.sink);
            let encoder = RemoteAudioEncoder::create(
                source,
                CodecID::Opus,
                Box::new(move |first_sample_index, packet| sink.lock().send_packet(first_sample_index, packet)),
                Box::new(on_refused.clone()),
            );
            let encoder = encoder
                .inspect_err(|error| ak::warnln!("Unable to create the packet channel of an audio encoder: {error}"));
            pipeline.encoder.replace(encoder.ok());
        });
        assert!(self.subscription.set(subscription).is_ok());
    }

    pub(super) fn set_ssrc(&self, ssrc: u32) {
        self.sink.lock().destination.ssrc = ssrc;
    }

    /// Has the packets go through the transform of the RTCRtpSender, if it has one.
    pub(super) fn update_route(&self, sender: &RTCRtpSender) {
        self.sink
            .set_route_for_transform(sender.has_transform(), sender.script_transform());
    }
}
