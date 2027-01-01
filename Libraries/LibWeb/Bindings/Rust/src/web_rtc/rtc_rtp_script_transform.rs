/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpScriptTransform, https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransform

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicU64, Ordering};
use std::rc::Rc;

use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libjs_rust::api::{MarkedVec, Trace, Value};

use super::rtc_encoded_video_frame::RTCEncodedVideoFramePacket;
use super::rtc_rtp_script_transformer::{FrameWrittenCallback, WrittenFrames};
use super::rtcs_frame_receiver_transform::RTCSFrameReceiverTransform;
use super::rtcs_frame_sender_transform::RTCSFrameSenderTransform;
use super::worker_transforms::{EncodedFrame, WorkerThreadLink};
use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::html::structured_serialize::structured_serialize_with_transfer;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::worker::Worker;

// https://w3c.github.io/webrtc-encoded-transform/#enumdef-rtcrtpscripttransformtype
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RTCRtpScriptTransformType {
    Sframe,
}

// https://w3c.github.io/webrtc-encoded-transform/#dictdef-workerandparameters
pub(crate) struct WorkerAndParameters {
    pub(crate) worker: Ref<Worker>,
    pub(crate) r#type: Option<RTCRtpScriptTransformType>,
}

// https://w3c.github.io/webrtc-encoded-transform/#typedefdef-workerorworkerandparameters
pub(crate) enum WorkerOrWorkerAndParameters {
    Worker(Ref<Worker>),
    WorkerAndParameters(WorkerAndParameters),
}

// https://w3c.github.io/webrtc-encoded-transform/#typedefdef-rtcrtpsendertransform
#[derive(Clone, Copy, Trace)]
pub(crate) enum RTCRtpSenderTransform {
    RTCSFrameSenderTransform(Ref<RTCSFrameSenderTransform>),
    RTCRtpScriptTransform(Ref<RTCRtpScriptTransform>),
}

// https://w3c.github.io/webrtc-encoded-transform/#typedefdef-rtcrtpreceivertransform
#[derive(Clone, Copy, Trace)]
pub(crate) enum RTCRtpReceiverTransform {
    RTCSFrameReceiverTransform(Ref<RTCSFrameReceiverTransform>),
    RTCRtpScriptTransform(Ref<RTCRtpScriptTransform>),
}

// https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransform
#[derive(Trace)]
pub(crate) struct RTCRtpScriptTransform {
    // [[worker]]
    worker: Ref<Worker>,

    // [[useSFrame]]
    #[gc(untraced)]
    #[cfg_attr(
        web_idl_bindings,
        expect(dead_code, reason = "the transformer does not support SFrame yet")
    )]
    use_sframe: bool,

    #[gc(untraced)]
    transform_id: u64,
    #[gc(untraced)]
    has_owner: Cell<bool>,
    #[gc(untraced)]
    detached: Cell<bool>,
    #[gc(untraced)]
    on_frame_written: Rc<RefCell<Option<FrameWrittenCallback>>>,
}

impl Wrappable for RTCRtpScriptTransform {}

