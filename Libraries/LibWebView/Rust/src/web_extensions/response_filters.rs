/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The response filters of webRequest.filterResponseData(): the Hub passes the body of a response between RequestServer
//! and the extensions that filter it.
//!
//! RequestServer takes one filter for each response, a stream, and the Hub chains the filters of the extensions on it,
//! its links. The link that was attached last gets the body first, and what it writes is the input of the link that was
//! attached before it. What the link that was attached first writes goes to RequestServer.
//!
//! An extension's process is not trusted: the Hub bounds what each extension may have it hold, over all of its
//! processes, and a link that breaks the rules ends as if it disconnected.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;

use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;

/// The most body bytes that go to an extension in one message.
pub const CHUNK_SIZE: usize = 64 * 1024;
/// The most body bytes that an extension was sent and did not take yet, over all of its filters.
pub const MAX_IN_FLIGHT_PER_EXTENSION: usize = 8 * 1024 * 1024;
/// The longest write.
pub const MAX_WRITE_SIZE: usize = 32 * 1024 * 1024;
/// The most bytes that wait in the Hub for one filter.
pub const MAX_QUEUED_PER_FILTER: usize = 32 * 1024 * 1024;
/// The most bytes that wait in the Hub for the filters of one extension.
pub const MAX_QUEUED_PER_EXTENSION: usize = 128 * 1024 * 1024;
/// The most of its input that a filter of a chain keeps until it first writes, as RequestServer does for one filter.
pub const MAX_ORIGINAL_COPY_SIZE: usize = 16 * 1024 * 1024;
pub const MAX_FILTERS_PER_EXTENSION: usize = 512;
pub const MAX_FILTERS: usize = 4096;

/// The error of a filter that could not start or that failed.
pub const INVALID_REQUEST_ID: &str = "Invalid request ID";
/// The error of a filter whose response is a redirect.
pub const CHANNEL_REDIRECTED: &str = "Channel redirected";

/// A filter of RequestServer, which names a stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct StreamKey {
    server: u64,
    filter: u64,
}

/// What the Hub is to tell RequestServer of a filter, as RequestServerControl.ipc names it.
#[derive(Debug, PartialEq, Eq)]
pub enum ServerCommand {
    Write(Vec<u8>),
    Acknowledge(u32),
    Close,
    Disconnect,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// More of the input of the link, for its ondata.
    Deliver { link: u64, data: Vec<u8> },
    /// The link ends: onstop without an error, onerror with one.
    End { link: u64, error: Option<&'static str> },
    /// The link is gone, so the Hub forgets what it keeps for it.
    Forget { link: u64 },
    ToServer {
        server: u64,
        filter: u64,
        command: ServerCommand,
    },
}

/// What a link asks for, as the renderer sends it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Write,
    Acknowledge,
    Close,
    Disconnect,
}

impl Command {
    fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::Write,
            2 => Self::Acknowledge,
            3 => Self::Close,
            4 => Self::Disconnect,
            _ => return None,
        })
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Usage {
    filters: usize,
    in_flight: usize,
    queued: usize,
}

struct Link {
    id: u64,
    extension: String,
    /// What waits to go to the extension.
    input: VecDeque<Vec<u8>>,
    input_length: usize,
    in_flight: usize,
    input_ended: bool,
    told_input_ended: bool,
    has_written: bool,
    /// Of a link of a chain: all of its input, until it first writes, which goes on in its place if it goes away
    /// without having written.
    original: Option<Vec<u8>>,
}

impl Link {
    fn queued(&self) -> usize {
        self.input_length + self.original.as_ref().map_or(0, Vec::len)
    }
}

struct Stream {
    /// The request whose next filter joins this stream, until the body starts.
    pending_request: Option<u64>,
    /// The links, the one that was attached first first.
    links: Vec<Link>,
    /// The bytes that RequestServer sent and the Hub did not acknowledge yet.
    server_unacknowledged: usize,
}

#[derive(Default)]
pub struct ResponseFilters {
    streams: HashMap<StreamKey, Stream>,
    links: HashMap<u64, StreamKey>,
    usage: HashMap<String, Usage>,
    next_id: u64,
    actions: Vec<Action>,
}

/// The outcome of an attach: the link, and the filter to ask RequestServer for with the decision of the event, if the
/// link starts a stream.
#[derive(Debug, PartialEq, Eq)]
pub struct Attached {
    pub link: u64,
    pub new_server_filter: Option<u64>,
}

impl ResponseFilters {
    fn usage_of(&mut self, extension: &str) -> &mut Usage {
        self.usage.entry(extension.to_owned()).or_default()
    }

