/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpScriptTransform, https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransform
//!
//! NB: C++ passes the frames to the worker and back, see WebRTC/RTCRtpScriptTransform.cpp.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, Ordering};
use std::rc::Rc;

use libjs_rust::api::{MarkedVec, Trace, Value};

use super::rtc_encoded_video_frame::RTCEncodedVideoFramePacket;
use super::rtcs_frame_receiver_transform::RTCSFrameReceiverTransform;
use super::rtcs_frame_sender_transform::RTCSFrameSenderTransform;
use super::transformed_audio::WorkerThreadLink;
use crate::bindings::Exception;
use crate::bindings::WebIdlResult;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::{self, BrandedCallContext, StoredValue};
use crate::html::structured_serialize::structured_serialize_with_transfer;
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::html::worker::Worker;

unsafe extern "C" {
    /// A reference to the DedicatedWorkerThreadLink of the WorkerAgentParent, or null if its worker was terminated.
    fn web_rtc_rtp_script_transform_worker_thread_link(agent: *mut c_void) -> *mut c_void;
    /// Creates the transformer of the transform in the worker that the WorkerAgentParent runs. Takes over the
    /// serialized options.
    fn web_rtc_rtp_script_transform_init(agent: *mut c_void, transform_id: u64, serialized_options: *mut c_void);
    /// Releases the transformer of the transform in the worker that the WorkerAgentParent runs.
    fn web_rtc_rtp_script_transform_teardown(agent: *mut c_void, transform_id: u64);
    /// Has web_rust_rtc_rtp_script_transform_frame_written() called with each video frame that the worker writes, for as
    /// long as the transform lives.
    fn web_rtc_rtp_script_transform_take_written_frames(agent: *mut c_void, transform_id: u64, transform: *mut c_void);
    /// Copies the payload.
    fn web_rtc_rtp_script_transform_enqueue_video_frame(
        agent: *mut c_void,
        transform_id: u64,
        packet: &RTCEncodedVideoFramePacket,
        payload: ak::Span<'_, u8>,
    );
}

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

/// Is given each video frame that the worker writes.
type FrameWrittenCallback = Rc<dyn Fn(&RTCEncodedVideoFramePacket, &[u8])>;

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
    /// Whether the agent of the worker was told where the frames that the worker writes go.
    #[gc(untraced)]
    callback_registered: Cell<bool>,
    #[gc(untraced)]
    has_owner: Cell<bool>,
    #[gc(untraced)]
    detached: Cell<bool>,
    #[gc(untraced)]
    on_frame_written: RefCell<Option<FrameWrittenCallback>>,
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
        let serialized_options = TransferRecord::into_cpp(serialized_options, cx.vm());

        let transform = allocate(cx.vm(), |_| Self {
            // 5. Initialize this's internal slot as follows: [[worker]] worker
            worker,

            // 6. Initialize this.[[useSFrame]] to useSFrame.
            use_sframe,

            transform_id: NEXT_TRANSFORM_ID.fetch_add(1, Ordering::Relaxed),
            callback_registered: Cell::new(false),
            has_owner: Cell::new(false),
            detached: Cell::new(false),
            on_frame_written: RefCell::new(None),
        });

        // 8. Queue a global task on the DOM manipulation task source with worker's WorkerGlobalScope to:
        //    8.1. Deserialize serializedOptions.
        //    8.2. Create an RTCRtpScriptTransformer with the deserialized options.
        //    8.3. Fire an event named rtctransform using RTCTransformEvent on the transformer's
        //         relevant global object.
        // NB: The worker's thread gets serializedOptions verbatim, and runs steps 8.1 to 8.3 in the worker's realm.
        if let Some(agent) = worker.agent() {
            // SAFETY: The agent is live, and C++ takes over the record.
            unsafe {
                web_rtc_rtp_script_transform_init(
                    agent.as_ptr(),
                    transform.transform_id,
                    serialized_options.into_raw(),
                );
            }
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
        if self.detached.replace(true) {
            return;
        }
        self.on_frame_written.replace(None);
        if let Some(agent) = self.worker.agent() {
            // SAFETY: The agent is live.
            unsafe { web_rtc_rtp_script_transform_teardown(agent.as_ptr(), self.transform_id) };
        }
    }

    /// Sends the frame to the worker. What the worker writes goes to the callback for written frames.
    pub(super) fn enqueue_video_frame(this: Ref<Self>, packet: &RTCEncodedVideoFramePacket, payload: &[u8]) {
        let Some(agent) = this.agent_unless_detached() else {
            return;
        };
        if !this.callback_registered.replace(true) {
            // SAFETY: The agent and the transform are live, and C++ refers to the transform weakly.
            unsafe {
                web_rtc_rtp_script_transform_take_written_frames(
                    agent.as_ptr(),
                    this.transform_id,
                    cell_into_abi(this),
                );
            }
        }
        // SAFETY: The agent is live, and the packet and the payload are lent for the call.
        unsafe {
            web_rtc_rtp_script_transform_enqueue_video_frame(
                agent.as_ptr(),
                this.transform_id,
                packet,
                ak::Span::new(payload),
            );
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

    /// What frames go to the worker through from any thread, or None if it was terminated or the transform was detached.
    pub(super) fn worker_thread_link(&self) -> Option<WorkerThreadLink> {
        let agent = self.agent_unless_detached()?;
        // SAFETY: The agent is live.
        let link = NonNull::new(unsafe { web_rtc_rtp_script_transform_worker_thread_link(agent.as_ptr()) })?;
        // SAFETY: LibWeb hands over the reference.
        Some(unsafe { WorkerThreadLink::from_raw(link) })
    }

    fn agent_unless_detached(&self) -> Option<CppCell> {
        self.worker.agent().filter(|_| !self.detached.get())
    }
}

/// Gives a video frame that the worker wrote to what takes them.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_rtc_rtp_script_transform_frame_written(
    transform: &InterfaceCell,
    packet: &RTCEncodedVideoFramePacket,
    payload: ak::Span<'_, u8>,
) {
    // NB: The callback may be replaced while it runs.
    let callback = transform
        .implementation::<RTCRtpScriptTransform>()
        .on_frame_written
        .borrow()
        .clone();
    if let Some(callback) = callback {
        callback(packet, payload.as_slice());
    }
}
