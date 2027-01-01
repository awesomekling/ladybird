/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The process's view of the audio devices, which the AudioServer keeps current, and its way to the microphones, which
//! this process never opens itself. The server is watched from the first time somebody wants to know, and again after it
//! went away.

use core::cell::{Cell, RefCell};
use core::mem::ManuallyDrop;
use std::rc::Rc;
use std::sync::Arc;

use ak::Utf16String;
use libaudio_rust::capture_client::{AudioDeviceLists, CaptureClient, RecordStream};
use libaudio_rust::client_connection::ClientConnection;
use libaudio_rust::playback_group_id::PlaybackGroupId;
use libaudio_rust::record_stream_failure::RecordStreamFailure;
use libipc_rust::wire::ByteString;
use libweb_webaudio::audio_server_connection::{connect_to_audio_server, disconnect_audio_contexts};

use super::device_watch::DeviceWatch;
use super::track_audio::{AudioFrameFanout, AudioFrames};

#[derive(Default)]
struct AudioDevices {
    client: RefCell<Option<Rc<CaptureClient>>>,
    watch: DeviceWatch<AudioDeviceLists>,
    awaits_fresh_list: Cell<bool>,
}

// NB: Not destroyed as the thread exits, when what its connection needs may be gone.
thread_local! {
    static AUDIO_DEVICES: ManuallyDrop<AudioDevices> = ManuallyDrop::default();
}

impl AudioDevices {
    fn client(&self) -> Option<Rc<CaptureClient>> {
        let client = self.client.borrow().clone();
        if let Some(client) = client.filter(|client| !client.is_disconnected()) {
            return Some(client);
        }
        let client = CaptureClient::connect(connect_to_audio_server, |devices| {
            AUDIO_DEVICES.with(|audio_devices| audio_devices.devices_changed(devices));
        });
        let client = client.ok()?;
        self.client.replace(Some(Rc::clone(&client)));
        Some(client)
    }

    fn devices_changed(&self, devices: Option<AudioDeviceLists>) {
        let awaited_fresh_list = self.awaits_fresh_list.replace(false);
        if let Some(devices) = devices {
            self.watch.report(devices);
            return;
        }
        // The last list stands until there is a server with a new one, but whoever waits for a list has to hear that
        // none will come.
        if awaited_fresh_list || !self.watch.has_list.get() {
            self.watch.report_unchanged();
        }
        self.watch.is_watching.set(false);
    }

    fn ensure_watching(&self) {
        // A process with no server to reach never hears of any devices.
        if !ClientConnection::has_server_connector() || self.watch.is_watching.replace(true) {
            return;
        }
        match self.client() {
            Some(client) => client.watch_devices(),
            None => self.devices_changed(None),
        }
    }
}

fn with_watched_devices<R>(read: impl FnOnce(&AudioDevices) -> R) -> R {
    AUDIO_DEVICES.with(|audio_devices| {
        audio_devices.ensure_watching();
        read(audio_devices)
    })
}

pub(super) fn has_audio_device_list() -> bool {
    with_watched_devices(|audio_devices| audio_devices.watch.has_list.get())
}

pub(super) fn audio_devices() -> AudioDeviceLists {
    with_watched_devices(|audio_devices| audio_devices.watch.devices.borrow().clone())
}

/// Has the server report its list again. False when there is no server to ask, so no report will come.
pub(super) fn request_fresh_audio_device_list() -> bool {
    with_watched_devices(|audio_devices| {
        let client = audio_devices.client.borrow().clone();
        let Some(client) = client.filter(|client| !client.is_disconnected()) else {
            return false;
        };
        client.watch_devices();
        audio_devices.awaits_fresh_list.set(true);
        true
    })
}

pub(super) fn add_audio_device_list_listener(listener: impl Fn() + 'static) -> u64 {
    with_watched_devices(|audio_devices| audio_devices.watch.add_listener(listener))
}

pub(super) fn remove_audio_device_list_listener(listener_id: u64) {
    AUDIO_DEVICES.with(|audio_devices| audio_devices.watch.remove_listener(listener_id));
}

/// Has the fanout take what the microphone with the ID records, or the default one for an empty ID, for the page that
/// the group names, for as long as the stream lives.
pub(super) fn open_microphone(
    device_id: &Utf16String,
    page: PlaybackGroupId,
    fanout: Arc<AudioFrameFanout>,
    on_opened: impl FnOnce(Result<RecordStream, RecordStreamFailure>) + 'static,
) {
    let Some(client) = AUDIO_DEVICES.with(|audio_devices| audio_devices.client()) else {
        on_opened(Err(RecordStreamFailure::DeviceUnavailable));
        return;
    };
    client.open_stream(
        ByteString(device_id.to_utf8().into_bytes()),
        page,
        // NB: Only the fanout is held here: the GC may reap the track while the audio of it is on its way.
        Box::new(move |audio| {
            fanout.deliver(AudioFrames {
                interleaved_samples: audio.interleaved_samples,
                channel_count: audio.channel_count,
                sample_rate: audio.sample_rate,
                captured_at: audio.captured_at,
            });
        }),
        on_opened,
    );
}

pub(crate) fn microphone_is_opening_for_testing() -> bool {
    AUDIO_DEVICES.with(|audio_devices| {
        let client = audio_devices.client.borrow();
        client.as_ref().is_some_and(|client| client.has_opening_stream())
    })
}

pub(crate) fn microphone_stream_count_for_testing() -> u64 {
    AUDIO_DEVICES.with(|audio_devices| {
        let client = audio_devices.client.borrow();
        client.as_ref().map_or(0, |client| client.open_stream_count() as u64)
    })
}

/// Closes every connection of the process to the AudioServer, as a crash of the server would.
pub(crate) fn disconnect_audio_server_for_testing() {
    let client = AUDIO_DEVICES.with(|audio_devices| audio_devices.client.borrow().clone());
    if let Some(client) = client {
        client.disconnect();
    }
    disconnect_audio_contexts();
}
