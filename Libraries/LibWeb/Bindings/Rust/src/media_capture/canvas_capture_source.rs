/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What one call to captureStream() captures: the bitmap of a canvas, as it changes.
//! https://w3c.github.io/mediacapture-fromelement/#html-canvas-element-media-capture-extensions

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicU64, Ordering};
use std::rc::{Rc, Weak};

use libcompositing_rust::display_list::commands::{CanvasId, ImageFrameResourceId};
use libcompositing_rust::ipc_types::compositor_web_content_server::messages::{
    AttachCanvasCaptureReader, CaptureCanvas, CaptureImageFrame, StopCanvasCapture,
};
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{Trace, Vm};
use libmedia_rust::gfx::IntSize;
use libmedia_rust::limits::video_frame_exceeds_limits;
use libmediaclient_rust::remote_live_picture_source::RemoteLivePictureSource;
use libweb_rust::compositor::connection::CompositorConnection;
use libweb_rust::dom::bindings::{CanvasCapture, CanvasContextMode};

use super::video_picture_source::{PictureProducer, VideoPictureSource};
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{realm_of_node_document, with_temporary_execution_context};
use crate::bindings::promise::run_upon_reaching_step_1;
use crate::html::canvas_bitmap::ReadIn;
use crate::html::html_canvas_element::{self, context_mode};

/// A canvas that is drawn to more often than this is captured this often, unless the page asked for less.
const MAXIMUM_FRAME_RATE: f64 = 60.0;

pub(crate) struct CanvasCaptureSource {
    this: Weak<Self>,
    /// The source whose pictures these are, which the tracks hold.
    video_source: Weak<VideoPictureSource>,
    canvas: WeakCppCell,
    capture_id: u64,
    compositor: RefCell<Option<Rc<CompositorConnection>>>,
    /// The connection whose capture feeds the current source in the MediaServer.
    compositor_of_reader: RefCell<Option<Rc<CompositorConnection>>>,
    /// The Compositor forgets a bitmap once nothing holds it here, and may capture this one only when it is due.
    last_bitmap: RefCell<Option<ImageFrameHandle>>,
    frame_request_rate: Option<f64>,
    capture_is_scheduled: Cell<bool>,
    frame_is_requested: Cell<bool>,
    /// Set while the canvas is not origin-clean, which mutes its tracks.
    tracks_are_muted: Cell<bool>,
}

/// A canvas without a context is transparent black, which a video shows as black.
fn has_no_bitmap(canvas: &DomNode) -> bool {
    context_mode(canvas) == CanvasContextMode::None
}

fn bitmap_size(canvas: &DomNode) -> IntSize {
    let size = html_canvas_element::bitmap_size(canvas);
    IntSize::new(size.width, size.height)
}

fn exceeds_limits(size: IntSize) -> bool {
    video_frame_exceeds_limits(size.width().unsigned_abs().into(), size.height().unsigned_abs().into())
}

fn is_same_connection(a: Option<&Rc<CompositorConnection>>, b: Option<&Rc<CompositorConnection>>) -> bool {
    a.map(Rc::as_ptr) == b.map(Rc::as_ptr)
}

impl CanvasCaptureSource {
    /// Has the canvas captured as it changes, for the tracks of the source that this returns beside what captures it.
    pub(crate) fn create(
        vm: &Vm,
        canvas: &DomNode,
        frame_request_rate: Option<f64>,
    ) -> (Rc<VideoPictureSource>, Rc<Self>) {
        static NEXT_CAPTURE_ID: AtomicU64 = AtomicU64::new(1);

        let mut capture = None;
        let video_source = VideoPictureSource::new(|video_source| {
            let new_capture = Rc::new_cyclic(|this| Self {
                this: this.clone(),
                video_source: video_source.clone(),
                // SAFETY: The canvas is live.
                canvas: WeakCppCell::new(vm, &unsafe { CppCell::from_raw(canvas.as_ptr()) }),
                capture_id: NEXT_CAPTURE_ID.fetch_add(1, Ordering::Relaxed),
                compositor: RefCell::new(None),
                compositor_of_reader: RefCell::new(None),
                last_bitmap: RefCell::new(None),
                frame_request_rate,
                capture_is_scheduled: Cell::new(false),
                frame_is_requested: Cell::new(false),
                tracks_are_muted: Cell::new(false),
            });
            capture = Some(Rc::clone(&new_capture));
            new_capture
        });
        (video_source, capture.expect("the source has its producer made"))
    }

