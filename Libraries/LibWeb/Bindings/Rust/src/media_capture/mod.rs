/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Media Capture and Streams, https://w3c.github.io/mediacapture-main/

pub(crate) mod audio_devices;
pub(crate) mod camera_server;
mod camera_source;
pub(crate) mod canvas_capture_media_stream_track;
pub(crate) mod canvas_capture_source;
mod device_watch;
mod display_capture_source;
pub(crate) mod display_media_stream_options;
pub(crate) mod encoded_video;
pub(crate) mod media_device_info;
pub(crate) mod media_devices;
pub(crate) mod media_stream;
pub(crate) mod media_stream_constraints;
pub(crate) mod media_stream_track;
pub(crate) mod media_stream_track_event;
pub(crate) mod track_audio;
pub(crate) mod track_video;
pub(crate) mod video_picture_source;
