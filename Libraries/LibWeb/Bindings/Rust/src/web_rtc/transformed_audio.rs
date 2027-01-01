/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Passes the audio packets of a sender or a receiver on, by way of a script transform if there is one, on whichever
//! thread has the next packet.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::{Arc, Mutex, MutexGuard};

use super::rtc_encoded_audio_frame::RTCEncodedAudioFramePacket;
use super::rtc_rtp_script_transform::RTCRtpScriptTransform;
use crate::bindings::interface::Ref;

#[expect(improper_ctypes, reason = "C++ holds the sink opaque, by pointer")]
unsafe extern "C" {
    fn web_dedicated_worker_thread_link_release(worker: NonNull<c_void>);
    /// Copies the payload.
    fn web_dedicated_worker_thread_link_transform_audio_frame(
        worker: NonNull<c_void>,
        transform_id: u64,
        packet: &RTCEncodedAudioFramePacket,
        payload: ak::Span<'_, u8>,
    );
    /// Has web_rust_rtc_transformed_audio_sink_take() called with the audio frames that the transform writes from here
    /// on, on the worker's thread. Takes over the sink, which web_rust_rtc_transformed_audio_sink_release() lets go of.
    fn web_dedicated_worker_thread_link_give_audio_to(
        worker: NonNull<c_void>,
        transform_id: u64,
        sink: *mut SharedTransformedAudioSink,
    );
}

/// A reference to an HTML::DedicatedWorkerThreadLink, which hands frames to the thread of a worker.
pub(super) struct WorkerThreadLink(NonNull<c_void>);

// SAFETY: The reference count is atomic, and a link hands on what it is given from any thread.
unsafe impl Send for WorkerThreadLink {}

impl WorkerThreadLink {
    /// # Safety
    ///
    /// The caller must hand over a reference to an HTML::DedicatedWorkerThreadLink.
    pub(super) unsafe fn from_raw(worker: NonNull<c_void>) -> Self {
        Self(worker)
    }
}

impl Drop for WorkerThreadLink {
    fn drop(&mut self) {
        // SAFETY: This gives up its reference.
        unsafe { web_dedicated_worker_thread_link_release(self.0) };
    }
}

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
            // SAFETY: The link is live, and the packet and the payload are lent for the call.
            Route::ToScriptTransform { worker, transform_id } => unsafe {
                web_dedicated_worker_thread_link_transform_audio_frame(
                    worker.0,
                    *transform_id,
                    packet,
                    ak::Span::new(payload),
                );
            },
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
                let sink: SharedTransformedAudioSink = Box::new(Arc::clone(self));
                // NB: The worker has to know where the transform's output goes before it is given the first packet.
                // SAFETY: The link is live, and takes over the sink.
                unsafe {
                    web_dedicated_worker_thread_link_give_audio_to(
                        worker.0,
                        transform_id,
                        Box::into_raw(Box::new(sink)),
                    );
                }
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

/// A reference to a sink, as C++ holds it.
pub type SharedTransformedAudioSink = Box<dyn TakeTransformedFrame>;

/// Takes a frame that the transform wrote, on the thread of its worker.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_transformed_audio_sink_take(
    sink: &SharedTransformedAudioSink,
    transform_id: u64,
    packet: &RTCEncodedAudioFramePacket,
    payload: ak::Span<'_, u8>,
) {
    sink.take_transformed_frame(transform_id, packet, payload.as_slice());
}

/// # Safety
///
/// `sink` must be one that web_dedicated_worker_thread_link_give_audio_to() was handed, and that C++ gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_rtc_transformed_audio_sink_release(sink: *mut SharedTransformedAudioSink) {
    // SAFETY: The caller gives up the sink.
    drop(unsafe { Box::from_raw(sink) });
}