    /// Attaches a filter of the extension to the response of the request with the ID that the Hub gave it, from
    /// RequestServer with the ID. The caller checked that the extension may filter it, and that the request waits for
    /// a decision. Returns None if the extension, or all of them, have as many filters as they may.
    pub fn attach(&mut self, server: u64, request_id: u64, extension: &str) -> Option<Attached> {
        if self.links.len() >= MAX_FILTERS
            || self
                .usage
                .get(extension)
                .is_some_and(|usage| usage.filters >= MAX_FILTERS_PER_EXTENSION)
        {
            return None;
        }
        let existing = self
            .streams
            .iter()
            .find(|(key, stream)| key.server == server && stream.pending_request == Some(request_id))
            .map(|(key, _)| *key);
        let (key, new_server_filter) = match existing {
            Some(key) => (key, None),
            None => {
                self.next_id += 1;
                let key = StreamKey {
                    server,
                    filter: self.next_id,
                };
                self.streams.insert(
                    key,
                    Stream {
                        pending_request: Some(request_id),
                        links: Vec::new(),
                        server_unacknowledged: 0,
                    },
                );
                (key, Some(key.filter))
            }
        };
        self.next_id += 1;
        let link = self.next_id;
        self.usage_of(extension).filters += 1;
        self.links.insert(link, key);
        self.streams.get_mut(&key)?.links.push(Link {
            id: link,
            extension: extension.to_owned(),
            input: VecDeque::new(),
            input_length: 0,
            in_flight: 0,
            input_ended: false,
            told_input_ended: false,
            has_written: false,
            original: None,
        });
        Some(Attached {
            link,
            new_server_filter,
        })
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }

    /// The body starts. Returns false if no link is left, so that the filter of RequestServer was disconnected.
    fn start(&mut self, key: StreamKey) -> bool {
        let Some(stream) = self.streams.get_mut(&key) else {
            return false;
        };
        if stream.pending_request.take().is_some() && stream.links.len() > 1 {
            // NB: Each link of a chain keeps its input until it writes, so that a link that goes away without having
            //     written does not take the start of the body with it. RequestServer keeps it for a link of its own.
            for link in &mut stream.links {
                link.original = Some(Vec::new());
            }
        }
        if stream.links.is_empty() {
            self.streams.remove(&key);
            self.tell_server(key, ServerCommand::Disconnect);
            return false;
        }
        true
    }

    /// RequestServer sent more of the body.
    pub fn server_data(&mut self, server: u64, filter: u64, data: Vec<u8>) {
        let key = StreamKey { server, filter };
        if !self.start(key) {
            return;
        }
        let Some(stream) = self.streams.get_mut(&key) else {
            return;
        };
        stream.server_unacknowledged += data.len();
        let outermost = stream.links.len() - 1;
        if !data.is_empty() {
            self.give_input(key, outermost, data);
        }
        self.pump(key);
    }

    /// RequestServer sent all of the body.
    pub fn server_finished(&mut self, server: u64, filter: u64) {
        let key = StreamKey { server, filter };
        if !self.start(key) {
            return;
        }
        if let Some(outermost) = self.streams.get_mut(&key).and_then(|stream| stream.links.last_mut()) {
            outermost.input_ended = true;
        }
        self.pump(key);
    }

    /// RequestServer ended the filter without the whole body.
    pub fn server_failed(&mut self, server: u64, filter: u64, redirected: bool) {
        let error = if redirected {
            CHANNEL_REDIRECTED
        } else {
            INVALID_REQUEST_ID
        };
        self.end_stream(StreamKey { server, filter }, error);
    }

    /// RequestServer went away, with each of its filters.
    pub fn server_went_away(&mut self, server: u64) {
        let keys: Vec<_> = self
            .streams
            .keys()
            .filter(|key| key.server == server)
            .copied()
            .collect();
        for key in keys {
            self.end_stream(key, INVALID_REQUEST_ID);
        }
    }

    /// Ends each link of the stream with the error, and forgets the stream. RequestServer is told nothing.
    fn end_stream(&mut self, key: StreamKey, error: &'static str) {
        let Some(stream) = self.streams.remove(&key) else {
            return;
        };
        for link in stream.links {
            self.actions.push(Action::End {
                link: link.id,
                error: Some(error),
            });
            self.forget_link(&link);
        }
    }

    fn forget_link(&mut self, link: &Link) {
        self.links.remove(&link.id);
        let usage = self.usage_of(&link.extension);
        usage.filters -= 1;
        usage.in_flight -= link.in_flight;
        usage.queued -= link.queued();
        if *usage == Usage::default() {
            self.usage.remove(&link.extension);
        }
        self.actions.push(Action::Forget { link: link.id });
    }

