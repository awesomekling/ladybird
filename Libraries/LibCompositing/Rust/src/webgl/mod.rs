/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The WebGL command stream that WebContent records and the Compositor replays, as Libraries/LibCompositing/WebGL/
//! GLFunctions.json defines it.

use libipc_rust::wire::{Decode, Encode};

use crate::display_list::commands::{CanvasId, ImageFrameResourceId, VideoSinkHandle};

pub mod texture_upload;
pub mod vocabulary;
pub mod wire;

/// What an upload of an image to a texture takes the pixels of: an image frame that WebContent registered, a frame of a
/// video that the Compositor holds for it, or the canvas of a 2D context, as its commands so far have drawn it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub enum ImageSource {
    RegisteredImageFrame(ImageFrameResourceId),
    HeldVideoFrame {
        sink_handle: VideoSinkHandle,
        generation: u64,
    },
    Canvas2D(CanvasId),
}

/// The `u64` that the replayer stores the sequence number of the last executed flush in is at the start of the shared
/// command buffer, before the region of records.
pub const SHARED_DATA_REGION_OFFSET: usize = 128;
/// Where in the shared command buffer the replayer stores how many of the frames that the context presented are done:
/// a `u64`, after the sequence number of the last executed flush.
pub const DONE_FRAME_COUNT_OFFSET: usize = 8;
const _: () = assert!(DONE_FRAME_COUNT_OFFSET + size_of::<u64>() <= SHARED_DATA_REGION_OFFSET);
/// How many frames of a context can be presented and not done yet. A frame is done once its commands ran on the GPU.
/// One more lets a page draw its next frame while the GPU still draws the one before.
pub const MAX_FRAMES_IN_FLIGHT: u64 = 2;
pub const DEFAULT_SHARED_DATA_REGION_CAPACITY: usize = 32 * 1024 * 1024;
