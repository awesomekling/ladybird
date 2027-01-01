/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What video comes from as pictures, https://w3c.github.io/mediacapture-main/#track-source

use core::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use libcore_rust::core_event_loop::CoreEventLoop;
use libjs_rust::api::{MarkedVec, Vm};
use libmedia_rust::gfx::IntSize;
use libmediaclient_rust::client::Client;
use libmediaclient_rust::remote_live_picture_source::RemoteLivePictureSource;

use super::media_stream_track::{AnyMediaStreamTrack, WeakMediaStreamTrack};

/// What makes the pictures of a source, like a camera or a canvas.
pub(super) trait PictureProducer {
    fn picture_size(&self) -> Option<IntSize>;

    /// Has the pictures go to the source in the MediaServer, in place of the one before.
    fn give_pictures_to(&self, remote_source: &RemoteLivePictureSource);

    /// The last track has left, so nothing shows the pictures any more.
    fn stop(&self) {}
}

type OnSubscribe = Rc<dyn Fn(&RemoteLivePictureSource)>;

/// Something that video comes from as pictures, and the tracks it is the source of. A track and its clones share a
/// source, which does its work for as long as any of them is live.
/// https://w3c.github.io/mediacapture-main/#track-source
pub(crate) struct VideoPictureSource {
    this: Weak<Self>,
    producer: Rc<dyn PictureProducer>,
    tracks: RefCell<Vec<WeakMediaStreamTrack>>,
    is_lost: Cell<bool>,
    subscribers: RefCell<Vec<(u64, OnSubscribe)>>,
    next_subscription_id: Cell<u64>,
    /// There is one while something subscribes to the source and the MediaServer can be reached.
    remote_source: RefCell<Option<Rc<RemoteLivePictureSource>>>,
    has_reported_connection_failure: Cell<bool>,
}

/// Has the MediaServer take in the pictures of the source for as long as this lives.
pub(super) struct PictureSubscription {
    source: Rc<VideoPictureSource>,
    id: u64,
}

impl PictureSubscription {
    pub(super) fn source(&self) -> &VideoPictureSource {
        &self.source
    }
}

impl Drop for PictureSubscription {
    fn drop(&mut self) {
        let source = &self.source;
        let index = source.subscribers.borrow().iter().position(|&(id, _)| id == self.id);
        let _subscriber = index.map(|index| source.subscribers.borrow_mut().remove(index));
        if source.subscribers.borrow().is_empty() {
            source.remote_source.take();
        }
    }
}

impl VideoPictureSource {
    /// The source of the producer that `create_producer` makes, which can hold on to the source weakly.
    pub(super) fn new(create_producer: impl FnOnce(&Weak<Self>) -> Rc<dyn PictureProducer>) -> Rc<Self> {
        Rc::new_cyclic(|this| Self {
            this: this.clone(),
            producer: create_producer(this),
            tracks: RefCell::default(),
            is_lost: Cell::new(false),
            subscribers: RefCell::default(),
            next_subscription_id: Cell::new(0),
            remote_source: RefCell::new(None),
            has_reported_connection_failure: Cell::new(false),
        })
    }

    /// Calls `on_subscribe` with the source in the MediaServer, and again whenever another one takes its place.
    pub(super) fn subscribe(self: &Rc<Self>, on_subscribe: OnSubscribe) -> PictureSubscription {
        let id = self.next_subscription_id.get();
        self.next_subscription_id.set(id + 1);
        self.subscribers.borrow_mut().push((id, Rc::clone(&on_subscribe)));
        let subscription = PictureSubscription {
            source: Rc::clone(self),
            id,
        };
        if !self.replace_remote_source_if_lost()
            && let Some(remote_source) = self.remote_source()
        {
            on_subscribe(&remote_source);
        }
        subscription
    }

    pub(super) fn remote_source(&self) -> Option<Rc<RemoteLivePictureSource>> {
        self.remote_source.borrow().clone()
    }