impl RTCRtpScriptTransform {
    /// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpscripttransform-rtcrtpscripttransform
    pub(crate) fn construct<'w>(
        cx: &mut BrandedCallContext<'w>,
        worker_or_worker_and_parameters: WorkerOrWorkerAndParameters,
        options: Option<world::Value<'w>>,
        transfer: Option<MarkedVec<'_, StoredValue>>,
    ) -> WebIdlResult<Ref<Self>> {
        static NEXT_TRANSFORM_ID: AtomicU64 = AtomicU64::new(1);

        // 1. Let worker be undefined.
        // 2. Let useSFrame be undefined.
        let (worker, use_sframe) = match worker_or_worker_and_parameters {
            // 3. If workerOrWorkerAndParameters is a Worker object, set worker to workerOrWorkerAndParameters and useSFrame
            //    to false.
            WorkerOrWorkerAndParameters::Worker(worker) => (worker, false),

            // 4. Otherwise, run the following substeps:
            //    4.1. Set worker to workerOrWorkerAndParameters["worker"].
            //    4.2. Set useSFrame to true if workerOrWorkerAndParameters["type"] is "sframe" and false otherwise.
            WorkerOrWorkerAndParameters::WorkerAndParameters(parameters) => (
                parameters.worker,
                parameters.r#type == Some(RTCRtpScriptTransformType::Sframe),
            ),
        };

        // NB: Steps 5 and 6 initialize the internal slots of the new object, which is created below.

        // 7. Let serializedOptions be the result of StructuredSerializeWithTransfer(options, transfer).
        let options = options.map_or(Value::UNDEFINED, world::Value::raw);
        let serialized_options = match transfer {
            Some(transfer) => structured_serialize_with_transfer(cx, options, &transfer.values())?,
            None => structured_serialize_with_transfer(cx, options, &[] as &[StoredValue])?,
        };
        let serialized_options = TransferRecord::into_port_message(serialized_options, cx.vm());

        let transform = allocate(cx.vm(), |_| Self {
            // 5. Initialize this's internal slot as follows: [[worker]] worker
            worker,

            // 6. Initialize this.[[useSFrame]] to useSFrame.
            use_sframe,

            transform_id: NEXT_TRANSFORM_ID.fetch_add(1, Ordering::Relaxed),
            has_owner: Cell::new(false),
            detached: Cell::new(false),
            on_frame_written: Rc::new(RefCell::new(None)),
        });

        // 8. Queue a global task on the DOM manipulation task source with worker's WorkerGlobalScope to:
        //    8.1. Deserialize serializedOptions.
        //    8.2. Create an RTCRtpScriptTransformer with the deserialized options.
        //    8.3. Fire an event named rtctransform using RTCTransformEvent on the transformer's
        //         relevant global object.
        // NB: The worker's thread gets serializedOptions verbatim, and runs steps 8.1 to 8.3 in the worker's realm.
        if let Some(link) = transform.worker_thread_link() {
            let written_frames = WrittenFrames {
                transform_id: transform.transform_id,
                video: LoopBoundWeak::new(CoreEventLoop::current(), Rc::downgrade(&transform.on_frame_written)),
                audio: None,
            };
            link.create_transformer(transform.transform_id, serialized_options, written_frames);
        }

        Ok(transform)
    }

    /// Takes the transform for the sender or receiver that it is being set on.
    pub(super) fn take_owner(&self) -> WebIdlResult<()> {
        // NB: A script transform belongs to the first sender or receiver it's set on, even once it's replaced there.
        if self.has_owner.replace(true) {
            return Err(Exception::dom("InvalidStateError", "The transform is already in use"));
        }
        Ok(())
    }

    /// Releases the transformer in the worker once the transform is no longer attached to a sender or receiver.
    pub(super) fn detach(&self) {
        if let Some(link) = self.worker_thread_link() {
            link.release_transformer(self.transform_id);
        }
        self.detached.set(true);
        self.on_frame_written.replace(None);
    }

    /// Sends the frame to the worker. What the worker writes goes to the callback for written frames.
    pub(super) fn enqueue_video_frame(&self, packet: &RTCEncodedVideoFramePacket, payload: &[u8]) {
        if let Some(link) = self.worker_thread_link() {
            link.transform_frame(self.transform_id, EncodedFrame::Video(*packet, payload.to_vec()));
        }
    }

    pub(super) fn has_frame_written_callback(&self) -> bool {
        self.on_frame_written.borrow().is_some()
    }

    pub(super) fn set_on_frame_written(&self, callback: FrameWrittenCallback) {
        self.on_frame_written.replace(Some(callback));
    }

    /// The ID under which the worker knows the transformer of the transform.
    pub(super) fn id(&self) -> u64 {
        self.transform_id
    }

    /// What reaches the worker from any thread, or None if it was terminated or the transform was detached.
    pub(super) fn worker_thread_link(&self) -> Option<WorkerThreadLink> {
        let agent = self.worker.agent().filter(|_| !self.detached.get())?;
        WorkerThreadLink::of_agent(&agent)
    }
}
