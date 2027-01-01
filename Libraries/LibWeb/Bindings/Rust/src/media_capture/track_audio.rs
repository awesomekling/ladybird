/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The audio of a MediaStreamTrack, on its way from its source to what takes it.

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, Ordering};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use ak::time::{Duration, MonotonicTime};
use libaudio_rust::capture_client::{CaptureEnd, RecordStream};
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libmediaclient_rust::client::Client;
use libmediaclient_rust::live_audio_feed::LiveAudioFeed;
use libmediaclient_rust::remote_live_audio_source::RemoteLiveAudioSource;

use super::media_devices::{start_audio_capture, track_source_ended};
use super::media_stream_track::{MediaStreamTrack, WeakMediaStreamTrack};

/// Consecutive frames of a track, and when the first of them was captured.
#[derive(Clone, Copy)]
pub(crate) struct AudioFrames<'a> {
    pub(crate) interleaved_samples: &'a [f32],
    pub(crate) channel_count: u8,
    pub(crate) sample_rate: u32,
    pub(crate) captured_at: MonotonicTime,
}

impl AudioFrames<'_> {
    pub(crate) fn frame_count(&self) -> usize {
        self.interleaved_samples.len() / usize::from(self.channel_count)
    }

    pub(crate) fn duration(&self) -> Duration {
        Duration::from_time_units(self.frame_count() as i64, 1, self.sample_rate)
    }
}