    /// Makes the source in the MediaServer if there is none there, or none any more, and tells the subscribers of it.
    /// Returns whether it did.
    pub(super) fn replace_remote_source_if_lost(&self) -> bool {
        if self.subscribers.borrow().is_empty() {
            return false;
        }
        let client = match Client::acquire() {
            Ok(client) => client,
            Err(error) => {
                if !self.has_reported_connection_failure.replace(true) {
                    ak::dbgln!("VideoPictureSource: Unable to reach the media server: {error}");
                }
                self.remote_source.take();
                return false;
            }
        };
        if self
            .remote_source()
            .is_some_and(|remote_source| remote_source.is_served_by(&client))
        {
            return false;
        }

        let remote_source = RemoteLivePictureSource::create(Rc::clone(&client), {
            let this = self.this.clone();
            Box::new(move || {
                // Another attempt right after one that did not start a server would only fail again, over and over.
                if !client.did_server_start() {
                    ak::dbgln!("VideoPictureSource: The media server did not start");
                    return;
                }
                let this = this.clone();
                CoreEventLoop::current().deferred_invoke_local(move || {
                    if let Some(this) = this.upgrade() {
                        this.replace_remote_source_if_lost();
                    }
                });
            })
        });
        self.remote_source.replace(Some(Rc::clone(&remote_source)));
        self.producer.give_pictures_to(&remote_source);
        let subscribers = self.subscribers.borrow().clone();
        for (_, on_subscribe) in subscribers {
            on_subscribe(&remote_source);
        }
        true
    }

    pub(super) fn picture_size(&self) -> Option<IntSize> {
        self.producer.picture_size()
    }

    pub(super) fn has_tracks(&self) -> bool {
        !self.tracks.borrow().is_empty()
    }

    pub(super) fn tracks<'vm>(&self, vm: &'vm Vm) -> MarkedVec<'vm, AnyMediaStreamTrack> {
        live_tracks(vm, &self.tracks)
    }

    pub(super) fn add_track(&self, track: AnyMediaStreamTrack) {
        self.tracks
            .borrow_mut()
            .push(WeakMediaStreamTrack::new(Vm::of_this_thread(), track));
        // NB: The tracks of a lost source end in tasks, and a clone made of one that has yet to end joins the source.
        if self.is_lost.get() {
            track.video_source_ended();
        }
    }

    pub(super) fn remove_track(&self, track: AnyMediaStreamTrack) {
        let had_tracks = self.has_tracks();
        remove_track(&self.tracks, track);
        if had_tracks && !self.has_tracks() {
            self.producer.stop();
        }
    }

    /// Ends the tracks of the source, which has permanently stopped giving pictures.
    // NB: A track that leaves the source as it ends can be the last to hold it, here and below.
    pub(super) fn end_tracks_for_lost_source(self: Rc<Self>) {
        self.is_lost.set(true);
        for &track in self.tracks(Vm::of_this_thread()).values().iter() {
            track.video_source_ended();
        }
    }

    pub(super) fn set_tracks_muted(self: Rc<Self>, muted: bool) {
        for &track in self.tracks(Vm::of_this_thread()).values().iter() {
            track.set_muted(muted);
        }
    }
}

/// The tracks of a source that are still there.
pub(super) fn live_tracks<'vm>(
    vm: &'vm Vm,
    tracks: &RefCell<Vec<WeakMediaStreamTrack>>,
) -> MarkedVec<'vm, AnyMediaStreamTrack> {
    let live_tracks = MarkedVec::new(vm);
    for track in tracks.borrow().iter().filter_map(WeakMediaStreamTrack::get) {
        live_tracks.push(track);
    }
    live_tracks
}

/// Removes the track, and those that are gone, from the tracks of a source.
pub(super) fn remove_track(tracks: &RefCell<Vec<WeakMediaStreamTrack>>, track: AnyMediaStreamTrack) {
    tracks
        .borrow_mut()
        .retain(|existing| existing.get().is_some_and(|existing| existing != track));
}

struct BlackPicture(IntSize);

impl PictureProducer for BlackPicture {
    fn picture_size(&self) -> Option<IntSize> {
        Some(self.0)
    }

    fn give_pictures_to(&self, remote_source: &RemoteLivePictureSource) {
        remote_source.add_black_picture(self.0);
    }
}

/// Black pictures of the size, for a sender whose track gives none.
pub(crate) fn black_video_source(size: IntSize) -> Rc<VideoPictureSource> {
    VideoPictureSource::new(|_| Rc::new(BlackPicture(size)))
}