    fn canvas(&self) -> Option<DomNode> {
        // SAFETY: The cell is that of a live canvas element.
        unsafe { DomNode::from_ptr(self.canvas.get()?.as_ptr()) }
    }

    fn video_source_with_tracks(&self) -> Option<Rc<VideoPictureSource>> {
        self.video_source.upgrade().filter(|source| source.has_tracks())
    }

    /// Captures the canvas as it is, whether it has changed or not.
    pub(crate) fn request_frame(&self) {
        // Explicit requests bypass the capture rate limit.
        self.frame_is_requested.set(true);
        self.schedule_capture();
    }

    fn schedule_capture(&self) {
        #[derive(Clone, Trace)]
        struct Capture(#[gc(untraced)] Rc<CanvasCaptureSource>);

        let Some(this) = self.this.upgrade() else { return };
        if !self.has_tracks() || self.capture_is_scheduled.replace(true) {
            return;
        }

        // NB: The canvas shows all drawing of the current script once its task is over. The Compositor keeps to the
        //     frame rate, so that a capture never waits for the tasks after this one.
        run_upon_reaching_step_1(Vm::of_this_thread(), Capture(this), |_, Capture(this)| this.capture());
    }

    fn capture(&self) {
        self.capture_is_scheduled.set(false);
        let is_requested = self.frame_is_requested.replace(false);

        let (Some(canvas), Some(video_source)) = (self.canvas(), self.video_source_with_tracks()) else {
            return;
        };

        // A captured stream MUST immediately cease to capture content if the origin-clean flag of the source canvas becomes
        // false after the stream is created by captureStream(). The captured MediaStreamTrack MUST become muted, producing
        // no new content while the canvas remains in this state.
        if !html_canvas_element::is_origin_clean(&canvas) {
            self.set_tracks_muted(&canvas, video_source, true);
            return;
        }

        // NB: The size of a placeholder follows its frames a task later, so only the Compositor knows the size it has now.
        let size = bitmap_size(&canvas);
        if size.is_empty() && context_mode(&canvas) != CanvasContextMode::Placeholder {
            return;
        }

        if has_no_bitmap(&canvas) {
            if let Some(remote_source) = video_source.remote_source() {
                remote_source.add_black_picture(size);
            }
            return;
        }

        if !self.capture_in_compositor(&canvas, size, is_requested) {
            return;
        }
        if let Some(remote_source) = video_source.remote_source()
            && !is_same_connection(
                self.compositor_of_reader.borrow().as_ref(),
                self.compositor.borrow().as_ref(),
            )
        {
            self.attach_reader(&remote_source);
        }
        self.set_tracks_muted(&canvas, video_source, false);
    }

    fn capture_in_compositor(&self, canvas: &DomNode, size: IntSize, is_requested: bool) -> bool {
        let maximum_frame_rate = self
            .frame_request_rate
            .unwrap_or(MAXIMUM_FRAME_RATE)
            .min(MAXIMUM_FRAME_RATE);

        // A blank output bitmap is captured as the transparent bitmap of the canvas's size, through the Compositor as
        // well, so that it can't reach the media server ahead of a bitmap captured before it.
        if context_mode(canvas) == CanvasContextMode::BitmapRenderer {
            let Some(frame) = html_canvas_element::frame(canvas, ReadIn::ColorSpaceOfContext) else {
                return false;
            };
            let Some(compositor) = html_canvas_element::compositor_connection(canvas) else {
                return false;
            };
            if exceeds_limits(IntSize::new(frame.width(), frame.height()))
                || !compositor.register_image_frames(&[&frame])
                || !compositor.post(CaptureImageFrame {
                    capture_id: self.capture_id,
                    image_frame_id: ImageFrameResourceId(frame.id()),
                    maximum_frame_rate,
                    is_requested,
                })
            {
                return false;
            }
            self.compositor.replace(Some(compositor.shared()));
            self.last_bitmap.replace(Some(frame));
            return true;
        }

        if context_mode(canvas) != CanvasContextMode::Placeholder && exceeds_limits(size) {
            return false;
        }
        let Some((compositor, canvas_id)) = html_canvas_element::canvas_to_capture(canvas) else {
            return false;
        };
        let could_reach_compositor = compositor.post(CaptureCanvas {
            capture_id: self.capture_id,
            canvas_id: CanvasId(canvas_id),
            maximum_frame_rate,
            is_requested,
        });
        if could_reach_compositor {
            self.compositor.replace(Some(compositor.shared()));
        }
        could_reach_compositor
    }

    fn attach_reader(&self, remote_source: &RemoteLivePictureSource) {
        let Some(compositor) = self
            .compositor
            .borrow()
            .clone()
            .filter(|compositor| compositor.can_reach_compositor())
        else {
            return;
        };
        self.compositor_of_reader.replace(Some(Rc::clone(&compositor)));
        match remote_source.create_feed() {
            Ok(pictures) => {
                compositor.post(AttachCanvasCaptureReader {
                    capture_id: self.capture_id,
                    pictures,
                });
            }
            Err(error) => {
                ak::dbgln!("CanvasCaptureSource: Unable to connect the canvas to the media server: {error}");
            }
        }
    }

    fn set_tracks_muted(&self, canvas: &DomNode, video_source: Rc<VideoPictureSource>, muted: bool) {
        if self.tracks_are_muted.replace(muted) == muted {
            return;
        }
        // NB: The capture is not run from script.
        with_temporary_execution_context(realm_of_node_document(canvas.cell()), || {
            video_source.set_tracks_muted(muted);
        });
    }
}

impl CanvasCapture for CanvasCaptureSource {
    fn has_tracks(&self) -> bool {
        self.video_source_with_tracks().is_some()
    }