type TakeFrames = Box<dyn FnMut(&AudioFrames<'_>) + Send>;

/// Takes the frames of a track on the thread that produces them, which must hand them off without blocking or touching
/// the GC heap. None once it was removed from the track.
pub(crate) struct AudioFrameSink(Mutex<Option<TakeFrames>>);

/// Gives the audio of a track to its sinks. Shared with whatever produces the audio, which may outlive the track.
#[derive(Default)]
pub(crate) struct AudioFrameFanout {
    sinks: Mutex<Vec<Arc<AudioFrameSink>>>,
    is_silenced: AtomicBool,
    silence: Mutex<Vec<f32>>,
}

impl AudioFrameFanout {
    pub(crate) fn add_sink(&self, take_frames: impl FnMut(&AudioFrames<'_>) + Send + 'static) -> Arc<AudioFrameSink> {
        let sink = Arc::new(AudioFrameSink(Mutex::new(Some(Box::new(take_frames)))));
        self.sinks.lock().unwrap().push(Arc::clone(&sink));
        sink
    }

    /// The sink takes no frames any more once this returns.
    pub(crate) fn remove_sink(&self, sink: &Arc<AudioFrameSink>) {
        sink.0.lock().unwrap().take();
        self.sinks
            .lock()
            .unwrap()
            .retain(|existing| !Arc::ptr_eq(existing, sink));
    }

    pub(crate) fn is_silenced(&self) -> bool {
        self.is_silenced.load(Ordering::Relaxed)
    }

    // FIXME: The gain of the autoGainControl constraint belongs here once constraint processing can negotiate it.
    pub(crate) fn deliver(&self, frames: AudioFrames<'_>) {
        // AudioBlock consumers accept at most 1024 frames per delivery.
        const MAXIMUM_FRAMES_PER_DELIVERY: usize = 1024;

        if frames.channel_count == 0 || frames.interleaved_samples.is_empty() {
            return;
        }
        // A slow consumer never holds up the addition or removal of sinks on other threads.
        let sinks = self.sinks.lock().unwrap().clone();
        if sinks.is_empty() {
            return;
        }

        // A muted or disabled track delivers silence in the same shape as the live signal, so consumers keep observing
        // the track's timing and format.
        // https://w3c.github.io/mediacapture-main/#dfn-enabled
        let mut silence = self.silence.lock().unwrap();
        let mut frames = frames;
        if self.is_silenced() {
            silence.resize(frames.interleaved_samples.len(), 0.);
            frames.interleaved_samples = &silence;
        }

        let samples_per_delivery = MAXIMUM_FRAMES_PER_DELIVERY * usize::from(frames.channel_count);
        let mut captured_at = frames.captured_at;
        for interleaved_samples in frames.interleaved_samples.chunks(samples_per_delivery) {
            let chunk = AudioFrames {
                interleaved_samples,
                captured_at,
                ..frames
            };
            for sink in &sinks {
                if let Some(take_frames) = &mut *sink.0.lock().unwrap() {
                    take_frames(&chunk);
                }
            }
            captured_at += chunk.duration();
        }
    }
}

type OnSubscribe = Rc<dyn Fn(&RemoteLiveAudioSource)>;

/// Gives the audio of a track to the MediaServer for as long as anything there takes it.
struct AudioTrackSource {
    this: Weak<Self>,
    fanout: Arc<AudioFrameFanout>,
    sink: Arc<AudioFrameSink>,
    /// The producing thread gives the samples to the MediaServer through this, without waiting for the main thread.
    feed: Arc<Mutex<Option<Arc<LiveAudioFeed>>>>,
    subscribers: RefCell<Vec<OnSubscribe>>,
    /// None while there is no MediaServer to connect to.
    remote_source: RefCell<Option<Rc<RemoteLiveAudioSource>>>,
}

impl Drop for AudioTrackSource {
    fn drop(&mut self) {
        self.fanout.remove_sink(&self.sink);
    }
}

impl AudioTrackSource {
    fn new(fanout: Arc<AudioFrameFanout>) -> Rc<Self> {
        let feed = Arc::new(Mutex::new(None::<Arc<LiveAudioFeed>>));
        Rc::new_cyclic(|this: &Weak<Self>| {
            let sink = fanout.add_sink({
                let source = LoopBoundWeak::new(CoreEventLoop::current(), this.clone());
                let feed = Arc::clone(&feed);
                let has_asked_for_feed = Arc::new(AtomicBool::new(false));
                let mut next_start = Duration::zero();
                move |frames: &AudioFrames<'_>| {
                    if audio_sample_rate_is_outside_limits(u64::from(frames.sample_rate)) || frames.channel_count > 32 {
                        return;
                    }
                    let start = next_start;
                    next_start += frames.duration();

                    if let Some(feed) = &*feed.lock().unwrap() {
                        feed.add_samples(
                            frames.captured_at,
                            start.to_nanoseconds(),
                            frames.sample_rate,
                            frames.channel_count,
                            frames.interleaved_samples,
                        );
                        return;
                    }

                    // There was no MediaServer to connect to when the main thread last tried.
                    if has_asked_for_feed.swap(true, Ordering::Relaxed) {
                        return;
                    }
                    let has_asked_for_feed = Arc::clone(&has_asked_for_feed);
                    source.post(move |source| {
                        has_asked_for_feed.store(false, Ordering::Relaxed);
                        source.ensure_remote_source();
                    });
                }
            });
            Self {
                this: this.clone(),
                fanout,
                sink,
                feed,
                subscribers: RefCell::default(),
                remote_source: RefCell::new(None),
            }
        })
    }

    fn set_remote_source(&self, remote_source: Option<Rc<RemoteLiveAudioSource>>) {
        let feed = remote_source
            .as_ref()
            .map(|remote_source| Arc::clone(remote_source.feed()));
        self.remote_source.replace(remote_source);
        let _previous_feed = core::mem::replace(&mut *self.feed.lock().unwrap(), feed);
    }

    /// Makes the source in the MediaServer if there is none, and tells the subscribers of it. Returns whether it did.
    fn ensure_remote_source(&self) -> bool {
        if self.remote_source.borrow().is_some() {
            return false;
        }
        let Ok(client) = Client::acquire() else {
            return false;
        };
        let on_connection_lost = {
            let this = self.this.clone();
            let client = Rc::clone(&client);
            Box::new(move || {
                let Some(this) = this.upgrade() else { return };
                // NB: This callback goes with the source.
                let may_reconnect = client.did_server_start();
                this.set_remote_source(None);
                if may_reconnect {
                    this.ensure_remote_source();
                }
            })
        };
        let remote_source = match RemoteLiveAudioSource::create(client, on_connection_lost) {
            Ok(remote_source) => remote_source,
            Err(error) => {
                ak::warnln!("Unable to create the feed of a live audio source: {error}");
                return false;
            }
        };
        self.set_remote_source(Some(Rc::clone(&remote_source)));
        let subscribers = self.subscribers.borrow().clone();
        for on_subscribe in subscribers {
            on_subscribe(&remote_source);
        }
        true
    }
}

/// Calls back with the source of a track's audio in the MediaServer, and with any other that takes its place, for as
/// long as this lives.
pub(crate) struct AudioSubscription {
    source: Rc<AudioTrackSource>,
    on_subscribe: OnSubscribe,
}

impl Drop for AudioSubscription {
    fn drop(&mut self) {
        self.source
            .subscribers
            .borrow_mut()
            .retain(|subscriber| !Rc::ptr_eq(subscriber, &self.on_subscribe));
    }
}

#[derive(Default)]
pub(super) struct TrackAudio {
    fanout: Arc<AudioFrameFanout>,
    source: RefCell<Weak<AudioTrackSource>>,
    capture: RefCell<Option<RecordStream>>,
    capture_request_id: Cell<u64>,
}

impl TrackAudio {
    /// Names the start of a capture, which is off once there is another, or once the capture is stopped.
    pub(super) fn next_capture_request_id(&self) -> u64 {
        let id = self.capture_request_id.get() + 1;
        self.capture_request_id.set(id);
        id
    }

    pub(super) fn is_awaiting_capture(&self, request_id: u64) -> bool {
        self.capture_request_id.get() == request_id
    }

    /// Records through the stream until the capture is stopped, or until the stream ends, of which the track hears.
    pub(super) fn set_capture(&self, stream: RecordStream, track: WeakMediaStreamTrack) {
        stream.set_on_end(move |end| {
            let Some(track) = track.get() else { return };
            match end {
                // A fresh stream picks the capture up again.
                CaptureEnd::Lost => start_audio_capture(track, None),
                CaptureEnd::Revoked => track_source_ended(track),
            }
        });
        self.capture.replace(Some(stream));
    }

    // NB: Every track of a device holds a stream of it, and the AudioServer keeps the device open while any does.
    pub(super) fn stop_capture(&self) {
        self.next_capture_request_id();
        self.capture.take();
    }

    /// While a track is muted or disabled it must render silence rather than nothing, so consumers keep observing the
    /// track's timing and format.
    /// https://w3c.github.io/mediacapture-main/#dfn-enabled
    pub(super) fn set_silenced(&self, is_silenced: bool) {
        self.fanout.is_silenced.store(is_silenced, Ordering::Relaxed);
    }

    fn source(&self) -> Rc<AudioTrackSource> {
        if let Some(source) = self.source.borrow().upgrade() {
            return source;
        }
        let source = AudioTrackSource::new(Arc::clone(&self.fanout));
        self.source.replace(Rc::downgrade(&source));
        source
    }
}

impl MediaStreamTrack {
    pub(crate) fn audio_fanout(&self) -> &Arc<AudioFrameFanout> {
        &self.audio().fanout
    }

    pub(crate) fn subscribe_to_audio(
        &self,
        on_subscribe: impl Fn(&RemoteLiveAudioSource) + 'static,
    ) -> AudioSubscription {
        let on_subscribe: OnSubscribe = Rc::new(on_subscribe);
        let source = self.audio().source();
        source.subscribers.borrow_mut().push(Rc::clone(&on_subscribe));
        // NB: The subscriber hears of a source that is made here with the others.
        if !source.ensure_remote_source() {
            let remote_source = source.remote_source.borrow().clone();
            if let Some(remote_source) = remote_source {
                on_subscribe(&remote_source);
            }
        }
        AudioSubscription { source, on_subscribe }
    }
}
