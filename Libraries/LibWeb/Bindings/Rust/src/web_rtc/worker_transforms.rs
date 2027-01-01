/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The script transforms of a dedicated worker: how other threads reach the worker, and its transformer of each transform.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;

use libcore_rust::core_event_loop::FfiEventLoopTask;
use libjs_rust::api::{GcRefCell, Trace, Vm};

use super::rtc_encoded_audio_frame::{RTCEncodedAudioFramePacket, create_frame as create_audio_frame};
use super::rtc_encoded_video_frame::{RTCEncodedVideoFramePacket, create_frame as create_video_frame};
use super::rtc_rtp_script_transformer::{RTCRtpScriptTransformer, WrittenFrames};
use super::rtc_transform_event::queue_a_transform_event;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::global_object::dedicated_worker_global_scope_from_global_object;
use crate::bindings::interface::Ref;
use crate::bindings::world::with_call_context;
use crate::html::dedicated_worker_global_scope::DedicatedWorkerGlobalScopeRef;
use crate::html::structured_serialize::structured_deserialize_with_transfer;
use crate::html::structured_serialize::transfer_record::{PortMessage, TransferRecord};

unsafe extern "C" {
    /// A reference to the DedicatedWorkerThreadLink of the WorkerAgentParent, or null if its worker was terminated.
    fn web_worker_agent_dedicated_worker_thread_link(agent: *mut c_void) -> *mut c_void;
    fn web_dedicated_worker_thread_link_release(link: NonNull<c_void>);
    /// Runs the task on the worker's thread, in the execution context of its global scope, unless the worker is closed by
    /// then. If its script has not run yet, the task waits for that, or is dropped if it is not to wait.
    fn web_dedicated_worker_thread_link_post(link: NonNull<c_void>, task: FfiEventLoopTask, waits_for_script: bool);
}

/// A reference to an HTML::DedicatedWorkerThreadLink, which runs tasks on the thread of a worker.
pub(super) struct WorkerThreadLink(NonNull<c_void>);

// SAFETY: The reference count is atomic, and a link takes tasks from any thread.
unsafe impl Send for WorkerThreadLink {}

impl Drop for WorkerThreadLink {
    fn drop(&mut self) {
        // SAFETY: This gives up its reference.
        unsafe { web_dedicated_worker_thread_link_release(self.0) };
    }
}

/// A frame on its way to the script transform of a worker.
pub(super) enum EncodedFrame {
    Audio(RTCEncodedAudioFramePacket, Vec<u8>),
    Video(RTCEncodedVideoFramePacket, Vec<u8>),
}

impl WorkerThreadLink {
    /// The link of the WorkerAgentParent, or None if its worker was terminated.
    pub(super) fn of_agent(agent: &CppCell) -> Option<Self> {
        // SAFETY: The agent is live, and hands over the reference.
        NonNull::new(unsafe { web_worker_agent_dedicated_worker_thread_link(agent.as_ptr()) }).map(Self)
    }

    fn post(
        &self,
        waits_for_script: bool,
        steps: impl FnOnce(&'static Vm, DedicatedWorkerGlobalScopeRef) + Send + 'static,
    ) {
        let task: Box<dyn FnOnce() + Send> = Box::new(move || {
            let vm = Vm::of_this_thread();
            let realm = vm.current_realm().expect("the task runs in an execution context");
            let global_scope = dedicated_worker_global_scope_from_global_object(realm.global_object())
                .expect("the thread is that of a dedicated worker");
            steps(vm, global_scope);
        });
        // SAFETY: The link is live, and takes over the task.
        unsafe { web_dedicated_worker_thread_link_post(self.0, task.into(), waits_for_script) };
    }

    /// Runs the steps of the RTCRtpScriptTransform constructor that run in the worker, where the serialized options are
    /// those of the transform with the ID.
    pub(super) fn create_transformer(&self, transform_id: u64, options: PortMessage, written_frames: WrittenFrames) {
        self.post(true, move |vm, global_scope| {
            let realm = vm.current_realm().expect("the task runs in an execution context");
            let transformer = with_call_context(vm, realm, |cx| {
                // 8.1. Deserialize serializedOptions.
                let record = TransferRecord::from_port_message(vm, options);
                let options = structured_deserialize_with_transfer(cx, record).map(|record| record.deserialized);
                TransferRecord::discard(record);

                // 8.2. Create an RTCRtpScriptTransformer with the deserialized options.
                options
                    .ok()
                    .map(|options| RTCRtpScriptTransformer::create(cx, options, written_frames))
            });
            let Some(transformer) = transformer else {
                ak::dbgln!("The options of the script transform {transform_id} do not deserialize");
                return;
            };
            global_scope
                .script_transformers()
                .0
                .borrow_mut(vm)
                .insert(transform_id, transformer);

            // 8.3. Fire an event named rtctransform using RTCTransformEvent on the transformer's relevant global object.
            queue_a_transform_event(vm, global_scope.worker_global_scope(), transformer);
        });
    }

    /// Lets go of the transformer of the transform. The worker's script may hold on to it, but what it writes goes nowhere
    /// from then on.
    pub(super) fn release_transformer(&self, transform_id: u64) {
        self.post(true, move |vm, global_scope| {
            let transformer = global_scope
                .script_transformers()
                .0
                .borrow_mut(vm)
                .remove(&transform_id);
            if let Some(transformer) = transformer {
                transformer.set_written_frames(None);
            }
        });
    }

    /// Runs the steps with the transformer of the transform, if it has one.
    pub(super) fn with_transformer(
        &self,
        transform_id: u64,
        steps: impl FnOnce(Ref<RTCRtpScriptTransformer>) + Send + 'static,
    ) {
        self.post(true, move |_, global_scope| {
            if let Some(transformer) = global_scope.script_transformers().get(transform_id) {
                steps(transformer);
            }
        });
    }

    /// Enqueues the frame into the readable of the transformer of the transform, as it enters the script transform. A frame
    /// that comes before the worker's script has run is lost.
    pub(super) fn transform_frame(&self, transform_id: u64, frame: EncodedFrame) {
        self.post(false, move |vm, global_scope| {
            let Some(transformer) = global_scope.script_transformers().get(transform_id) else {
                return;
            };
            let realm = transformer.realm();
            match frame {
                EncodedFrame::Audio(packet, payload) => {
                    transformer.enqueue_encoded_frame(vm, create_audio_frame(vm, realm, &payload, &packet));
                }
                EncodedFrame::Video(packet, payload) => {
                    transformer.enqueue_encoded_frame(vm, create_video_frame(vm, realm, &payload, &packet));
                }
            }
        });
    }
}

/// The transformers of a worker, by the IDs of their transforms.
#[derive(Trace)]
pub(crate) struct ScriptTransformers(GcRefCell<HashMap<u64, Ref<RTCRtpScriptTransformer>>>);

impl ScriptTransformers {
    pub(crate) fn new() -> Self {
        Self(GcRefCell::new(HashMap::new()))
    }

    fn get(&self, transform_id: u64) -> Option<Ref<RTCRtpScriptTransformer>> {
        self.0.borrow().get(&transform_id).copied()
    }
}