    fn tell_server(&mut self, key: StreamKey, command: ServerCommand) {
        self.actions.push(Action::ToServer {
            server: key.server,
            filter: key.filter,
            command,
        });
    }

    /// The link's extension asks for the command. Commands for a link that ended are dropped, as the extension may not
    /// have learned of its end yet.
    pub fn command(&mut self, link: u64, command: Command, argument: u64, data: Vec<u8>) {
        let Some(&key) = self.links.get(&link) else {
            return;
        };
        let Some((index, has_started)) = self.streams.get(&key).and_then(|stream| {
            Some((
                stream.links.iter().position(|candidate| candidate.id == link)?,
                stream.pending_request.is_none(),
            ))
        }) else {
            return;
        };
        // NB: A link has nothing to write, take or close before the body starts, which RequestServer does not filter
        //     until it learns of the filter with the decision.
        if !has_started {
            if matches!(command, Command::Close | Command::Disconnect) {
                self.remove_link(key, index);
            }
            return;
        }
        match command {
            Command::Write => self.write(key, index, data),
            Command::Acknowledge => self.acknowledge(key, index, argument),
            Command::Close => self.close(key, index),
            Command::Disconnect => self.remove_link(key, index),
        }
    }

    /// The link's extension, process or document went away, so the rest of the body goes on without it.
    pub fn drop_link(&mut self, link: u64) {
        let Some(&key) = self.links.get(&link) else {
            return;
        };
        if let Some(index) = self
            .streams
            .get(&key)
            .and_then(|stream| stream.links.iter().position(|candidate| candidate.id == link))
        {
            self.remove_link(key, index);
        }
    }

    /// The link fails: its extension learns of the error, and the rest of the body goes on as if it had disconnected.
    fn fail(&mut self, key: StreamKey, index: usize) {
        let link = self.streams[&key].links[index].id;
        self.actions.push(Action::End {
            link,
            error: Some(INVALID_REQUEST_ID),
        });
        self.remove_link(key, index);
    }

    fn give_input(&mut self, key: StreamKey, index: usize, data: Vec<u8>) {
        let Some(link) = self
            .streams
            .get_mut(&key)
            .and_then(|stream| stream.links.get_mut(index))
        else {
            return;
        };
        if link.input_ended {
            return;
        }
        let length = data.len();
        let mut copied = 0;
        if let Some(original) = &mut link.original {
            original.extend_from_slice(&data);
            copied = length;
        }
        let copy_is_over_cap = link
            .original
            .as_ref()
            .is_some_and(|original| original.len() > MAX_ORIGINAL_COPY_SIZE);
        link.input_length += length;
        link.input.push_back(data);
        let extension = link.extension.clone();
        let usage = self.usage_of(&extension);
        usage.queued += length + copied;
        if copied > 0 && (copy_is_over_cap || usage.queued > MAX_QUEUED_PER_EXTENSION) {
            self.fail(key, index);
        }
    }

    fn write(&mut self, key: StreamKey, index: usize, data: Vec<u8>) {
        if data.len() > MAX_WRITE_SIZE {
            return self.fail(key, index);
        }
        let Some(stream) = self.streams.get_mut(&key) else {
            return;
        };
        let link = &mut stream.links[index];
        link.has_written = true;
        let dropped = link.original.take().map_or(0, |original| original.len());
        let extension = link.extension.clone();
        self.usage_of(&extension).queued -= dropped;
        if data.is_empty() {
            return;
        }
        if index == 0 {
            return self.tell_server(key, ServerCommand::Write(data));
        }
        let downstream = &self.streams[&key].links[index - 1];
        let downstream_queued = self.usage.get(&downstream.extension).map_or(0, |usage| usage.queued);
        if downstream.input_length + data.len() > MAX_QUEUED_PER_FILTER
            || downstream_queued + data.len() > MAX_QUEUED_PER_EXTENSION
        {
            return self.fail(key, index);
        }
        self.give_input(key, index - 1, data);
        self.pump(key);
    }

