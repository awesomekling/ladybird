/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The process's connection to the CameraServer, which opens the cameras this process may not, and its view of the
//! cameras, which the server keeps current from the first time somebody wants to know. Until the Browser says the tab may
//! capture, the server tells only whether there is a camera, as one device with no name.

use core::cell::{Cell, RefCell};
use core::mem::ManuallyDrop;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use ak::Utf16String;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::LoopBoundWeak;
use libipc_rust::transport::Transport;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, with_transport_handle_for_cpp};
use libipc_rust::wire::{ByteString, EndpointMessage, Misbehavior};
use libipc_rust::{ChannelEnd, Connection, DispatcherSlot};

use crate::ipc_types::camera_client::messages::{CaptureStreamEnded, DevicesChanged};
use crate::ipc_types::camera_client::{self, messages::CaptureStreamClosed};
use crate::ipc_types::camera_server::messages::{
    AttachCaptureStreamReader, CreateCaptureStream, CreateCaptureStreamResponse, DestroyCaptureStream, WatchDevices,
};
use crate::ipc_types::{
    Camera_CaptureFailure as CaptureFailure, Camera_DeviceInfo as DeviceInfo, Camera_StreamRequest as StreamRequest,
    camera_server,
};

unsafe extern "C" {
    /// Has the Browser connect the client to the CameraServer, and drop it if there is no server to be had. False if this
    /// process has no way to reach the Browser.
    fn web_camera_server_connect(client: FfiTransportHandle) -> bool;
}

/// What a stream asks for at most, and what the server gives at most.
const MAXIMUM_PICTURE_DIMENSION: u32 = 4096;

type OnGone = Box<dyn FnOnce()>;

struct CameraServer {
    connection: Arc<Connection<camera_client::Endpoint, camera_server::Endpoint>>,
    dispatcher: DispatcherSlot<camera_client::Endpoint, camera_server::Endpoint>,
    newest_stream_id: Cell<u64>,
    /// The streams that are opening or open, with what to call once the camera or the server is gone.
    streams: RefCell<BTreeMap<u64, Option<OnGone>>>,
}

#[derive(Default)]
struct Cameras {
    /// Connected to on first use, and again after the server went away.
    server: RefCell<Option<Rc<CameraServer>>>,
    devices: RefCell<Vec<DeviceInfo>>,
    has_device_list: Cell<bool>,
    is_watching: Cell<bool>,
    listeners: RefCell<BTreeMap<u64, Rc<dyn Fn()>>>,
    newest_listener_id: Cell<u64>,
}

// NB: Not destroyed as the thread exits, when what its connection needs may be gone.
thread_local! {
    static CAMERAS: ManuallyDrop<Cameras> = ManuallyDrop::default();
}

impl Cameras {
    fn server(&self) -> Option<Rc<CameraServer>> {
        if let Some(server) = &*self.server.borrow() {
            return Some(Rc::clone(server));
        }
        let server = CameraServer::connect()?;
        *self.server.borrow_mut() = Some(Rc::clone(&server));
        Some(server)
    }

    fn report(&self, devices: Vec<DeviceInfo>) {
        *self.devices.borrow_mut() = devices;
        self.has_device_list.set(true);

        // NB: A listener may add or remove others as it hears.
        let listener_ids: Vec<u64> = self.listeners.borrow().keys().copied().collect();
        for listener_id in listener_ids {
            let listener = self.listeners.borrow().get(&listener_id).cloned();
            if let Some(listener) = listener {
                listener();
            }
        }
    }
}

impl CameraServer {
    fn connect() -> Option<Rc<Self>> {
        let (transport, server_end) = ChannelEnd::<{ camera_server::ENDPOINT_MAGIC }>::with_transport_of_peer().ok()?;
        let mut is_connecting = false;
        with_transport_handle_for_cpp(server_end.into(), |client| {
            // SAFETY: The handle owns what it names, and C++ takes it over.
            is_connecting = unsafe { web_camera_server_connect(client) };
        });
        is_connecting.then(|| Self::new(transport))
    }

    fn new(transport: Transport) -> Rc<Self> {
        Rc::new_cyclic(|server: &Weak<Self>| {
            let server = LoopBoundWeak::new(CoreEventLoop::current(), server.clone());
            let (connection, dispatcher) = DispatcherSlot::connect(transport, move || {
                server.post(|server| {
                    server
                        .dispatcher
                        .dispatch_arrived(&mut MessagesFromServer(Rc::clone(&server)));
                });
            });
            Self {
                connection,
                dispatcher,
                newest_stream_id: Cell::new(0),
                streams: RefCell::default(),
            }
        })
    }

    /// Sends the message, or drops it if the server is gone.
    fn post<Message: EndpointMessage<Endpoint = camera_server::Endpoint>>(&self, message: Message) {
        let _ = self.connection.post(message);
    }

    fn stream_is_gone(&self, stream_id: u64) {
        let on_gone = self.streams.borrow_mut().remove(&stream_id).flatten();
        if let Some(on_gone) = on_gone {
            on_gone();
        }
    }
}

struct MessagesFromServer(Rc<CameraServer>);

impl camera_client::Handler for MessagesFromServer {
    fn devices_changed(&mut self, message: DevicesChanged) -> Result<(), Misbehavior> {
        CAMERAS.with(|cameras| cameras.report(message.devices));
        Ok(())
    }

    fn capture_stream_closed(&mut self, message: CaptureStreamClosed) -> Result<(), Misbehavior> {
        self.0.stream_is_gone(message.stream_id);
        Ok(())
    }

