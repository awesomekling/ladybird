/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The playback of the MediaStream that a media element plays,
//! https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements

use core::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use ak::Utf16String;
use libjs_rust::api::{EmbedderCell, GcWeak, Vm};
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmediaclient_rust::remote_live_source::RemoteLiveSource;
use libmediaclient_rust::remote_playback_manager::RemotePlaybackManager;
use libweb_rust::dom::bindings::{self as dom_bindings};

use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrapped};
use crate::html::html_media_element;
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrackKind, WeakMediaStreamTrack};
use crate::media_capture::track_audio::AudioSubscription;
use crate::media_capture::track_video::{TakesPictures, VideoFrameSink};

/// Every audio track is handed to the playback in this format, whatever its source produces.
const PLAYBACK_SAMPLE_RATE: u32 = 48_000;
const PLAYBACK_CHANNEL_COUNT: u8 = 2;

/// What the element that plays the stream follows the stream by: a video element by whether it is active, and an audio
/// element by whether it is audible.
/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivityOf {
    AnyTrack,
    AudioTracks,
}

struct Subscription {
    track: WeakMediaStreamTrack,
    live_source: Rc<RemoteLiveSource>,
    /// Set once the playback has added the track, or has been unable to.
    addition_is_settled: Cell<bool>,
    /// Set once the stream has stopped being active, or the track has left a stream that isn't active, after which the
    /// source takes no more media and the sinks are detached.
    source_has_ended: Cell<bool>,
    audio_subscription: Cell<Option<AudioSubscription>>,
    /// The track stops giving the source its video once this is let go of.
    video_sink: Cell<Option<Rc<VideoFrameSink>>>,
    ended_callback_id: u64,
}

/// Feeds srcObject tracks into the element's playback as live sources, keeping them synchronized and subject to the
/// element's controls.
/// https://w3c.github.io/mediacapture-main/#mediastreams-in-media-elements
pub(crate) struct MediaStreamPlayback {
    this: Weak<Self>,
    element: WeakCppCell,
    playback_manager: Rc<RemotePlaybackManager>,
    stream: RefCell<Option<GcWeak<EmbedderCell<Wrapped<MediaStream>>>>>,
    subscriptions: RefCell<Vec<Rc<Subscription>>>,
    activity_of: ActivityOf,
    is_active: Cell<bool>,
    was_adding_tracks: Cell<bool>,
}

impl dom_bindings::MediaStreamPlayback for MediaStreamPlayback {
    fn stream_is_active(&self) -> bool {
        self.is_active.get()
    }

    // A video track is added once the playback knows what the track holds, from its first key frame.
    fn is_adding_tracks(&self) -> bool {
        self.subscriptions
            .borrow()
            .iter()
            .any(|subscription| !subscription.addition_is_settled.get())
    }

    // NB: This must happen before the garbage collector may have collected the stream.
    fn stop(&self) {
        if let Some(stream) = self.stream() {
            stream.remove_observer(self);
        }
        self.stream.replace(None);
        for subscription in self.subscriptions.take() {
            self.unsubscribe(&subscription);
        }
    }
}

impl MediaStreamPlayback {
    pub(crate) fn create(
        vm: &Vm,
        element: &DomNode,
        playback_manager: Rc<RemotePlaybackManager>,
        stream: Ref<MediaStream>,
        activity_of: ActivityOf,
    ) -> Rc<Self> {
        let playback = Rc::new_cyclic(|this| Self {
            this: this.clone(),
            // SAFETY: The element is live.
            element: WeakCppCell::new(vm, &unsafe { CppCell::from_raw(element.as_ptr()) }),
            playback_manager,
            stream: RefCell::new(Some(GcWeak::new(vm.heap(), stream))),
            subscriptions: RefCell::default(),
            activity_of,
            is_active: Cell::new(false),
            was_adding_tracks: Cell::new(false),
        });
        stream.add_observer(&playback);
        playback.update_subscriptions();
        playback.is_active.set(playback.stream_has_active_tracks());
        playback
    }

    fn element(&self) -> Option<DomNode> {
        // SAFETY: The cell is that of a live media element.
        unsafe { DomNode::from_ptr(self.element.get()?.as_ptr()) }
    }

    fn stream(&self) -> Option<Ref<MediaStream>> {
        self.stream.borrow().as_ref()?.get()
    }

    fn stream_has_active_tracks(&self) -> bool {
        let Some(stream) = self.stream() else {
            return false;
        };
        if self.activity_of == ActivityOf::AnyTrack {
            return stream.is_active();
        }
        // A MediaStream object is said to be audible when it has at least one MediaStreamTrack whose [[Kind]] is
        // "audio" that has not ended.
        stream
            .tracks_of_kind(Vm::of_this_thread(), Some(MediaStreamTrackKind::Audio))
            .values()
            .iter()
            .any(|track| track.is_live())
    }

