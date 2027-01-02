/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Each environment connects through its thread's client link; Hub binds the client to the environment's storage key.

use libipc_rust::wire::{Decoder, Encode, Encoder};
use libjs_rust::api::Vm;
use libwebcommon_rust::indexed_db::backend::inspection::{Inspection, InspectionResult};
use libwebcommon_rust::indexed_db::backend::{Event, Request};

use crate::browser::{ConnectionToBrowser, connection_to_browser};
use crate::indexed_db::remote::{forget_idle_realms, handle_event};
use crate::ipc_types::{web_content_client, web_worker_client};
use crate::page::page_client::response_to;

pub(crate) fn did_receive_events(client_id: u64, events: &[u8]) {
    let vm = Vm::of_this_thread();
    let Ok(events) = Decoder::new(events, Vec::new()).decode::<Vec<Event>>() else {
        return;
    };
    for event in events {
        handle_event(vm, client_id, event);
    }
    forget_idle_realms(vm);
}

/// Connects a client for an environment, or returns none when the thread has no link or Hub found no storage key.
pub(crate) fn connect(page_id: u64, environment_id: &str) -> Option<u64> {
    let environment_id = environment_id.into();
    match connection_to_browser()? {
        ConnectionToBrowser::OfProcess(connection) => {
            let request = web_content_client::messages::ConnectToIndexedDb {
                page_id,
                environment_id,
            };
            response_to(connection, request).client_id
        }
        ConnectionToBrowser::OfWorker(connection) => {
            let request = web_worker_client::messages::ConnectToIndexedDb { environment_id };
            connection.send_sync(request)?.client_id
        }
    }
}

fn encoded(value: &impl Encode) -> Option<Vec<u8>> {
    let mut encoder = Encoder::new();
    encoder.encode(value).ok()?;
    Some(encoder.finish().0)
}

pub(crate) fn send(client_id: u64, request: &Request) {
    let (Some(connection), Some(request)) = (connection_to_browser(), encoded(request)) else {
        return;
    };
    match connection {
        ConnectionToBrowser::OfProcess(connection) => {
            connection.post(web_content_client::messages::IndexedDbRequest { client_id, request });
        }
        ConnectionToBrowser::OfWorker(connection) => {
            connection.post(web_worker_client::messages::IndexedDbRequest { client_id, request });
        }
    }
}

pub(crate) fn disconnect(client_id: u64) {
    match connection_to_browser() {
        Some(ConnectionToBrowser::OfProcess(connection)) => {
            connection.post(web_content_client::messages::DisconnectFromIndexedDb { client_id });
        }
        Some(ConnectionToBrowser::OfWorker(connection)) => {
            connection.post(web_worker_client::messages::DisconnectFromIndexedDb { client_id });
        }
        None => {}
    }
}

/// Asks what the developer tools show of a client's databases. Only the client of a document is ever asked.
pub(crate) fn inspect(client_id: u64, inspection: &Inspection) -> Option<InspectionResult> {
    let Some(ConnectionToBrowser::OfProcess(connection)) = connection_to_browser() else {
        return None;
    };
    let response = connection.send_sync(web_content_client::messages::IndexedDbInspect {
        client_id,
        inspection: encoded(inspection)?,
    })?;
    Decoder::new(&response.result, Vec::new()).decode().ok()
}