    fn acknowledge(&mut self, key: StreamKey, index: usize, byte_count: u64) {
        let Some(stream) = self.streams.get_mut(&key) else {
            return;
        };
        let link = &mut stream.links[index];
        let Some(taken) = usize::try_from(byte_count)
            .ok()
            .filter(|byte_count| *byte_count <= link.in_flight)
        else {
            return self.fail(key, index);
        };
        link.in_flight -= taken;
        let extension = link.extension.clone();
        self.usage_of(&extension).in_flight -= taken;
        // NB: The extension may now be sent more for any of its filters.
        let keys: Vec<_> = self
            .streams
            .iter()
            .filter(|(_, stream)| stream.links.iter().any(|link| link.extension == extension))
            .map(|(key, _)| *key)
            .collect();
        for key in keys {
            self.pump(key);
        }
    }

    /// The link's output ends, and with it the input of the link before it, or the response. The links after it have
    /// no use any more, and end as the response they filter ended.
    fn close(&mut self, key: StreamKey, index: usize) {
        if index == 0 {
            self.tell_server(key, ServerCommand::Close);
        }
        let Some(stream) = self.streams.get_mut(&key) else {
            return;
        };
        let removed: Vec<_> = stream.links.drain(index..).collect();
        if let Some(downstream) = stream.links.last_mut() {
            downstream.input_ended = true;
        } else {
            self.streams.remove(&key);
        }
        for (offset, link) in removed.iter().enumerate() {
            if offset > 0 {
                self.actions.push(Action::End {
                    link: link.id,
                    error: None,
                });
            }
            self.forget_link(link);
        }
        self.pump(key);
    }

    /// Removes the link, whose input goes on as if it had never been attached: all of it if the link never wrote, else
    /// what it was not sent yet.
    fn remove_link(&mut self, key: StreamKey, index: usize) {
        let Some(stream) = self.streams.get_mut(&key) else {
            return;
        };
        let has_started = stream.pending_request.is_none();
        let mut link = stream.links.remove(index);
        let is_last = stream.links.is_empty();
        let queued = link.queued();
        let rest = match link.original.take() {
            Some(original) if !link.has_written => Some(original),
            _ => None,
        };
        let rest_is_original = rest.is_some();
        let rest = rest.unwrap_or_else(|| link.input.drain(..).flatten().collect());
        link.input_length = 0;
        let input_ended = link.input_ended;
        // NB: The link gives up what it held, which counts for the link it goes to from here.
        let usage = self.usage_of(&link.extension);
        usage.queued -= queued;
        self.forget_link(&link);
        if is_last {
            if !has_started {
                // NB: RequestServer learns of the filter with the decision, and the stream ends once the body starts.
                return;
            }
            self.streams.remove(&key);
            // NB: RequestServer gives its own copy of the original body if nothing was written to it.
            if (rest_is_original || link.has_written) && !rest.is_empty() {
                self.tell_server(key, ServerCommand::Write(rest));
            }
            return self.tell_server(key, ServerCommand::Disconnect);
        }
        if index == 0 {
            if !rest.is_empty() {
                self.tell_server(key, ServerCommand::Write(rest));
            }
        } else if let Some(downstream) = self.streams.get_mut(&key).map(|stream| &mut stream.links[index - 1]) {
            // NB: The bytes move on whatever the caps, as they were within them where they were.
            let length = rest.len();
            let copied = downstream.original.as_mut().map_or(0, |original| {
                original.extend_from_slice(&rest);
                length
            });
            if length > 0 {
                downstream.input.push_back(rest);
                downstream.input_length += length;
            }
            downstream.input_ended |= input_ended;
            let extension = downstream.extension.clone();
            self.usage_of(&extension).queued += length + copied;
        }
        self.pump(key);
    }