    fn capture_stream_ended(&mut self, message: CaptureStreamEnded) -> Result<(), Misbehavior> {
        self.0.stream_is_gone(message.stream_id);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        CAMERAS.with(|cameras| {
            cameras.server.take();
            for on_gone in self.0.streams.take().into_values().flatten() {
                on_gone();
            }
            // The cameras went with the server; the next to look for them starts another.
            if cameras.is_watching.replace(false) {
                cameras.report(Vec::new());
            }
        });
    }
}

/// A stream of the CameraServer, which keeps the camera open for as long as this lives.
pub(super) struct CameraStream {
    server: Rc<CameraServer>,
    id: u64,
}

impl CameraStream {
    /// Opens the camera with the ID, or the default one for an empty ID, for a page that may capture, and calls
    /// `on_opened` with what the camera gives, which is the closest it can do to the request.
    pub(super) fn open(
        device_id: &Utf16String,
        page_id: u64,
        request: &StreamRequest,
        on_opened: impl FnOnce(Result<(Self, StreamRequest), CaptureFailure>) + 'static,
    ) {
        let Some(server) = CAMERAS.with(|cameras| cameras.server()) else {
            on_opened(Err(CaptureFailure::DeviceUnavailable));
            return;
        };

        let id = server.newest_stream_id.get() + 1;
        server.newest_stream_id.set(id);
        server.streams.borrow_mut().insert(id, None);
        let stream = Self {
            server: Rc::clone(&server),
            id,
        };
        let request = CreateCaptureStream {
            stream_id: id,
            device_id: ByteString(device_id.to_utf8().into_bytes()),
            // NB: The UI process takes the label of a camera stream for the ID of the page it captures for.
            page_label: page_id,
            request: StreamRequest {
                width: request.width.min(MAXIMUM_PICTURE_DIMENSION),
                height: request.height.min(MAXIMUM_PICTURE_DIMENSION),
                frame_rate: request.frame_rate,
            },
        };
        let result = server.connection.call_local(request, move |response| {
            on_opened(response.map_or(Err(CaptureFailure::DeviceUnavailable), |response| {
                stream.opened(&response)
            }));
        });
        if let Err(unsent) = result {
            unsent.fail();
        }
    }

    fn opened(self, response: &CreateCaptureStreamResponse) -> Result<(Self, StreamRequest), CaptureFailure> {
        if let Some(failure) = response.failure {
            return Err(failure);
        }
        let is_valid = |dimension| (1..=MAXIMUM_PICTURE_DIMENSION).contains(&dimension);
        if !is_valid(response.width) || !is_valid(response.height) {
            return Err(CaptureFailure::DeviceUnavailable);
        }
        let settings = StreamRequest {
            width: response.width,
            height: response.height,
            frame_rate: response.frame_rate,
        };
        Ok((self, settings))
    }

    /// Has the callback called once if the camera or its server goes away, or the permission to capture does, before the
    /// stream is dropped.
    pub(super) fn set_on_gone(&self, on_gone: impl FnOnce() + 'static) {
        if let Some(stream) = self.server.streams.borrow_mut().get_mut(&self.id) {
            *stream = Some(Box::new(on_gone));
        }
    }

    /// The reader, the end of a picture feed, replaces the one attached before.
    pub(super) fn attach_reader(
        &self,
        reader: ChannelEnd<{ libmedia_rust::ipc_types::picture_feed_server::ENDPOINT_MAGIC }>,
    ) {
        self.server.post(AttachCaptureStreamReader {
            stream_id: self.id,
            reader,
        });
    }
}

impl Drop for CameraStream {
    fn drop(&mut self) {
        let stream = self.server.streams.borrow_mut().remove(&self.id);
        if stream.is_some() {
            self.server.post(DestroyCaptureStream { stream_id: self.id });
        }
    }
}

/// Starts watching the cameras, launching the server on first use. Pages that never look for cameras need no server.
pub(super) fn ensure_watching_cameras() {
    CAMERAS.with(|cameras| {
        if cameras.is_watching.get() {
            return;
        }
        // A process with no server to reach has no cameras.
        let Some(server) = cameras.server() else {
            cameras.report(Vec::new());
            return;
        };
        // A list kept from a server that went away is not the new server's.
        cameras.has_device_list.set(false);
        cameras.is_watching.set(true);
        server.post(WatchDevices {});
    });
}

pub(super) fn has_camera_list() -> bool {
    CAMERAS.with(|cameras| cameras.has_device_list.get())
}

/// Empty until some page of the process has looked for a camera.
pub(super) fn cameras() -> Vec<DeviceInfo> {
    CAMERAS.with(|cameras| cameras.devices.borrow().clone())
}

/// Has the server report its list again. False when there is no server to ask, so no report will come.
pub(super) fn request_fresh_camera_list() -> bool {
    CAMERAS.with(|cameras| {
        let server = cameras.server.borrow().clone();
        let Some(server) = server.filter(|_| cameras.is_watching.get()) else {
            return false;
        };
        server.post(WatchDevices {});
        true
    })
}

pub(super) fn add_camera_list_listener(listener: impl Fn() + 'static) -> u64 {
    CAMERAS.with(|cameras| {
        let listener_id = cameras.newest_listener_id.get() + 1;
        cameras.newest_listener_id.set(listener_id);
        cameras.listeners.borrow_mut().insert(listener_id, Rc::new(listener));
        listener_id
    })
}

pub(super) fn remove_camera_list_listener(listener_id: u64) {
    let listener = CAMERAS.with(|cameras| cameras.listeners.borrow_mut().remove(&listener_id));
    drop(listener);
}

pub(crate) fn camera_stream_count_for_testing() -> u32 {
    CAMERAS.with(|cameras| {
        let server = cameras.server.borrow();
        server.as_ref().map_or(0, |server| server.streams.borrow().len() as u32)
    })
}
