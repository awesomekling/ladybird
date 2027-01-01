/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The video source of a captured display, https://w3c.github.io/mediacapture-screen-share/

use core::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use ak::Utf16String;
use libjs_rust::api::{CellRoot, EmbedderCell, Gc, GcWeak, Trace, Vm};
use libmedia_rust::gfx::IntSize;
use libmediaclient_rust::remote_live_picture_source::RemoteLivePictureSource;
use libscreencapture_rust::stream::{
    CaptureStream, InvalidConfiguration, OpenFailure, StreamConfiguration, StreamEvents, SurfaceKind,
};
use libweb_rust::crypto::crypto::generate_random_uuid;

use super::media_devices::{DisplayOpening, MediaDevices};
use super::media_stream_constraints::{MediaTrackCapabilities, MediaTrackSettings};
use super::media_stream_track::MediaStreamTrack;
use super::video_picture_source::{PictureProducer, VideoPictureSource};
use crate::bindings::global_object::CppWindow;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::html::window::{Window, WindowRef};

/// A display that the user selected for a session that Hub granted a document, as the source of the video track that
/// getDisplayMedia() makes and of its clones. The source has its stream of the session open from when it is made until
/// its last track leaves, and closing that stream ends the session unless another stream of it is open.
pub(super) struct DisplayCaptureSource {
    /// The source whose pictures these are, which knows the tracks.
    video_source: Weak<VideoPictureSource>,
    /// The tracks of the source fire their events in the window's realm.
    window: GcWeak<EmbedderCell<Window>>,
    /// Tells the display apart from those of other sources, as a track's settings say.
    device_id: Utf16String,
    surface: SurfaceKind,
    shows_cursor: bool,
    stream: RefCell<Option<Rc<CaptureStream>>>,
    /// Told once that the stream shows the source, as its frames start or as muted, or why it never will.
    opening: RefCell<Option<CellRoot<EmbedderCell<DisplayOpening>>>>,
    is_open: Cell<bool>,
    is_muted: Cell<bool>,
    frame_rate: Cell<Option<f64>>,
    frame_size: Cell<Option<(u32, u32)>>,
}

impl DisplayCaptureSource {
    /// Opens a stream of the session as the source of the track. Fails for a configuration that the server would not
    /// take.
    pub(super) fn open(
        vm: &Vm,
        window: &CppWindow,
        session_id: u64,
        surface: SurfaceKind,
        configuration: &StreamConfiguration,
        track: &MediaStreamTrack,
        opening: Gc<EmbedderCell<DisplayOpening>>,
    ) -> Result<(), InvalidConfiguration> {
        let source = |video_source: &Weak<VideoPictureSource>| Self {
            video_source: video_source.clone(),
            window: GcWeak::new(vm.heap(), window.state()),
            device_id: generate_random_uuid(),
            surface,
            shows_cursor: configuration.show_cursor,
            stream: RefCell::new(None),
            opening: RefCell::new(Some(CellRoot::new(opening))),
            is_open: Cell::new(false),
            is_muted: Cell::new(false),
            frame_rate: Cell::new(None),
            frame_size: Cell::new(None),
        };
        let mut opened = Ok(());
        let video_source = VideoPictureSource::new(|video_source| {
            let source = Rc::new(source(video_source));
            let events = Rc::new(EventsOfStream(Rc::downgrade(&source)));
            match CaptureStream::open(session_id, configuration, events) {
                Ok(stream) => *source.stream.borrow_mut() = Some(stream),
                Err(error) => opened = Err(error),
            }
            source
        });
        opened?;
        track.set_video_picture_source(video_source);
        Ok(())
    }

    /// Gives a track the settings and capabilities of the display, which the source keeps up to date in each of its
    /// tracks as the size of its frames changes.
    /// https://w3c.github.io/mediacapture-screen-share/#extensions-to-mediatracksettings
    pub(super) fn apply_settings_to(&self, track: &MediaStreamTrack) {
        let display_surface = Utf16String::from_utf8(match self.surface {
            SurfaceKind::Monitor => "monitor",
            SurfaceKind::Window => "window",
        });
        let cursor = Utf16String::from_utf8(if self.shows_cursor { "always" } else { "never" });
        let frame_size = self.frame_size.get().filter(|&(width, height)| width > 0 && height > 0);
        track.set_capabilities(MediaTrackCapabilities {
            device_id: Some(self.device_id.clone()),
            display_surface: Some(display_surface.clone()),
            logical_surface: Some(true),
            cursor: Some(vec![Utf16String::from_utf8("never"), Utf16String::from_utf8("always")]),
            ..Default::default()
        });
        track.set_settings(MediaTrackSettings {
            device_id: Some(self.device_id.clone()),
            display_surface: Some(display_surface),
            logical_surface: Some(true),
            cursor: Some(cursor),
            width: frame_size.map(|(width, _)| width),
            height: frame_size.map(|(_, height)| height),
            aspect_ratio: frame_size.map(|(width, height)| f64::from(width) / f64::from(height)),
            frame_rate: self.frame_rate.get(),
            ..Default::default()
        });
    }

