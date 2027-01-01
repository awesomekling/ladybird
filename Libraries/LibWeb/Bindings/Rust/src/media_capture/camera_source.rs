/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A camera, as the source of the tracks getUserMedia() makes for it and of their clones.
//! https://w3c.github.io/mediacapture-main/#track-source

use core::cell::RefCell;
use std::rc::{Rc, Weak};

use libmedia_rust::gfx::IntSize;
use libmediaclient_rust::remote_live_picture_source::RemoteLivePictureSource;

use super::camera_server::CameraStream;
use super::video_picture_source::{PictureProducer, VideoPictureSource};
use crate::ipc_types::Camera_StreamRequest as StreamRequest;

/// The CameraServer has the camera open for as long as one of the tracks is live.
struct CameraSource {
    video_source: Weak<VideoPictureSource>,
    picture_size: IntSize,
    stream: RefCell<Option<CameraStream>>,
}

/// The source of the pictures of an open camera.
pub(super) fn camera_video_source(stream: CameraStream, settings: &StreamRequest) -> Rc<VideoPictureSource> {
    VideoPictureSource::new(|video_source| {
        // NB: The CameraServer gives no picture beyond the limits of a video frame, which fit an int.
        let picture_size = IntSize::new(settings.width.cast_signed(), settings.height.cast_signed());
        Rc::new_cyclic(|source: &Weak<CameraSource>| {
            let source = source.clone();
            stream.set_on_gone(move || {
                if let Some(source) = source.upgrade() {
                    source.camera_is_gone();
                }
            });
            CameraSource {
                video_source: video_source.clone(),
                picture_size,
                stream: RefCell::new(Some(stream)),
            }
        })
    })
}

impl CameraSource {
    // FIXME: Open the camera again when only its server is gone, as the microphone's tracks do.
    fn camera_is_gone(&self) {
        self.stream.take();
        if let Some(video_source) = self.video_source.upgrade() {
            video_source.end_tracks_for_lost_source();
        }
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
            Ok(reader) => stream.attach_reader(reader),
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