    /// Sends each link what the caps let it have, tells the links whose input ended, and acknowledges what left the
    /// link that RequestServer feeds.
    fn pump(&mut self, key: StreamKey) {
        let Some(stream) = self.streams.get_mut(&key) else {
            return;
        };
        for link in &mut stream.links {
            let usage = self.usage.entry(link.extension.clone()).or_default();
            while let Some(front) = link.input.front_mut() {
                let room = MAX_IN_FLIGHT_PER_EXTENSION.saturating_sub(usage.in_flight);
                if room == 0 {
                    break;
                }
                let length = front.len().min(CHUNK_SIZE).min(room);
                let data = if length == front.len() {
                    link.input.pop_front().unwrap_or_default()
                } else {
                    let rest = front.split_off(length);
                    std::mem::replace(front, rest)
                };
                link.input_length -= length;
                link.in_flight += length;
                usage.queued -= length;
                usage.in_flight += length;
                self.actions.push(Action::Deliver { link: link.id, data });
            }
            // NB: A link learns that its input ended once it was sent all of it, which it then writes and closes.
            if link.input_ended && link.input.is_empty() && !link.told_input_ended {
                link.told_input_ended = true;
                self.actions.push(Action::End {
                    link: link.id,
                    error: None,
                });
            }
        }
        let undelivered = stream.links.last().map_or(0, |link| link.input_length);
        let acknowledged = stream.server_unacknowledged.saturating_sub(undelivered);
        if acknowledged > 0 {
            stream.server_unacknowledged -= acknowledged;
            // NB: RequestServer sends at most 1 MiB that it was not told of.
            self.tell_server(
                key,
                ServerCommand::Acknowledge(u32::try_from(acknowledged).unwrap_or(u32::MAX)),
            );
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.streams.is_empty() && self.links.is_empty() && self.usage.is_empty()
    }
}

thread_local! {
    // NB: The Hub passes the bodies on its main thread.
    static FILTERS: RefCell<ResponseFilters> = RefCell::default();
}

/// Where the Hub sends what the filters ask for.
#[repr(C)]
pub struct FfiResponseFilterSink {
    pub ctx: *mut c_void,
    pub deliver: unsafe extern "C" fn(ctx: *mut c_void, link: u64, data: FfiBytes),
    /// An empty error is none.
    pub end: unsafe extern "C" fn(ctx: *mut c_void, link: u64, error: FfiBytes),
    pub forget: unsafe extern "C" fn(ctx: *mut c_void, link: u64),
    /// The command is 1 to write the data, 2 to acknowledge the count, 3 to close, and 4 to disconnect.
    pub to_server:
        unsafe extern "C" fn(ctx: *mut c_void, server: u64, filter: u64, command: u8, count: u32, data: FfiBytes),
}

fn with_filters(sink: &FfiResponseFilterSink, steps: impl FnOnce(&mut ResponseFilters)) {
    let actions = FILTERS.with_borrow_mut(|filters| {
        steps(filters);
        filters.take_actions()
    });
    // NB: The sink sends messages, which reach no filter before the next call.
    for action in actions {
        // SAFETY: The caller passes a sink that may be called with its context.
        unsafe {
            match action {
                Action::Deliver { link, data } => (sink.deliver)(sink.ctx, link, FfiBytes::from_slice(&data)),
                Action::End { link, error } => {
                    (sink.end)(
                        sink.ctx,
                        link,
                        FfiBytes::from_slice(error.unwrap_or_default().as_bytes()),
                    );
                }
                Action::Forget { link } => (sink.forget)(sink.ctx, link),
                Action::ToServer {
                    server,
                    filter,
                    command,
                } => {
                    let (command, count, data) = match command {
                        ServerCommand::Write(data) => (1, 0, data),
                        ServerCommand::Acknowledge(count) => (2, count, Vec::new()),
                        ServerCommand::Close => (3, 0, Vec::new()),
                        ServerCommand::Disconnect => (4, 0, Vec::new()),
                    };
                    (sink.to_server)(sink.ctx, server, filter, command, count, FfiBytes::from_slice(&data));
                }
            }
        }
    }
}

/// Attaches a filter of the extension, see ResponseFilters::attach(). Returns false if it may not have another.
/// Gives the link, and the filter of RequestServer to ask for, or 0 if the link joins a stream that has one.
///
/// # Safety
/// `extension` must lend its bytes for the call, and `link` and `new_server_filter` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_attach(
    server: u64,
    request_id: u64,
    extension: FfiBytes,
    link: *mut u64,
    new_server_filter: *mut u64,
) -> bool {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let extension = unsafe { extension.to_string_lossy() };
        let Some(attached) = FILTERS.with_borrow_mut(|filters| filters.attach(server, request_id, &extension)) else {
            return false;
        };
        // SAFETY: The caller passes writable pointers.
        unsafe {
            *link = attached.link;
            *new_server_filter = attached.new_server_filter.unwrap_or(0);
        }
        true
    })
}

/// RequestServer sent more of the body of the filter, or all of it if `finished`.
///
/// # Safety
/// `data` must lend its bytes for the call, and `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_server_data(
    server: u64,
    filter: u64,
    data: FfiBytes,
    finished: bool,
    sink: &FfiResponseFilterSink,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let data = unsafe { data.as_slice() }.to_vec();
        with_filters(sink, |filters| {
            if finished {
                filters.server_finished(server, filter);
            } else {
                filters.server_data(server, filter, data);
            }
        });
    });
}

/// RequestServer ended the filter without the whole body.
///
/// # Safety
/// `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_server_failed(
    server: u64,
    filter: u64,
    redirected: bool,
    sink: &FfiResponseFilterSink,
) {
    abort_on_panic(|| with_filters(sink, |filters| filters.server_failed(server, filter, redirected)));
}

