/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpScriptTransformer, https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransformer

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use libcore_rust::event_loop_handle::LoopBoundWeak;
use libjs_rust::api::{EmbedderClass, EmbedderValue, Gc, Realm, Trace, Value, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{Interface, Ref, Wrappable, allocate, implementation_if_wrapper, wrap};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue};
use crate::streams::algorithms::{AbortAlgorithm, CloseAlgorithm, WriteAlgorithm};
use crate::streams::generic_transform_stream::{TransformSteps, create_and_set_up};
use crate::streams::readable_stream::ReadableStream;
use crate::streams::readable_stream_default_controller::readable_stream_default_controller_get_desired_size;
use crate::streams::transform_stream::TransformStream;
use crate::streams::underlying_source::ReadableStreamController;
use crate::streams::writable_stream::WritableStream;
use crate::web_rtc::rtc_encoded_audio_frame::RTCEncodedAudioFrame;
use crate::web_rtc::rtc_encoded_video_frame::{RTCEncodedVideoFrame, RTCEncodedVideoFramePacket};
use crate::web_rtc::transformed_audio::TakeTransformedFrame;

/// Is given each video frame that the worker writes.
pub(super) type FrameWrittenCallback = Rc<dyn Fn(&RTCEncodedVideoFramePacket, &[u8])>;

/// Where the frames go that script writes to [[writable]].
pub(super) struct WrittenFrames {
    pub(super) transform_id: u64,
    /// The callback of the RTCRtpScriptTransform, on the thread that the transform lives on.
    pub(super) video: LoopBoundWeak<RefCell<Option<FrameWrittenCallback>>>,
    /// Takes the audio frames on the worker's thread, once the transform is that of a sender or receiver of audio.
    pub(super) audio: Option<Box<dyn TakeTransformedFrame>>,
}

/// The steps of the TransformStream whose readable side is [[readable]], which nothing writes to.
#[derive(Trace)]
struct ReadableSourceSteps;

static READABLE_SOURCE_STEPS_CLASS: EmbedderClass<ReadableSourceSteps> =
    EmbedderClass::new("RTCRtpScriptTransformerReadableSourceSteps");

impl EmbedderValue for ReadableSourceSteps {
    const CLASS: &'static EmbedderClass<Self> = &READABLE_SOURCE_STEPS_CLASS;
}

impl TransformSteps for ReadableSourceSteps {
    fn transform(&self, _: &BrandedCallContext<'_>, _: Ref<TransformStream>, _: Value) -> WebIdlResult<()> {
        Ok(())
    }

    fn flush(&self, _: &BrandedCallContext<'_>, _: Ref<TransformStream>) -> WebIdlResult<()> {
        Ok(())
    }
}

// https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransformer
#[derive(Trace)]
pub(crate) struct RTCRtpScriptTransformer {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    /// [[frameSource]], modeled as where a frame that was written to [[writable]] goes next, if anywhere.
    #[gc(untraced)]
    written_frames: RefCell<Option<WrittenFrames>>,
    // [[options]]
    options: StoredValue,
    /// The TransformStream whose readable side is [[readable]].
    readable_source: Ref<TransformStream>,
    // [[readable]]
    readable: Ref<ReadableStream>,
    // [[writable]]
    writable: Ref<WritableStream>,
    // [[lastReceivedFrameCounter]]
    #[gc(untraced)]
    last_received_frame_counter: Cell<u64>,
    // [[lastEnqueuedFrameCounter]]
    #[gc(untraced)]
    last_enqueued_frame_counter: Cell<u64>,
}

impl Wrappable for RTCRtpScriptTransformer {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl RTCRtpScriptTransformer {
    // https://w3c.github.io/webrtc-encoded-transform/#create-an-rtcrtpscripttransformer
    pub(super) fn create(
        cx: &BrandedCallContext<'_>,
        options: Value,
        written_frames: WrittenFrames,
    ) -> Ref<RTCRtpScriptTransformer> {
        // 1. Let transformer be a new RTCRtpScriptTransformer with:
        //    [[frameSource]] = writtenFrames
        //    [[options]] = options
        //    [[readable]] = a new ReadableStream
        //    [[writable]] = a new WritableStream
        //    [[lastReceivedFrameCounter]] = 0
        //    [[lastEnqueuedFrameCounter]] = 0

        // 2. Set up transformer.[[readable]]. The readEncodedData algorithm provides
        //    encoded frames to it. In our model, frames are pushed in via
        //    enqueue_encoded_frame from the upstream [[frameSource]] (the depacketizer
        //    on the parent side), so the pull is a no-op.
        // NB: Frames are enqueued into the readable side of a TransformStream whose writable side nothing writes to.
        let readable_source = create_and_set_up(cx, ReadableSourceSteps);
        let writable = allocate(cx.vm(), |defer_gc| WritableStream::new(defer_gc, cx.realm()));
        let transformer = allocate(cx.vm(), |_| RTCRtpScriptTransformer {
            event_target: CppEventTarget::new(),
            realm: cx.realm(),
            written_frames: RefCell::new(Some(written_frames)),
            options: options.into(),
            readable_source,
            readable: readable_source.readable_stream(),
            writable,
            last_received_frame_counter: Cell::new(0),
            last_enqueued_frame_counter: Cell::new(0),
        });

        // 3. Let writeAlgorithm be an action that runs writeEncodedData with this as
        //    parameter and frame as input, given frame.
        // 4. Set up transformer.[[writable]] with its writeAlgorithm set to writeAlgorithm
        //    and its highWaterMark set to Infinity.
        WritableStream::set_up(
            writable,
            cx,
            WriteAlgorithm::RTCRtpScriptTransformer(transformer),
            CloseAlgorithm::ReturnsResolvedUndefined,
            AbortAlgorithm::ReturnsResolvedUndefined,
            f64::INFINITY,
        );

        // 5. Return transformer.
        transformer
    }

