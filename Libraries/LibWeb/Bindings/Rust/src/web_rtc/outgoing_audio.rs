/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The audio that an RTCRtpSender sends, on its way from its track to the WebRTC helper.
//!
//! NB: C++ passes the encoded packets on, see WebRTC/OutgoingAudioSender.cpp.

use core::cell::{OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;
use std::sync::Arc;

use libmedia_rust::codec_id::CodecID;
use libmediaclient_rust::remote_audio_encoder::RemoteAudioEncoder;

use super::rtc_rtp_sender::RTCRtpSender;
use crate::bindings::interface::cell_into_abi;
use crate::media_capture::media_stream_track::AnyMediaStreamTrack;
use crate::media_capture::track_audio::AudioSubscription;

unsafe extern "C" {
    /// A reference to a new OutgoingAudioSender, which sends nothing yet, or null if there is no helper.
    fn web_rtc_outgoing_audio_sender_create(sender_id: u64, media: *mut c_void) -> *mut c_void;
    fn web_rtc_outgoing_audio_sender_release(sender: NonNull<c_void>);
    fn web_rtc_outgoing_audio_sender_set_ssrc(sender: NonNull<c_void>, ssrc: u32);
    fn web_rtc_outgoing_audio_sender_set_route_for_transform(
        sender: NonNull<c_void>,
        has_transform: bool,
        script_transform: *mut c_void,
    );
    fn web_rtc_outgoing_audio_sender_stop(sender: NonNull<c_void>);
    /// Any thread may call this.
    fn web_rtc_outgoing_audio_sender_send_packet(
        sender: NonNull<c_void>,
        first_sample_index: u64,
        packet: ak::Span<'_, u8>,
    );
}

/// A reference to an OutgoingAudioSender, which this owns.
struct CppOutgoingAudioSender(NonNull<c_void>);

// SAFETY: The reference count is atomic, and the sender takes its lock for whatever is done with it.
unsafe impl Send for CppOutgoingAudioSender {}
// SAFETY: See above.
unsafe impl Sync for CppOutgoingAudioSender {}

impl Drop for CppOutgoingAudioSender {
    fn drop(&mut self) {
        // SAFETY: This owns the reference.
        unsafe { web_rtc_outgoing_audio_sender_release(self.0) };
    }
}

impl CppOutgoingAudioSender {
    fn send_packet(&self, first_sample_index: u64, packet: &[u8]) {
        // SAFETY: The sender is live, and C++ copies the packet.
        unsafe { web_rtc_outgoing_audio_sender_send_packet(self.0, first_sample_index, ak::Span::new(packet)) };
    }
}

// NB: The encoder in the MediaServer goes before the source that it encodes.
pub(super) struct OutgoingAudioPipeline {
    encoder: RefCell<Option<Rc<RemoteAudioEncoder>>>,
    subscription: OnceCell<AudioSubscription>,
    sender: Arc<CppOutgoingAudioSender>,
}

impl Drop for OutgoingAudioPipeline {
    fn drop(&mut self) {
        // The encoder's thread and the worker of a script transform may both still hold on to the sender.
        // SAFETY: The sender is live.
        unsafe { web_rtc_outgoing_audio_sender_stop(self.sender.0) };
    }
}

impl OutgoingAudioPipeline {
    /// Returns None if there is no helper to send to.
    pub(super) fn create(sender: &RTCRtpSender, track: AnyMediaStreamTrack) -> Option<Rc<Self>> {
        // SAFETY: The media is live, and C++ hands over the reference that it returns.
        let cpp_sender = unsafe { web_rtc_outgoing_audio_sender_create(sender.sender_id(), track.media().as_ptr()) };
        let pipeline = Rc::new(Self {
            encoder: RefCell::new(None),
            subscription: OnceCell::new(),
            sender: Arc::new(CppOutgoingAudioSender(NonNull::new(cpp_sender)?)),
        });
        pipeline.set_ssrc(sender.ssrc());
        pipeline.update_route(sender);
        Some(pipeline)
    }

    /// Starts encoding the audio of the track. Calls `on_refused` if the MediaServer does not encode it.
    pub(super) fn start(self: &Rc<Self>, track: AnyMediaStreamTrack, on_refused: impl Fn() + Clone + 'static) {
        let this = Rc::downgrade(self);
        let subscription = track.subscribe_to_audio(move |source| {
            let Some(pipeline) = this.upgrade() else { return };
            let sender = Arc::clone(&pipeline.sender);
            let encoder = RemoteAudioEncoder::create(
                source,
                CodecID::Opus,
                Box::new(move |first_sample_index, packet| sender.send_packet(first_sample_index, packet)),
                Box::new(on_refused.clone()),
            );
            let encoder = encoder
                .inspect_err(|error| ak::warnln!("Unable to create the packet channel of an audio encoder: {error}"));
            pipeline.encoder.replace(encoder.ok());
        });
        assert!(self.subscription.set(subscription).is_ok());
    }

    pub(super) fn set_ssrc(&self, ssrc: u32) {
        // SAFETY: The sender is live.
        unsafe { web_rtc_outgoing_audio_sender_set_ssrc(self.sender.0, ssrc) };
    }

    /// Has the packets go through the transform of the RTCRtpSender, if it has one.
    pub(super) fn update_route(&self, sender: &RTCRtpSender) {
        let script_transform = sender.script_transform().map_or(core::ptr::null_mut(), cell_into_abi);
        // SAFETY: The sender is live, and so is the transform, if there is one.
        unsafe {
            web_rtc_outgoing_audio_sender_set_route_for_transform(
                self.sender.0,
                sender.has_transform(),
                script_transform,
            );
        }
    }
}