    pub(crate) fn media_stream_tracks_changed(&self) {
        self.update_active_state();
    }

    fn update_active_state(&self) {
        self.update_subscriptions();
        let is_active = self.stream_has_active_tracks();
        if is_active == self.is_active.get() {
            return;
        }
        self.is_active.set(is_active);
        // A stream that is no longer active, or audible, has given all the media it will. New tracks join it with
        // sources of their own.
        if !is_active {
            let subscriptions = self.subscriptions.borrow().clone();
            for subscription in &subscriptions {
                self.end_source(subscription);
            }
        }
        if let Some(element) = self.element() {
            dom_bindings::on_media_stream_active_change(element.on_main_thread(), element.cell(), is_active);
        }
    }

    fn end_source(&self, subscription: &Subscription) {
        if subscription.source_has_ended.get() {
            return;
        }
        self.detach_sinks_from_track(subscription);
        subscription.live_source.end();
        subscription.source_has_ended.set(true);
    }

    fn update_whether_adding_tracks(&self) {
        let adding_tracks = dom_bindings::MediaStreamPlayback::is_adding_tracks(self);
        if adding_tracks == self.was_adding_tracks.get() {
            return;
        }
        self.was_adding_tracks.set(adding_tracks);
        if let Some(element) = self.element() {
            dom_bindings::update_media_pending_activity(element.on_main_thread(), element.cell());
        }
    }

    fn find_subscription_for_live_source(&self, live_source: &Weak<RemoteLiveSource>) -> Option<Rc<Subscription>> {
        self.subscriptions
            .borrow()
            .iter()
            .find(|subscription| core::ptr::eq(Rc::as_ptr(&subscription.live_source), live_source.as_ptr()))
            .cloned()
    }

    fn update_subscriptions(&self) {
        let vm = Vm::of_this_thread();
        let Some(stream) = self.stream() else {
            return;
        };
        let tracks = stream.tracks_of_kind(vm, None);
        // HTML lets a track that has ended be removed once all of its media is before the earliest possible position,
        // which for a stream is where it is playing. The tracks of a stream that is no longer active, including those
        // that left it, play out what they have so that playback ends once they have, and are removed if the stream
        // becomes active again. A track that is still live then plays from a new source, as the one it had was ended.
        let stream_is_active = self.stream_has_active_tracks();

        let subscription_count = self.subscriptions.borrow().len();
        for index in (0..subscription_count).rev() {
            let subscription = Rc::clone(&self.subscriptions.borrow()[index]);
            let track_can_give_media = subscription
                .track
                .get()
                .is_some_and(|track| tracks.values().contains(&track) && track.is_live());
            if !stream_is_active {
                if !track_can_give_media {
                    self.end_source(&subscription);
                }
                continue;
            }
            if track_can_give_media && !subscription.source_has_ended.get() {
                continue;
            }
            self.unsubscribe(&subscription);
            self.subscriptions.borrow_mut().remove(index);
            // A playback track is identified by the live source that plays it.
            if let Some(element) = self.element() {
                html_media_element::on_media_stream_track_removed(&element, subscription.live_source.id());
            }
        }

        for &track in tracks.values().iter() {
            let is_subscribed = self
                .subscriptions
                .borrow()
                .iter()
                .any(|subscription| subscription.track.get() == Some(track));
            if track.is_live() && !is_subscribed {
                self.subscribe(vm, track);
            }
        }

        self.update_whether_adding_tracks();
    }

    fn create_live_source(&self, vm: &Vm, track: AnyMediaStreamTrack) -> Rc<RemoteLiveSource> {
        let live_source = match track.kind_value() {
            MediaStreamTrackKind::Audio => RemoteLiveSource::create(&self.playback_manager),
            MediaStreamTrackKind::Video => RemoteLiveSource::create_for_video(&self.playback_manager, label_of(track)),
        };
        let track = WeakMediaStreamTrack::new(vm, track);
        live_source.set_on_keyframe_needed(Some(Rc::new(move || {
            if let Some(track) = track.get() {
                track.request_video_key_frame();
            }
        })));
        live_source
    }