    /// The writeAlgorithm of [[writable]], which runs writeEncodedData given the frame.
    pub(crate) fn write_algorithm(&self, cx: &BrandedCallContext<'_>, frame: Value) -> StoredPromise {
        // writeEncodedData step: hand the transformed frame to [[frameSource]] for
        // continued pipeline processing (decode, playback, or send-out for senders).
        if let Some(written_frames) = &*self.written_frames.borrow()
            && frame.is_object()
        {
            if let Some(audio_frame) = implementation_if_wrapper::<RTCEncodedAudioFrame>(frame.as_object()) {
                if let Some(audio) = &written_frames.audio {
                    let (packet, payload) = audio_frame.packet_and_payload();
                    audio.take_transformed_frame(written_frames.transform_id, &packet, &payload);
                }
            } else if let Some(video_frame) = implementation_if_wrapper::<RTCEncodedVideoFrame>(frame.as_object()) {
                let (packet, payload) = video_frame.packet_and_payload();
                written_frames.video.post(move |callback| {
                    // NB: The callback may be replaced while it runs.
                    let callback = callback.borrow().clone();
                    if let Some(callback) = callback {
                        callback(&packet, &payload);
                    }
                });
            }
        }
        StoredPromise::create_resolved(cx.vm(), self.realm, world::Value::UNDEFINED)
    }

    /// Has the audio frames that are written from here on go to the sink, on the worker's thread.
    pub(super) fn give_audio_to(&self, sink: Box<dyn TakeTransformedFrame>) {
        if let Some(written_frames) = &mut *self.written_frames.borrow_mut() {
            written_frames.audio = Some(sink);
        }
    }

    pub(super) fn set_written_frames(&self, written_frames: Option<WrittenFrames>) {
        self.written_frames.replace(written_frames);
    }

    /// The realm of the transformer, in which the frames that enter its script transform are created.
    pub(crate) fn realm(&self) -> Gc<Realm> {
        self.realm
    }

    /// Enqueues a frame from [[frameSource]], whose wrapper is created in the realm of the transformer, into
    /// [[readable]]. The frame is lost if that throws.
    pub(super) fn enqueue_encoded_frame<T: Interface>(&self, vm: &Vm, frame: Ref<T>) {
        let wrapper = with_call_context(vm, self.realm, |cx| wrap(cx, frame));
        let _ = self.enqueue_frame(vm, Value::from_object(wrapper));
    }

    /// Enqueues a frame from [[frameSource]] into [[readable]].
    fn enqueue_frame(&self, vm: &Vm, frame: Value) -> WebIdlResult<()> {
        if !self.readable.is_readable() {
            return Ok(());
        }
        // Bound unread frames to ten (200 ms of audio at 20 ms per packet) to avoid a backlog.
        // Consumers already handle missing frames because the transform script may drop them.
        // NB: The readable side of a TransformStream has a highWaterMark of 0, so its desired size is minus its queue size.
        if let Some(ReadableStreamController::ReadableStreamDefaultController(controller)) = self.readable.controller()
            && readable_stream_default_controller_get_desired_size(controller).is_some_and(|size| size <= -10.0)
        {
            return Ok(());
        }
        self.last_received_frame_counter
            .set(self.last_received_frame_counter.get() + 1);
        TransformStream::enqueue(self.readable_source, vm, frame)?;
        self.last_enqueued_frame_counter
            .set(self.last_enqueued_frame_counter.get() + 1);
        Ok(())
    }

    pub(crate) fn readable(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<ReadableStream>> {
        Ok(self.readable)
    }

    pub(crate) fn writable(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<WritableStream>> {
        Ok(self.writable)
    }

    pub(crate) fn options<'w>(&self, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Value<'w>> {
        Ok(self.options.load(cx))
    }
}
