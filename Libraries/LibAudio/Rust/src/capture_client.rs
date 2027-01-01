/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A connection to the AudioServer that records from its microphones and hears which devices it has. It belongs to the
//! thread that made it.

use crate::audio_devices::AudioDeviceInfo;
use crate::client_connection::AudioServerEnd;
use crate::ipc_types::audio_client::messages::{DevicesChanged, RecordStreamClosed, StreamLost};
use crate::ipc_types::audio_server::messages::{
    CreateRecordStream, CreateRecordStreamResponse, DestroyRecordStream, WatchDevices,
};
use crate::ipc_types::{audio_client, audio_server};
use crate::playback_group_id::PlaybackGroupId;
use crate::record_stream_failure::RecordStreamFailure;
use crate::shared_audio_frame_ring::SharedAudioFrameRingReader;
use ak::error::{Error, ErrorOr};
use ak::time::MonotonicTime;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libipc_rust::wire::{ByteString, EndpointMessage, Misbehavior};
use libipc_rust::{Connection, DispatcherSlot};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

// The server captures in fragments of this length, so there is no need to look more often.
const DELIVERY_PERIOD: std::time::Duration = std::time::Duration::from_millis(20);

// Consecutive frames, and when the first of them was captured.
pub struct CapturedAudio<'a> {
    pub interleaved_samples: &'a [f32],
    pub sample_rate: u32,
    pub channel_count: u8,
    pub captured_at: MonotonicTime,
}

