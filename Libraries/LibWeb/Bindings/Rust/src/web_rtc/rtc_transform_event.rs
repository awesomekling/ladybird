/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCTransformEvent, https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};
use crate::html::worker_global_scope::WorkerGlobalScopeRef;
use crate::web_rtc::rtc_rtp_script_transformer::RTCRtpScriptTransformer;

// https://w3c.github.io/webrtc-encoded-transform/#rtctransformevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCTransformEvent {
    event: Event,
    transformer: Ref<RTCRtpScriptTransformer>,
}

inherits_event!(RTCTransformEvent, Event, event);

impl Wrappable for RTCTransformEvent {}

impl RTCTransformEvent {
    // https://w3c.github.io/webrtc-encoded-transform/#dom-rtctransformevent-transformer
    pub(crate) fn transformer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCRtpScriptTransformer>> {
        Ok(self.transformer)
    }
}

/// Queues a global task on the DOM manipulation task source to fire an event named rtctransform at the global scope,
/// using RTCTransformEvent, with its transformer attribute set to the transformer.
pub(super) fn queue_a_transform_event(
    vm: &Vm,
    global_scope: WorkerGlobalScopeRef,
    transformer: Ref<RTCRtpScriptTransformer>,
) {
    let global = global_scope.relevant_settings_object().global_object();
    let captures = (global_scope.event_target().clone(), transformer);
    queue_a_global_task(
        vm,
        global,
        TaskSource::DOMManipulation,
        captures,
        |vm, (global_scope, transformer)| {
            let event =
                Event::new::<RTCTransformEvent>(&Utf16String::from_ascii(b"rtctransform"), &EventInit::default());
            global_scope.dispatch_event(allocate(vm, |_| RTCTransformEvent { event, transformer }));
        },
    );
}