    fn finish_starting(&self, result: Result<(), OpenFailure>) {
        let opening = self.opening.take();
        if let Some(opening) = opening {
            MediaDevices::finish_display_capture(Vm::of_this_thread(), &opening.cell(), result.map(|()| self));
        }
    }
}

/// What the stream of a source tells it, which is nothing once the source is gone.
struct EventsOfStream(Weak<DisplayCaptureSource>);

impl StreamEvents for EventsOfStream {
    fn opened(&self, _: SurfaceKind, frame_rate: f64) {
        let Some(source) = self.0.upgrade() else { return };
        source.is_open.set(true);
        source.frame_rate.set(Some(frame_rate));
        if source.is_muted.get() {
            source.finish_starting(Ok(()));
        }
    }

    fn open_failed(&self, failure: OpenFailure) {
        if let Some(source) = self.0.upgrade() {
            source.finish_starting(Err(failure));
        }
    }

    fn size_changed(&self, width: u32, height: u32) {
        let Some(source) = self.0.upgrade() else { return };
        source.frame_size.set(Some((width, height)));
        if let Some(video_source) = source.video_source.upgrade() {
            for track in video_source.tracks(Vm::of_this_thread()).values().iter() {
                source.apply_settings_to(track);
            }
        }
        source.finish_starting(Ok(()));
    }

    // https://w3c.github.io/mediacapture-screen-share/#closed-and-minimized-display-surfaces
    // When display surface enters an inaccessible state that is not necessarily permanent, the user agent MUST queue a
    // task on the user interaction task source that sets the muted state of the corresponding media track to true.
    // When display surface exits an inaccessible state and becomes accessible, the user agent MUST queue a task on the
    // user interaction task source that sets the muted state of the corresponding media track to false.
    fn muted_changed(&self, muted: bool) {
        #[derive(Clone, Trace)]
        struct Muting {
            #[gc(untraced)]
            source: Weak<DisplayCaptureSource>,
            window: WindowRef,
            muted: bool,
        }

        let Some(source) = self.0.upgrade() else { return };
        source.is_muted.set(muted);
        if muted && source.is_open.get() {
            source.finish_starting(Ok(()));
        }

        let Some(window) = source.window.get() else { return };
        // NB: The tracks of the source at the time the task runs are muted, which includes a clone made meanwhile.
        queue_a_global_task(
            Vm::of_this_thread(),
            window.cpp_window().relevant_settings_object().global_object(),
            TaskSource::UserInteraction,
            Muting {
                source: Rc::downgrade(&source),
                window,
                muted,
            },
            |_, Muting { source, window, muted }| {
                // NB: The source lives for as long as it has tracks.
                let Some(source) = source.upgrade() else { return };
                with_temporary_execution_context_and_callbacks(window.cpp_window().realm(), || {
                    if let Some(video_source) = source.video_source.upgrade() {
                        video_source.set_tracks_muted(muted);
                    }
                });
            },
        );
    }

    // https://w3c.github.io/mediacapture-screen-share/#closed-and-minimized-display-surfaces
    // When a display surface enters an inaccessible state that is permanent (such as the source window closing), the
    // user agent MUST queue a task on the user interaction task source that ends the corresponding media track.
    // NB: MediaDevices ends the tracks in a task, which they are tied to.
    fn ended(&self) {
        let Some(source) = self.0.upgrade() else { return };
        source.finish_starting(Err(OpenFailure::SessionEnded));
        // NB: A track whose document is gone was stopped with it.
        let Some(window) = source.window.get() else { return };
        with_temporary_execution_context_and_callbacks(window.cpp_window().realm(), || {
            if let Some(video_source) = source.video_source.upgrade() {
                video_source.end_tracks_for_lost_source();
            }
        });
    }
}

impl PictureProducer for DisplayCaptureSource {
    fn picture_size(&self) -> Option<IntSize> {
        // NB: The client takes no size beyond the limits of a video frame, which fit an int.
        self.frame_size
            .get()
            .map(|(width, height)| IntSize::new(width.cast_signed(), height.cast_signed()))
    }

    fn give_pictures_to(&self, remote_source: &RemoteLivePictureSource) {
        let stream = self.stream.borrow().clone();
        let Some(stream) = stream else { return };
        match remote_source.create_feed() {
            Ok(reader) => stream.attach_reader(reader),
            Err(error) => {
                ak::dbgln!("DisplayCaptureSource: Unable to connect the display to the media server: {error}");
            }
        }
    }

    // Nothing shows the display any more.
    fn stop(&self) {
        let stream = self.stream.take();
        if let Some(stream) = stream {
            stream.close();
        }
        // NB: A closed stream says nothing more, so a source that never showed anything must not keep its opening alive.
        drop(self.opening.take());
    }
}
