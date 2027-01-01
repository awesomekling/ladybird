/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CanvasCaptureMediaStreamTrack, https://w3c.github.io/mediacapture-fromelement/#the-canvascapturemediastreamtrack

use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::Rc;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use super::canvas_capture_source::CanvasCaptureSource;
use super::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrack, MediaStreamTrackKind};
use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};
use crate::bindings::world::BrandedCallContext;

// https://w3c.github.io/mediacapture-fromelement/#the-canvascapturemediastreamtrack
#[derive(Trace)]
#[repr(C)]
pub(crate) struct CanvasCaptureMediaStreamTrack {
    track: MediaStreamTrack,
    canvas: DomNode,
    /// What captures the canvas for the track and its clones.
    #[gc(untraced)]
    capture: Rc<CanvasCaptureSource>,
}

inherits!(CanvasCaptureMediaStreamTrack, MediaStreamTrack, track);

impl Wrappable for CanvasCaptureMediaStreamTrack {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.track.cpp_parent()
    }

    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        object.leave_video_source();
    }
}

impl CanvasCaptureMediaStreamTrack {
    /// A track that captures the canvas as it changes.
    /// https://w3c.github.io/mediacapture-fromelement/#dom-htmlcanvaselement-capturestream
    pub(crate) fn capture(vm: &Vm, canvas: DomNode, frame_request_rate: Option<f64>) -> Ref<Self> {
        let (video_source, capture) = CanvasCaptureSource::create(vm, &canvas, frame_request_rate);
        let track = allocate(vm, |_| Self {
            track: MediaStreamTrack::new(MediaStreamTrackKind::Video, Utf16String::default(), false),
            canvas,
            capture,
        });
        AnyMediaStreamTrack::CanvasCaptureMediaStreamTrack(track).initialize();
        track.set_video_picture_source(video_source);
        track
    }

    pub(crate) fn capture_source(&self) -> &Rc<CanvasCaptureSource> {
        &self.capture
    }

    /// A track of the same capture, for the clone of this one.
    pub(super) fn create_clone(&self, vm: &Vm, label: Utf16String, muted: bool) -> Ref<Self> {
        let track = allocate(vm, |_| Self {
            track: MediaStreamTrack::new(MediaStreamTrackKind::Video, label, muted),
            canvas: self.canvas,
            capture: Rc::clone(&self.capture),
        });
        AnyMediaStreamTrack::CanvasCaptureMediaStreamTrack(track).initialize();
        track
    }

    pub(super) fn canvas_value(&self) -> DomNode {
        self.canvas
    }

    /// https://w3c.github.io/mediacapture-fromelement/#dom-canvascapturemediastreamtrack-canvas
    pub(crate) fn canvas(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<DomNode> {
        Ok(self.canvas)
    }

    /// https://w3c.github.io/mediacapture-fromelement/#dom-canvascapturemediastreamtrack-requestframe
    pub(crate) fn request_frame(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // Applications that depend on tight control over the rendering of content to the media stream can use this
        // method to control when frames from the canvas are captured.
        if self.track.is_live() {
            self.capture.request_frame();
        }
        Ok(())
    }
}
