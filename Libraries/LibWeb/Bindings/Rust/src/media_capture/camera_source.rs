/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A camera, as the source of the tracks getUserMedia() makes for it and of their clones.
//! https://w3c.github.io/mediacapture-main/#track-source

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::rc::{Rc, Weak};

use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};
use libmedia_rust::gfx::IntSize;
use libmediaclient_rust::remote_live_picture_source::RemoteLivePictureSource;

use super::media_devices::StreamRequest;
use super::video_picture_source::{PictureProducer, VideoPictureSource};

unsafe extern "C" {
    /// Has the callback called once the camera or its server is gone, for as long as the stream is held.
    #[expect(improper_ctypes, reason = "C++ holds the source opaque, by pointer")]
    fn web_camera_stream_set_on_gone(
        stream: NonNull<c_void>,
        source: *const CameraSource,
        on_gone: unsafe extern "C" fn(*const CameraSource),
    );
    /// Takes over the handle.
    fn web_camera_stream_attach_reader(stream: NonNull<c_void>, reader: FfiTransportHandle);
    fn web_camera_stream_release(stream: NonNull<c_void>);
}

/// A reference to a Camera::CaptureStream, which has the CameraServer keep the camera open.
pub(super) struct CameraStream(NonNull<c_void>);

impl CameraStream {
    /// # Safety
    ///
    /// The caller must hand over a reference to a Camera::CaptureStream.
    pub(super) unsafe fn from_raw(stream: NonNull<c_void>) -> Self {
        Self(stream)
    }
}

impl Drop for CameraStream {
    fn drop(&mut self) {
        // SAFETY: This gives up its reference to the stream.
        unsafe { web_camera_stream_release(self.0) };
    }
}

/// The CameraServer has the camera open for as long as one of the tracks is live.
struct CameraSource {
    video_source: Weak<VideoPictureSource>,
    picture_size: IntSize,
    stream: RefCell<Option<CameraStream>>,
}

/// The source of the pictures of an open camera.
pub(super) fn camera_video_source(stream: CameraStream, settings: StreamRequest) -> Rc<VideoPictureSource> {
    VideoPictureSource::new(|video_source| {
        let raw_stream = stream.0;
        let source = Rc::new(CameraSource {
            video_source: video_source.clone(),
            // NB: The CameraServer gives no picture beyond the limits of a video frame, which fit an int.
            picture_size: IntSize::new(settings.width.cast_signed(), settings.height.cast_signed()),
            stream: RefCell::new(Some(stream)),
        });
        // SAFETY: The source holds the stream, and lets go of it before it goes away itself.
        unsafe { web_camera_stream_set_on_gone(raw_stream, Rc::as_ptr(&source), on_camera_gone) };
        source
    })
}

// FIXME: Open the camera again when only its server is gone, as the microphone's tracks do.
unsafe extern "C" fn on_camera_gone(source: *const CameraSource) {
    // SAFETY: The source is live while it holds the stream, which calls this.
    let source = unsafe { &*source };
    // NB: Ending the tracks can be the last thing that kept the source.
    let video_source = source.video_source.upgrade();
    source.stream.take();
    if let Some(video_source) = video_source {
        video_source.end_tracks_for_lost_source();
    }
}

impl PictureProducer for CameraSource {
    fn picture_size(&self) -> Option<IntSize> {
        self.stream.borrow().is_some().then_some(self.picture_size)
    }

    fn give_pictures_to(&self, remote_source: &RemoteLivePictureSource) {
        let stream = self.stream.borrow();
        let Some(stream) = &*stream else { return };
        match remote_source.create_feed() {
            Ok(reader) => with_transport_handle_for_cpp(reader.into(), |reader| {
                // SAFETY: The stream is live, and C++ takes over the handle.
                unsafe { web_camera_stream_attach_reader(stream.0, reader) };
            }),
            Err(error) => {
                ak::dbgln!("CameraSource: Unable to connect the camera to the media server: {error}");
            }
        }
    }

    // Nothing looks through the camera any more, so the server closes it, and the Browser's indicator goes out.
    fn stop(&self) {
        self.stream.take();
    }
}
