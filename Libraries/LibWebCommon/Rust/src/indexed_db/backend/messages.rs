/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The backend as its host in the store process speaks to it: requests arrive as the bytes an agent encoded, and
//! events leave as buffers of encoded events.

use libipc_rust::wire::{Decoder, Encoder};

use super::inspection::Inspection;
use super::{Backend, ClientId, Error, ErrorKind, Event, Request};

/// The most bytes that one message of events carries, unless a single event is larger.
const EVENTS_PER_MESSAGE_BUDGET: usize = 16 * 1024 * 1024;

/// The largest single event that goes out; a larger result fails its request instead, as LibIPC refuses a message
/// past 4 GiB.
const LARGEST_EVENT: usize = 1024 * 1024 * 1024;

/// The bytes that came from an agent are not a message.
#[derive(Debug, PartialEq, Eq)]
pub struct Malformed;

fn encoded(event: &Event) -> Option<Vec<u8>> {
    let mut encoder = Encoder::new();
    encoder.encode(event).ok()?;
    Some(encoder.finish().0)
}

fn too_large(event: Event) -> Event {
    match event {
        Event::OperationSucceeded {
            transaction, request, ..
        } => Event::OperationFailed {
            transaction,
            request,
            error: Error::new(ErrorKind::Unknown, "The result is too large"),
        },
        event => event,
    }
}

/// Encodes the events as a list of them.
fn encoded_list(events: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut encoder = Encoder::new();
    encoder.encode_size(events.len()).ok()?;
    let (mut bytes, _) = encoder.finish();
    for event in events {
        bytes.extend_from_slice(event);
    }
    Some(bytes)
}

impl Backend {
    pub fn handle_message(&mut self, client: ClientId, bytes: &[u8]) -> Result<(), Malformed> {
        let request = Decoder::new(bytes, Vec::new())
            .decode::<Request>()
            .map_err(|_| Malformed)?;
        self.handle(client, request);
        Ok(())
    }

    /// Answers an encoded inspection with its encoded result.
    pub fn answer_inspection(&mut self, client: ClientId, bytes: &[u8]) -> Result<Vec<u8>, Malformed> {
        let inspection = Decoder::new(bytes, Vec::new())
            .decode::<Inspection>()
            .map_err(|_| Malformed)?;
        let result = self.inspect(client, inspection);
        let mut encoder = Encoder::new();
        encoder.encode(&result).map_err(|_| Malformed)?;
        Ok(encoder.finish().0)
    }

    /// The events since the last call in the order they happened, as encoded lists of a client's events, each one
    /// within a byte budget.
    pub fn take_event_messages(&mut self) -> Vec<(ClientId, Vec<u8>)> {
        let mut per_client: Vec<(ClientId, Vec<Event>)> = Vec::new();
        for (client, event) in self.take_events() {
            match per_client.iter_mut().find(|(entry, _)| *entry == client) {
                Some((_, events)) => events.push(event),
                None => per_client.push((client, vec![event])),
            }
        }

        let mut messages = Vec::new();
        for (client, events) in per_client {
            let mut batch: Vec<Vec<u8>> = Vec::new();
            let mut batch_size = 0;
            for event in events {
                let Some(mut bytes) = encoded(&event) else {
                    continue;
                };
                if bytes.len() > LARGEST_EVENT {
                    let Some(replacement) = encoded(&too_large(event)) else {
                        continue;
                    };
                    bytes = replacement;
                }
                if !batch.is_empty() && batch_size + bytes.len() > EVENTS_PER_MESSAGE_BUDGET {
                    messages.extend(encoded_list(&batch).map(|message| (client, message)));
                    batch.clear();
                    batch_size = 0;
                }
                batch_size += bytes.len();
                batch.push(bytes);
            }
            if !batch.is_empty() {
                messages.extend(encoded_list(&batch).map(|message| (client, message)));
            }
        }
        messages
    }
}