// Called on a thread that serves the device alone.
pub type OnCapturedAudio = Box<dyn FnMut(&CapturedAudio<'_>) + Send>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioDeviceLists {
    pub inputs: Vec<AudioDeviceInfo>,
    pub outputs: Vec<AudioDeviceInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureEnd {
    // The server is gone. A new stream may carry on.
    Lost,
    // The permission to capture is gone.
    Revoked,
}

type OnEnd = Box<dyn FnOnce(CaptureEnd)>;
// Called with None once the server is gone.
type OnDevicesChanged = Box<dyn Fn(Option<AudioDeviceLists>)>;

// A stream of the server, which everyone who records from the device for the page shares once it is open.
struct SharedStream {
    device_id: ByteString,
    group: PlaybackGroupId,
    // None while the stream is opening.
    delivery: Option<Delivery>,
    holders: BTreeMap<u64, Option<OnEnd>>,
}

pub struct CaptureClient {
    connection: Arc<Connection<audio_client::Endpoint, audio_server::Endpoint>>,
    dispatcher: DispatcherSlot<audio_client::Endpoint, audio_server::Endpoint>,
    is_disconnected: Cell<bool>,
    on_devices_changed: OnDevicesChanged,
    newest_id: Cell<u64>,
    streams: RefCell<BTreeMap<u64, SharedStream>>,
}

impl CaptureClient {
    // `connect` gets the server's end of the connection to the AudioServer, or drops it if there is no server to be had.
    pub fn connect(
        connect: impl FnOnce(AudioServerEnd),
        on_devices_changed: impl Fn(Option<AudioDeviceLists>) + 'static,
    ) -> ErrorOr<Rc<Self>> {
        let (transport, server_end) = AudioServerEnd::with_transport_of_peer().map_err(Error::from)?;
        let client = Rc::new_cyclic(|client: &Weak<Self>| {
            let client = LoopBoundWeak::new(CoreEventLoop::current(), client.clone());
            let (connection, dispatcher) = DispatcherSlot::connect(transport, move || {
                client.post(|client| {
                    client
                        .dispatcher
                        .dispatch_arrived(&mut MessagesFromServer(Rc::clone(&client)));
                });
            });
            Self {
                connection,
                dispatcher,
                is_disconnected: Cell::new(false),
                on_devices_changed: Box::new(on_devices_changed),
                newest_id: Cell::new(0),
                streams: RefCell::default(),
            }
        });
        connect(server_end);
        Ok(client)
    }

    pub fn is_disconnected(&self) -> bool {
        self.is_disconnected.get()
    }

    // Closes the connection, as when the server goes away.
    pub fn disconnect(&self) {
        if !self.is_disconnected() {
            self.dispatcher.close();
            self.server_is_gone();
        }
    }

    fn post<Message: EndpointMessage<Endpoint = audio_server::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    // Has the server report its devices, now and on every change. Asked again, it reports them again.
    pub fn watch_devices(&self) {
        self.post(WatchDevices {});
    }

    // Records from the device with the ID, or from the default one for an empty ID, for the page that the group names.
    pub fn open_stream(
        self: &Rc<Self>,
        device_id: ByteString,
        group: PlaybackGroupId,
        on_captured_audio: OnCapturedAudio,
        on_opened: impl FnOnce(Result<RecordStream, RecordStreamFailure>) + 'static,
    ) {
        let id = self.newest_id.get().wrapping_add(1);
        self.newest_id.set(id);
        let mut streams = self.streams.borrow_mut();
        let open_stream = streams.iter_mut().find_map(|(stream_id, stream)| {
            let is_same = stream.device_id == device_id && stream.group == group;
            let delivery = stream.delivery.as_ref().filter(|_| is_same)?;
            Some((*stream_id, delivery, &mut stream.holders))
        });
        if let Some((stream_id, delivery, holders)) = open_stream {
            delivery.add_sink(id, on_captured_audio);
            holders.insert(id, None);
            drop(streams);
            on_opened(Ok(RecordStream {
                client: Rc::clone(self),
                stream_id,
                id,
            }));
            return;
        }

        let stream_id = id;
        streams.insert(
            stream_id,
            SharedStream {
                device_id: device_id.clone(),
                group,
                delivery: None,
                holders: BTreeMap::from([(id, None)]),
            },
        );
        drop(streams);
        let stream = RecordStream {
            client: Rc::clone(self),
            stream_id,
            id,
        };
        let request = CreateRecordStream {
            stream_id,
            device_id,
            group,
        };
        let result = self.connection.call_local(request, move |response| {
            on_opened(
                response
                    .map_err(|_| RecordStreamFailure::DeviceUnavailable)
                    .and_then(|response| stream.opened(response, on_captured_audio)),
            );
        });
        if let Err(unsent) = result {
            unsent.fail();
        }
    }

    pub fn open_stream_count(&self) -> usize {
        let streams = self.streams.borrow();
        let open_streams = streams.values().filter(|stream| stream.delivery.is_some());
        open_streams.map(|stream| stream.holders.len()).sum()
    }

    pub fn has_opening_stream(&self) -> bool {
        let streams = self.streams.borrow();
        streams.values().any(|stream| stream.delivery.is_none())
    }

    fn server_is_gone(&self) {
        self.is_disconnected.set(true);
        for stream in self.streams.take().into_values() {
            stream.end(CaptureEnd::Lost);
        }
        (self.on_devices_changed)(None);
    }
}

impl SharedStream {
    fn end(self, end: CaptureEnd) {
        // Nothing is delivered any more once the holders are told of the end.
        drop(self.delivery);
        for on_end in self.holders.into_values().flatten() {
            on_end(end);
        }
    }
}

struct MessagesFromServer(Rc<CaptureClient>);

impl audio_client::Handler for MessagesFromServer {
    fn stream_lost(&mut self, _: StreamLost) -> Result<(), Misbehavior> {
        Ok(())
    }

    fn devices_changed(&mut self, DevicesChanged { inputs, outputs }: DevicesChanged) -> Result<(), Misbehavior> {
        (self.0.on_devices_changed)(Some(AudioDeviceLists { inputs, outputs }));
        Ok(())
    }

    fn record_stream_closed(&mut self, message: RecordStreamClosed) -> Result<(), Misbehavior> {
        let stream = self.0.streams.borrow_mut().remove(&message.stream_id);
        if let Some(stream) = stream {
            stream.end(CaptureEnd::Revoked);
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.0.server_is_gone();
    }
}

// Has the AudioServer keep the microphone open for as long as this lives.
pub struct RecordStream {
    client: Rc<CaptureClient>,
    stream_id: u64,
    id: u64,
}

impl RecordStream {
    fn opened(
        self,
        response: CreateRecordStreamResponse,
        on_captured_audio: OnCapturedAudio,
    ) -> Result<Self, RecordStreamFailure> {
        let unavailable = RecordStreamFailure::DeviceUnavailable;
        let ring = response.ring.ok_or(response.failure.unwrap_or(unavailable))?;
        // FIXME: Support channel layouts beyond mono and stereo.
        let channel_count = u8::try_from(ring.channel_count()).map_err(|_| unavailable)?;
        if channel_count > 2 {
            return Err(unavailable);
        }
        let ring = SharedAudioFrameRingReader::create(ring).map_err(|_| unavailable)?;
        let delivery = Delivery::start(ring, channel_count).map_err(|_| unavailable)?;
        delivery.add_sink(self.id, on_captured_audio);
        match self.client.streams.borrow_mut().get_mut(&self.stream_id) {
            Some(stream) => stream.delivery = Some(delivery),
            None => return Err(unavailable),
        }
        Ok(self)
    }

    // Has the callback called if the stream ends before it is dropped.
    pub fn set_on_end(&self, on_end: impl FnOnce(CaptureEnd) + 'static) {
        if let Some(stream) = self.client.streams.borrow_mut().get_mut(&self.stream_id) {
            stream.holders.insert(self.id, Some(Box::new(on_end)));
        }
    }
}

impl Drop for RecordStream {
    fn drop(&mut self) {
        let mut streams = self.client.streams.borrow_mut();
        let Some(stream) = streams.get_mut(&self.stream_id) else {
            return;
        };
        let on_end = stream.holders.remove(&self.id);
        if let Some(delivery) = &stream.delivery {
            delivery.remove_sink(self.id);
        }
        let was_last = stream.holders.is_empty();
        let ended_stream = if was_last {
            streams.remove(&self.stream_id)
        } else {
            None
        };
        // What the callbacks hold may come back here as it is dropped.
        drop(streams);
        drop((ended_stream, on_end));
        if was_last {
            self.client.post(DestroyRecordStream {
                stream_id: self.stream_id,
            });
        }
    }
}

// Hands out what comes in through a ring, on a thread of its own. Dropping it, or removing a sink, waits for a callback
// that is running.
struct Delivery {
    sinks: Arc<Mutex<BTreeMap<u64, OnCapturedAudio>>>,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Delivery {
    fn start(ring: SharedAudioFrameRingReader, channel_count: u8) -> std::io::Result<Self> {
        let sinks = Arc::new(Mutex::new(BTreeMap::<u64, OnCapturedAudio>::new()));
        let sinks_of_thread = Arc::clone(&sinks);
        let (stop, stopped) = channel();
        let thread = std::thread::Builder::new()
            .name("Audio Capture".into())
            .spawn(move || {
                // NB: The thread still works at a lower class.
                let _ = ak::thread_qos::set_current_thread_qos(ak::thread_qos::ThreadQoS::UserInteractive, 0);
                let mut samples = Vec::new();
                let mut wait = DELIVERY_PERIOD;
                while stopped.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
                    let Some(captured_at) = ring.pop_captured(&mut samples) else {
                        wait = DELIVERY_PERIOD;
                        continue;
                    };
                    let audio = CapturedAudio {
                        interleaved_samples: &samples,
                        sample_rate: ring.sample_rate(),
                        channel_count,
                        captured_at,
                    };
                    for on_captured_audio in sinks_of_thread.lock().unwrap().values_mut() {
                        on_captured_audio(&audio);
                    }
                    // A pop stops where the frames stop following on from each other, so there may be more after it.
                    wait = std::time::Duration::ZERO;
                }
            })?;
        Ok(Self {
            sinks,
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    fn add_sink(&self, holder_id: u64, on_captured_audio: OnCapturedAudio) {
        self.sinks.lock().unwrap().insert(holder_id, on_captured_audio);
    }

    fn remove_sink(&self, holder_id: u64) {
        self.sinks.lock().unwrap().remove(&holder_id);
    }
}

impl Drop for Delivery {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(all(test, cpp_audio_test_support, unix))]
mod tests;