    // The addition may have settled already, so this is only called once the subscription is stored.
    fn watch_addition_of_live_source(&self, live_source: &Rc<RemoteLiveSource>, media_stream_track_id: Utf16String) {
        let weak_self = self.this.clone();
        let weak_live_source = Rc::downgrade(live_source);
        live_source.added().when_resolved(move |playback_track| {
            // The track may have left the stream in the meantime, which removed its source.
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            let Some(subscription) = this.find_subscription_for_live_source(&weak_live_source) else {
                return;
            };
            subscription.addition_is_settled.set(true);
            this.update_whether_adding_tracks();
            if let Some(element) = this.element() {
                html_media_element::on_media_stream_track_added(
                    Vm::of_this_thread(),
                    &element,
                    playback_track,
                    media_stream_track_id.clone(),
                );
            }
        });
        let weak_self = self.this.clone();
        let weak_live_source = Rc::downgrade(live_source);
        live_source.added().when_rejected(move |error| {
            // A source that is removed while being added goes with its subscription.
            if error.category() == DecoderErrorCategory::Aborted {
                return;
            }
            let Some(this) = weak_self.upgrade() else {
                return;
            };
            let Some(subscription) = this.find_subscription_for_live_source(&weak_live_source) else {
                return;
            };
            ak::dbgln!("MediaStreamPlayback: Unable to play a track: {}", error.description());
            subscription.audio_subscription.set(None);
            subscription.addition_is_settled.set(true);
            this.update_whether_adding_tracks();
            if let Some(element) = this.element() {
                dom_bindings::update_media_stream_ready_state(element.on_main_thread(), element.cell());
            }
        });
    }

    fn subscribe(&self, vm: &Vm, track: AnyMediaStreamTrack) {
        let live_source = self.create_live_source(vm, track);
        let subscription = Rc::new(Subscription {
            track: WeakMediaStreamTrack::new(vm, track),
            live_source: Rc::clone(&live_source),
            addition_is_settled: Cell::new(false),
            source_has_ended: Cell::new(false),
            audio_subscription: Cell::new(None),
            video_sink: Cell::new(None),
            // An ended track stays in its stream, which is inactive once all of its tracks have ended.
            ended_callback_id: track.add_ended_callback({
                let this = self.this.clone();
                move || {
                    if let Some(this) = this.upgrade() {
                        this.update_active_state();
                    }
                }
            }),
        });

        if track.kind_value() == MediaStreamTrackKind::Audio {
            let audio_subscription = track.subscribe_to_audio({
                let live_source = Rc::clone(&live_source);
                let label = label_of(track);
                move |source| {
                    live_source.play_audio_source(source, PLAYBACK_SAMPLE_RATE, PLAYBACK_CHANNEL_COUNT, label.clone());
                }
            });
            subscription.audio_subscription.set(Some(audio_subscription));
            self.subscriptions.borrow_mut().push(subscription);
            self.watch_addition_of_live_source(&live_source, track.id_value().clone());
            return;
        }

        let sink = VideoFrameSink::new(
            TakesPictures::FromSource(Rc::new({
                let live_source = Rc::clone(&live_source);
                move |source| live_source.play_picture_source(source)
            })),
            {
                let live_source = Rc::clone(&live_source);
                move |frame| {
                    live_source.push_video_frame(frame.codec_id, frame.is_key_frame, frame.captured_at, frame.data);
                }
            },
            {
                let live_source = Rc::clone(&live_source);
                let track = WeakMediaStreamTrack::new(vm, track);
                // A disabled track is shown as black by its source in playback, from the frames that its track still
                // gives.
                move || {
                    if let Some(track) = track.get() {
                        live_source.set_enabled(track.enabled_value());
                    }
                }
            },
        );
        if !track.enabled_value() {
            live_source.set_enabled(false);
        }
        subscription.video_sink.set(Some(Rc::clone(&sink)));
        self.subscriptions.borrow_mut().push(subscription);
        track.add_video_sink(&sink);
        self.watch_addition_of_live_source(&live_source, track.id_value().clone());
    }

    fn unsubscribe(&self, subscription: &Subscription) {
        if let Some(track) = subscription.track.get() {
            track.remove_ended_callback(subscription.ended_callback_id);
        }
        self.detach_sinks_from_track(subscription);
        self.playback_manager.remove_live_source(&subscription.live_source);
    }

    /// The track's media stops going to the subscription's source.
    fn detach_sinks_from_track(&self, subscription: &Subscription) {
        subscription.audio_subscription.set(None);
        if let Some(sink) = subscription.video_sink.take()
            && let Some(track) = subscription.track.get()
        {
            track.remove_video_sink(&sink);
        }
    }
}

fn label_of(track: AnyMediaStreamTrack) -> libipc_rust::wire::Utf16String {
    libipc_rust::wire::Utf16String(track.label_value().to_utf16().into_owned())
}
