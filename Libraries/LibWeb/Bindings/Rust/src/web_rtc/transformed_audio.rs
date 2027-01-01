/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Passes the audio packets of a sender or a receiver on, by way of a script transform if there is one, on whichever
//! thread has the next packet.

use std::sync::{Arc, Mutex, MutexGuard};

use super::rtc_encoded_audio_frame::RTCEncodedAudioFramePacket;
use super::rtc_rtp_script_transform::RTCRtpScriptTransform;
use super::worker_transforms::{EncodedFrame, WorkerThreadLink};
use crate::bindings::interface::Ref;

pub(super) enum Route {
    Direct,
    ToScriptTransform {
        worker: WorkerThreadLink,
        transform_id: u64,
    },
    Nowhere,
}

/// Where packets go in the end, once transformed if there is a transform.
pub(super) trait AudioDestination: Send + 'static {
    fn deliver(&mut self, packet: &RTCEncodedAudioFramePacket, payload: &[u8]);
}

pub(super) struct RoutedAudio<D> {
    pub(super) route: Route,
    pub(super) destination: D,
}

impl<D: AudioDestination> RoutedAudio<D> {
    pub(super) fn pass_on(&mut self, packet: &RTCEncodedAudioFramePacket, payload: &[u8]) {
        match &self.route {
            Route::Direct => self.destination.deliver(packet, payload),
            Route::ToScriptTransform { worker, transform_id } => {
                worker.transform_frame(*transform_id, EncodedFrame::Audio(*packet, payload.to_vec()));
            }
            Route::Nowhere => {}
        }
    }
}

/// The lock is held while a packet is passed on, so that changes made on the main thread don't overtake it, and so that
/// one thread at a time passes packets on. Once the main thread has changed the route, no packet goes the old way.
pub(super) struct TransformedAudioSink<D>(Mutex<RoutedAudio<D>>);

impl<D: AudioDestination> TransformedAudioSink<D> {
    pub(super) fn new(route: Route, destination: D) -> Arc<Self> {
        Arc::new(Self(Mutex::new(RoutedAudio { route, destination })))
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, RoutedAudio<D>> {
        self.0.lock().unwrap()
    }

    /// Takes the transform of an RTCRtpSender or an RTCRtpReceiver, which is no script transform if it is an SFrame one.
    pub(super) fn set_route_for_transform(
        self: &Arc<Self>,
        has_transform: bool,
        script_transform: Option<Ref<RTCRtpScriptTransform>>,
    ) {
        let worker = script_transform.and_then(|transform| Some((transform.worker_thread_link()?, transform.id())));
        let route = match worker {
            Some((worker, transform_id)) => {
                let sink = Arc::clone(self);
                // NB: The worker has to know where the transform's output goes before it is given the first packet.
                worker.with_transformer(transform_id, |transformer| transformer.give_audio_to(Box::new(sink)));
                Route::ToScriptTransform { worker, transform_id }
            }
            // FIXME: An SFrame transform should encrypt or decrypt the packets, rather than keep them from going anywhere.
            None if has_transform => Route::Nowhere,
            None => Route::Direct,
        };
        self.lock().route = route;
    }
}

pub(super) trait TakeTransformedFrame: Send + Sync {
    fn take_transformed_frame(&self, transform_id: u64, packet: &RTCEncodedAudioFramePacket, payload: &[u8]);
}

impl<D: AudioDestination> TakeTransformedFrame for Arc<TransformedAudioSink<D>> {
    fn take_transformed_frame(&self, transform_id: u64, packet: &RTCEncodedAudioFramePacket, payload: &[u8]) {
        let routed = &mut *self.lock();
        if matches!(&routed.route, Route::ToScriptTransform { transform_id: id, .. } if *id == transform_id) {
            routed.destination.deliver(packet, payload);
        }
    }
}