    // https://w3c.github.io/mediacapture-fromelement/#dom-htmlcanvaselement-capturestream
    fn content_changed(&self) {
        // If frameRequestRate is not set, a new frame is captured each time the canvas changes. If it is set, it is an
        // upper bound on the rate at which frames are captured. If it is 0, frames are not captured automatically, and
        // are only captured when requestFrame() is called.
        if self.frame_request_rate != Some(0.0) {
            self.schedule_capture();
        }
    }

    fn backing_storage_created(&self, connection: &Rc<CompositorConnection>) {
        let has_other_connection = self
            .compositor
            .borrow()
            .as_ref()
            .is_some_and(|compositor| !Rc::ptr_eq(compositor, connection));
        if !has_other_connection {
            return;
        }
        self.compositor.replace(Some(Rc::clone(connection)));
        if let Some(remote_source) = self.video_source.upgrade().and_then(|source| source.remote_source()) {
            self.attach_reader(&remote_source);
        }
    }
}

impl PictureProducer for CanvasCaptureSource {
    fn picture_size(&self) -> Option<IntSize> {
        self.canvas().map(|canvas| bitmap_size(&canvas))
    }

    fn give_pictures_to(&self, remote_source: &RemoteLivePictureSource) {
        if let Some(canvas) = self.canvas().filter(has_no_bitmap) {
            remote_source.add_black_picture(bitmap_size(&canvas));
        }
        self.attach_reader(remote_source);
    }

    fn stop(&self) {
        if let Some(compositor) = self.compositor.take() {
            compositor.post(StopCanvasCapture {
                capture_id: self.capture_id,
            });
        }
        self.last_bitmap.take();
    }
}
