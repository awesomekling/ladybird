/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCRtpReceiver, https://w3c.github.io/webrtc-pc/#rtcrtpreceiver-interface

use core::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, MarkedVec, RecordedCell, Trace, Vm};
use libwebcommon_rust::high_resolution_time::clocks::coarsen_time;

use super::frame_source_log::{DeliveredSource, DeliveredSources, FrameSourceLog};
use super::incoming_audio::{IncomingAudio, route_incoming_audio};
use super::rtc_rtp_capabilities::capabilities_for_receiving;
use super::rtc_rtp_script_transform::{RTCRtpReceiverTransform, RTCRtpScriptTransform};
use super::rtc_rtp_sender::RTCRtpCapabilities;
use crate::bindings::WebIdlResult;
use crate::bindings::environment_settings_object::relevant_settings_object;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::promise::{TaskId, currently_running_task};
use crate::bindings::world::BrandedCallContext;
use crate::media_capture::encoded_video::EncodedVideoSource;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrack, MediaStreamTrackKind};
use crate::navigation_timing::performance_timing::estimated_monotonic_time_of_the_unix_epoch;

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpcontributingsource
pub(crate) struct RTCRtpContributingSource {
    pub(crate) audio_level: Option<f64>,
    pub(crate) rtp_timestamp: u32,
    pub(crate) source: u32,
    pub(crate) timestamp: f64,
}

// https://w3c.github.io/webrtc-pc/#dom-rtcrtpsynchronizationsource
pub(crate) struct RTCRtpSynchronizationSource {
    pub(crate) parent: RTCRtpContributingSource,
}

fn to_dictionaries(sources: &[DeliveredSource], cx: &BrandedCallContext<'_>) -> Vec<RTCRtpContributingSource> {
    let settings_object = relevant_settings_object(cx.realm().global_object());
    let time_origin = settings_object.time_origin();
    let time_origin_timestamp = time_origin - estimated_monotonic_time_of_the_unix_epoch();
    let cross_origin_isolated_capability = settings_object.cross_origin_isolated_capability();
    sources
        .iter()
        .map(|source| RTCRtpContributingSource {
            audio_level: source.audio_level,
            rtp_timestamp: source.rtp_timestamp,
            source: source.id,
            timestamp: time_origin_timestamp
                + (coarsen_time(source.delivered_at, cross_origin_isolated_capability) - time_origin),
        })
        .collect()
}

// https://w3c.github.io/webrtc-pc/#rtcrtpreceiver-interface
#[derive(Trace)]
pub(crate) struct RTCRtpReceiver {
    #[gc(untraced)]
    frame_source_log: Arc<FrameSourceLog>,
    #[gc(untraced)]
    sources_at_last_query: RefCell<DeliveredSources>,
    /// The task that last asked for the sources, for the rest of which they stay the same.
    #[gc(untraced)]
    last_query_task: Cell<Option<TaskId>>,

    // [[ReceiverTrack]]
    track: AnyMediaStreamTrack,

    transform: RecordedCell<Option<RTCRtpReceiverTransform>>,

    // [[AssociatedRemoteMediaStreams]]
    associated_remote_streams: GcRefCell<Vec<Ref<MediaStream>>>,

    /// What the receiver receives video from, which its track and that track's clones share. It goes on giving the
    /// clones frames once the receiver's own track is stopped.
    #[gc(untraced)]
    encoded_video_source: RefCell<Option<Rc<EncodedVideoSource>>>,

    /// What takes the audio that an audio receiver receives to its track.
    #[gc(untraced)]
    incoming_audio: Option<Arc<IncomingAudio>>,
}

impl Wrappable for RTCRtpReceiver {}

impl RTCRtpReceiver {
    pub(super) fn create(vm: &Vm, kind: MediaStreamTrackKind) -> Ref<Self> {
        let track = MediaStreamTrack::create(vm, kind, Utf16String::default(), false);
        let frame_source_log = Arc::<FrameSourceLog>::default();
        let incoming_audio = (kind == MediaStreamTrackKind::Audio)
            .then(|| IncomingAudio::create(Arc::clone(track.audio_fanout()), Arc::clone(&frame_source_log)));
        allocate(vm, |_| Self {
            frame_source_log,
            sources_at_last_query: RefCell::default(),
            last_query_task: Cell::new(None),
            track: AnyMediaStreamTrack::MediaStreamTrack(track),
            transform: RecordedCell::new(None),
            associated_remote_streams: GcRefCell::default(),
            encoded_video_source: RefCell::new(None),
            incoming_audio,
        })
    }