/// The RequestServer went away.
///
/// # Safety
/// `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_server_went_away(server: u64, sink: &FfiResponseFilterSink) {
    abort_on_panic(|| with_filters(sink, |filters| filters.server_went_away(server)));
}

/// The extension of the link asks for the command, as Command names them, which is dropped if it is not one.
///
/// # Safety
/// `data` must lend its bytes for the call, and `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_command(
    link: u64,
    command: u8,
    argument: u64,
    data: FfiBytes,
    sink: &FfiResponseFilterSink,
) {
    abort_on_panic(|| {
        let Some(command) = Command::from_u8(command) else {
            return;
        };
        // SAFETY: The caller lends the bytes.
        let data = unsafe { data.as_slice() }.to_vec();
        with_filters(sink, |filters| filters.command(link, command, argument, data));
    });
}

/// The link's extension, process or document went away.
///
/// # Safety
/// `sink` must be callable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_extensions_response_filters_drop_link(link: u64, sink: &FfiResponseFilterSink) {
    abort_on_panic(|| with_filters(sink, |filters| filters.drop_link(link)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: u64 = 1;

    fn attach(filters: &mut ResponseFilters, request_id: u64, extension: &str) -> Attached {
        filters
            .attach(SERVER, request_id, extension)
            .expect("the filter attaches")
    }

    fn delivered(actions: &[Action], to: u64) -> Vec<u8> {
        actions
            .iter()
            .filter_map(|action| match action {
                Action::Deliver { link, data } if *link == to => Some(data.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn written_to_server(actions: &[Action]) -> Vec<u8> {
        actions
            .iter()
            .filter_map(|action| match action {
                Action::ToServer {
                    command: ServerCommand::Write(data),
                    ..
                } => Some(data.clone()),
                _ => None,
            })
            .flatten()
            .collect()
    }

    fn acknowledged(actions: &[Action]) -> usize {
        actions
            .iter()
            .map(|action| match action {
                Action::ToServer {
                    command: ServerCommand::Acknowledge(count),
                    ..
                } => *count as usize,
                _ => 0,
            })
            .sum()
    }

    fn has(actions: &[Action], expected: &Action) -> bool {
        actions.contains(expected)
    }

    #[test]
    fn one_filter_sees_the_body_and_writes_to_the_server() {
        let mut filters = ResponseFilters::default();
        let attached = attach(&mut filters, 7, "a");
        let filter = attached.new_server_filter.expect("the first filter starts a stream");
        filters.server_data(SERVER, filter, b"hello".to_vec());
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, attached.link), b"hello");
        assert_eq!(acknowledged(&actions), 5);

        filters.command(attached.link, Command::Acknowledge, 5, Vec::new());
        filters.command(attached.link, Command::Write, 0, b"HELLO".to_vec());
        filters.server_finished(SERVER, filter);
        let actions = filters.take_actions();
        assert_eq!(written_to_server(&actions), b"HELLO");
        assert!(has(
            &actions,
            &Action::End {
                link: attached.link,
                error: None
            }
        ));

        filters.command(attached.link, Command::Close, 0, Vec::new());
        let actions = filters.take_actions();
        assert!(has(
            &actions,
            &Action::ToServer {
                server: SERVER,
                filter,
                command: ServerCommand::Close
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn the_filter_attached_last_sees_the_body_first() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        let second = attach(&mut filters, 7, "b");
        assert_eq!(second.new_server_filter, None);
        let filter = first.new_server_filter.expect("the first filter starts a stream");

        filters.server_data(SERVER, filter, b"x".to_vec());
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, second.link), b"x");
        assert!(delivered(&actions, first.link).is_empty());

        filters.command(second.link, Command::Write, 0, b"xb".to_vec());
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, first.link), b"xb");
        assert!(written_to_server(&actions).is_empty());

        filters.command(first.link, Command::Write, 0, b"xba".to_vec());
        let actions = filters.take_actions();
        assert_eq!(written_to_server(&actions), b"xba");

        // NB: The close of the later filter ends the input of the earlier one.
        filters.command(second.link, Command::Close, 0, Vec::new());
        let actions = filters.take_actions();
        assert!(has(
            &actions,
            &Action::End {
                link: first.link,
                error: None
            }
        ));
        filters.command(first.link, Command::Close, 0, Vec::new());
        filters.take_actions();
        assert!(filters.is_empty());
    }

    #[test]
    fn a_filter_of_another_request_starts_its_own_stream() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        let other = attach(&mut filters, 8, "a");
        assert!(first.new_server_filter.is_some());
        assert!(other.new_server_filter.is_some());
        assert_ne!(first.new_server_filter, other.new_server_filter);
    }

    #[test]
    fn a_link_that_goes_away_without_writing_passes_on_all_it_got() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        let second = attach(&mut filters, 7, "b");
        let filter = first.new_server_filter.expect("the first filter starts a stream");
        filters.server_data(SERVER, filter, b"abc".to_vec());
        filters.server_data(SERVER, filter, b"def".to_vec());
        filters.take_actions();

        filters.drop_link(second.link);
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, first.link), b"abcdef");
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::End { link, .. } if *link == second.link))
        );

        // NB: The only link left goes away without having written, so it passes on all it got.
        filters.drop_link(first.link);
        let actions = filters.take_actions();
        assert_eq!(written_to_server(&actions), b"abcdef");
        assert!(has(
            &actions,
            &Action::ToServer {
                server: SERVER,
                filter,
                command: ServerCommand::Disconnect
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn a_link_that_disconnects_after_writing_passes_on_what_it_was_not_sent() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("the filter starts a stream");
        let body = vec![1u8; MAX_IN_FLIGHT_PER_EXTENSION + 10];
        for chunk in body.chunks(CHUNK_SIZE) {
            filters.server_data(SERVER, filter, chunk.to_vec());
        }
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, only.link).len(), MAX_IN_FLIGHT_PER_EXTENSION);
        assert_eq!(acknowledged(&actions), MAX_IN_FLIGHT_PER_EXTENSION);

        filters.command(only.link, Command::Write, 0, b"new".to_vec());
        filters.command(only.link, Command::Disconnect, 0, Vec::new());
        let actions = filters.take_actions();
        assert_eq!(written_to_server(&actions), [b"new".as_slice(), &[1u8; 10]].concat());
        assert!(has(
            &actions,
            &Action::ToServer {
                server: SERVER,
                filter,
                command: ServerCommand::Disconnect
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn an_extension_is_sent_no_more_than_its_cap_until_it_takes_some() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        let second = attach(&mut filters, 8, "a");
        let chunk = vec![0u8; CHUNK_SIZE];
        for _ in 0..MAX_IN_FLIGHT_PER_EXTENSION / CHUNK_SIZE {
            filters.server_data(SERVER, first.new_server_filter.expect("a stream"), chunk.clone());
        }
        filters.server_data(SERVER, second.new_server_filter.expect("a stream"), chunk.clone());
        let actions = filters.take_actions();
        assert!(delivered(&actions, second.link).is_empty());

        filters.command(first.link, Command::Acknowledge, CHUNK_SIZE as u64, Vec::new());
        let actions = filters.take_actions();
        assert_eq!(delivered(&actions, second.link).len(), CHUNK_SIZE);
    }

    #[test]
    fn an_acknowledgement_of_more_than_was_sent_ends_the_link() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.server_data(SERVER, filter, b"abc".to_vec());
        filters.take_actions();
        filters.command(only.link, Command::Acknowledge, 4, Vec::new());
        let actions = filters.take_actions();
        assert!(has(
            &actions,
            &Action::End {
                link: only.link,
                error: Some(INVALID_REQUEST_ID)
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn a_write_over_the_cap_ends_the_link() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        filters.server_data(SERVER, only.new_server_filter.expect("a stream"), b"abc".to_vec());
        filters.take_actions();
        filters.command(only.link, Command::Write, 0, vec![0; MAX_WRITE_SIZE + 1]);
        let actions = filters.take_actions();
        assert!(written_to_server(&actions).is_empty());
        assert!(has(
            &actions,
            &Action::End {
                link: only.link,
                error: Some(INVALID_REQUEST_ID)
            }
        ));
        assert!(filters.is_empty());
    }

    #[test]
    fn writes_that_the_next_link_does_not_take_are_bounded() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "slow");
        let second = attach(&mut filters, 7, "b");
        filters.server_data(SERVER, first.new_server_filter.expect("a stream"), b"x".to_vec());
        // NB: A link that wrote keeps no copy of its input.
        filters.command(first.link, Command::Write, 0, Vec::new());
        filters.take_actions();
        let write = vec![0u8; MAX_WRITE_SIZE / 4];
        let mut ended = false;
        for _ in 0..=(MAX_IN_FLIGHT_PER_EXTENSION + MAX_QUEUED_PER_FILTER) / write.len() {
            filters.command(second.link, Command::Write, 0, write.clone());
            let actions = filters.take_actions();
            if has(
                &actions,
                &Action::End {
                    link: second.link,
                    error: Some(INVALID_REQUEST_ID),
                },
            ) {
                ended = true;
                break;
            }
        }
        assert!(ended);
        assert!(filters.usage["slow"].queued <= MAX_QUEUED_PER_FILTER);
    }

    #[test]
    fn a_chain_link_whose_copy_grows_past_its_cap_before_it_writes_fails() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        let second = attach(&mut filters, 7, "b");
        let filter = first.new_server_filter.expect("a stream");
        let chunk = vec![2u8; CHUNK_SIZE];
        let mut sent = 0;
        let mut failed = false;
        while sent <= MAX_ORIGINAL_COPY_SIZE {
            filters.server_data(SERVER, filter, chunk.clone());
            sent += chunk.len();
            let actions = filters.take_actions();
            let delivered_count = delivered(&actions, second.link).len();
            if delivered_count > 0 {
                filters.command(second.link, Command::Acknowledge, delivered_count as u64, Vec::new());
                filters.take_actions();
            }
            if has(
                &actions,
                &Action::End {
                    link: second.link,
                    error: Some(INVALID_REQUEST_ID),
                },
            ) {
                failed = true;
                break;
            }
        }
        assert!(failed);
        // NB: The link that is left gets all that the failed one got.
        assert_eq!(
            filters.streams.values().next().map(|stream| stream.links.len()),
            Some(1)
        );
    }

    #[test]
    fn a_redirect_ends_each_link_with_its_error() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        let second = attach(&mut filters, 7, "b");
        filters.server_failed(SERVER, first.new_server_filter.expect("a stream"), true);
        let actions = filters.take_actions();
        for link in [first.link, second.link] {
            assert!(has(
                &actions,
                &Action::End {
                    link,
                    error: Some(CHANNEL_REDIRECTED)
                }
            ));
        }
        assert!(filters.is_empty());
    }

    #[test]
    fn a_filter_that_goes_away_before_the_body_starts_disconnects_once_it_does() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.drop_link(only.link);
        assert!(
            !filters
                .take_actions()
                .iter()
                .any(|action| matches!(action, Action::ToServer { .. }))
        );
        filters.server_data(SERVER, filter, b"abc".to_vec());
        assert_eq!(
            filters.take_actions(),
            vec![Action::ToServer {
                server: SERVER,
                filter,
                command: ServerCommand::Disconnect
            }]
        );
        assert!(filters.is_empty());
    }

    #[test]
    fn a_filter_that_never_writes_is_freed_once_its_requester_goes_away() {
        let mut filters = ResponseFilters::default();
        let only = attach(&mut filters, 7, "a");
        let filter = only.new_server_filter.expect("a stream");
        filters.server_data(SERVER, filter, vec![1; 1000]);
        // NB: RequestServer fails the filter of a request that its client stopped.
        filters.server_failed(SERVER, filter, false);
        filters.take_actions();
        assert!(filters.is_empty());
    }

    #[test]
    fn everything_is_freed_once_the_server_goes_away() {
        let mut filters = ResponseFilters::default();
        attach(&mut filters, 7, "a");
        attach(&mut filters, 7, "b");
        attach(&mut filters, 8, "a");
        filters.server_went_away(SERVER);
        assert_eq!(
            filters
                .take_actions()
                .iter()
                .filter(|action| matches!(action, Action::End { .. }))
                .count(),
            3
        );
        assert!(filters.is_empty());
    }

    #[test]
    fn an_extension_has_no_more_than_its_filters() {
        let mut filters = ResponseFilters::default();
        for request_id in 0..MAX_FILTERS_PER_EXTENSION as u64 {
            attach(&mut filters, request_id, "a");
        }
        assert!(filters.attach(SERVER, 0, "a").is_none());
        assert!(filters.attach(SERVER, 0, "b").is_some());
    }

    #[test]
    fn no_more_than_the_total_of_filters_attach() {
        let mut filters = ResponseFilters::default();
        for index in 0..MAX_FILTERS {
            attach(
                &mut filters,
                index as u64,
                &format!("e{}", index / MAX_FILTERS_PER_EXTENSION),
            );
        }
        assert!(filters.attach(SERVER, 0, "new").is_none());
    }

    #[test]
    fn a_filter_joins_no_stream_whose_body_started() {
        let mut filters = ResponseFilters::default();
        let first = attach(&mut filters, 7, "a");
        filters.server_data(SERVER, first.new_server_filter.expect("a stream"), b"x".to_vec());
        let late = attach(&mut filters, 7, "b");
        assert!(late.new_server_filter.is_some());
    }
}
