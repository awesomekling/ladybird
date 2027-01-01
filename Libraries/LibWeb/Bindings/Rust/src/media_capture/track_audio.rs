/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The audio of a MediaStreamTrack for what takes it in the MediaServer.
//!
//! NB: C++ gives the audio to the MediaServer, see MediaCapture/AudioTrackSource.cpp.

use core::ffi::c_void;
use core::ptr::NonNull;

use libmediaclient_rust::remote_live_audio_source::RemoteLiveAudioSource;

use super::media_stream_track::MediaStreamTrack;

unsafe extern "C" {
    /// Returns an AudioTrackSource::Subscription, whose callback is called again when the source is replaced.
    fn web_track_media_subscribe_to_audio_source(
        media: *mut c_void,
        context: *mut c_void,
        on_subscribe: unsafe extern "C" fn(*mut c_void, &RemoteLiveAudioSource),
        destroy: unsafe extern "C" fn(*mut c_void),
    ) -> NonNull<c_void>;
    fn web_audio_track_source_unsubscribe(subscription: NonNull<c_void>);
}

/// Calls back with the source of a track's audio in the MediaServer, and with any other that takes its place, for as
/// long as this lives.
pub(crate) struct AudioSubscription(NonNull<c_void>);

impl Drop for AudioSubscription {
    fn drop(&mut self) {
        // SAFETY: This holds the subscription, which it gives up.
        unsafe { web_audio_track_source_unsubscribe(self.0) };
    }
}

unsafe extern "C" fn call<F: Fn(&RemoteLiveAudioSource)>(on_subscribe: *mut c_void, source: &RemoteLiveAudioSource) {
    // SAFETY: The context is the callback that subscribe_to_audio() made, which C++ holds while it calls this.
    let on_subscribe = unsafe { &*on_subscribe.cast::<F>() };
    on_subscribe(source);
}

unsafe extern "C" fn destroy<F>(on_subscribe: *mut c_void) {
    // SAFETY: C++ gives up the context, which subscribe_to_audio() made.
    drop(unsafe { Box::from_raw(on_subscribe.cast::<F>()) });
}

impl MediaStreamTrack {
    pub(crate) fn subscribe_to_audio<F: Fn(&RemoteLiveAudioSource) + 'static>(
        &self,
        on_subscribe: F,
    ) -> AudioSubscription {
        let on_subscribe = Box::into_raw(Box::new(on_subscribe)).cast();
        // SAFETY: The media is live, and C++ takes the callback.
        AudioSubscription(unsafe {
            web_track_media_subscribe_to_audio_source(self.media().as_ptr(), on_subscribe, call::<F>, destroy::<F>)
        })
    }
}