    pub(super) fn associated_remote_streams<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, Ref<MediaStream>> {
        let streams = MarkedVec::new(vm);
        streams.extend_from_slice(&self.associated_remote_streams.borrow());
        streams
    }

    pub(super) fn set_associated_remote_streams(&self, vm: &Vm, streams: &[Ref<MediaStream>]) {
        let mut associated_remote_streams = self.associated_remote_streams.borrow_mut(vm);
        associated_remote_streams.clear();
        associated_remote_streams.extend_from_slice(streams);
    }

    pub(super) fn track_value(&self) -> AnyMediaStreamTrack {
        self.track
    }

    fn update_sources(&self, cx: &BrandedCallContext<'_>) {
        let task = currently_running_task(cx.realm());
        if task.is_some() && self.last_query_task.get() == task {
            return;
        }
        self.last_query_task.set(task);
        self.sources_at_last_query
            .replace(self.frame_source_log.recently_delivered_sources());
    }

    pub(super) fn frame_source_log(&self) -> &FrameSourceLog {
        &self.frame_source_log
    }

    pub(super) fn encoded_video_source(&self) -> Option<Rc<EncodedVideoSource>> {
        self.encoded_video_source.borrow().clone()
    }

    pub(super) fn set_encoded_video_source(&self, source: Rc<EncodedVideoSource>) {
        self.encoded_video_source.replace(Some(source));
    }

    /// Has the receiver take the audio of the source to its track, if it is an audio receiver.
    pub(super) fn route_incoming_audio(&self, pc_id: u64, source_id: u64) {
        if let Some(incoming_audio) = &self.incoming_audio {
            route_incoming_audio(pc_id, source_id, incoming_audio);
        }
    }

    pub(super) fn has_transform(&self) -> bool {
        self.transform.get().is_some()
    }

    /// The transform if it is an RTCRtpScriptTransform.
    pub(super) fn script_transform(&self) -> Option<Ref<RTCRtpScriptTransform>> {
        match self.transform.get() {
            Some(RTCRtpReceiverTransform::RTCRtpScriptTransform(transform)) => Some(transform),
            Some(RTCRtpReceiverTransform::RTCSFrameReceiverTransform(_)) | None => None,
        }
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-track
    pub(crate) fn track(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<AnyMediaStreamTrack> {
        Ok(self.track)
    }

    /// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpreceiver-transform
    pub(crate) fn transform(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<RTCRtpReceiverTransform>> {
        Ok(self.transform.get())
    }

    /// https://w3c.github.io/webrtc-encoded-transform/#dom-rtcrtpreceiver-transform
    pub(crate) fn set_transform(
        this: &Ref<Self>,
        _: &BrandedCallContext<'_>,
        value: Option<RTCRtpReceiverTransform>,
    ) -> WebIdlResult<()> {
        if let Some(RTCRtpReceiverTransform::RTCRtpScriptTransform(new_script_transform)) = value {
            new_script_transform.take_owner()?;
        }
        if let Some(old_script_transform) = this.script_transform() {
            old_script_transform.detach();
        }
        this.transform.set(value);
        if let Some(incoming_audio) = &this.incoming_audio {
            incoming_audio.set_route_for_transform(value.is_some(), this.script_transform());
        }
        Ok(())
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getcapabilities
    pub(crate) fn get_capabilities(
        _: &BrandedCallContext<'_>,
        kind: Utf16String,
    ) -> WebIdlResult<Option<RTCRtpCapabilities>> {
        Ok(capabilities_for_receiving(&kind))
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getcontributingsources
    pub(crate) fn get_contributing_sources(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<RTCRtpContributingSource>> {
        self.update_sources(cx);
        Ok(to_dictionaries(&self.sources_at_last_query.borrow().contributing, cx))
    }

    /// https://w3c.github.io/webrtc-pc/#dom-rtcrtpreceiver-getsynchronizationsources
    pub(crate) fn get_synchronization_sources(
        &self,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Vec<RTCRtpSynchronizationSource>> {
        self.update_sources(cx);
        let sources = to_dictionaries(&self.sources_at_last_query.borrow().synchronization, cx);
        Ok(sources
            .into_iter()
            .map(|parent| RTCRtpSynchronizationSource { parent })
            .collect())
    }
}
