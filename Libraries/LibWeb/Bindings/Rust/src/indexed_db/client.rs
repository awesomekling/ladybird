/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connections of an agent to the store processes that have the databases of its environments. The environments
//! with the same storage key share one, so that what one of them asks for after another gets there in that order.

use core::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::ChannelEnd;
use libipc_rust::hosted_connection::HostedConnection;
use libipc_rust::wire::{Decoder, Encoder, EndpointMessage, Misbehavior};
use libjs_rust::api::Vm;
use libwebcommon_rust::indexed_db::backend::inspection::{Inspection, InspectionResult};
use libwebcommon_rust::indexed_db::backend::{Event, Request};

use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::indexed_db::remote::{forget_idle_realms, handle_event, lose_client};
use crate::ipc_types::store_client::{self, messages::IndexedDbEvents};
use crate::ipc_types::store_server::{self, messages as requests};
use crate::storage_api::storage_key::{StorageKey, obtain_a_storage_key};

struct StorageConnection {
    storage_key: StorageKey,
    connection: Rc<HostedConnection<store_client::Endpoint, store_server::Endpoint>>,
    /// The clients of IndexedDB that use the connection.
    clients: RefCell<Vec<u64>>,
}

thread_local! {
    static CONNECTIONS: RefCell<Vec<Rc<StorageConnection>>> = const { RefCell::new(Vec::new()) };
    static LAST_CLIENT_ID: Cell<u64> = const { Cell::new(0) };
}

/// Called as the thread is about to let go of its agent.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_indexed_db_close_connections() {
    drop(CONNECTIONS.take());
}

struct MessagesFromStoreProcess(Rc<StorageConnection>);

impl store_client::Handler for MessagesFromStoreProcess {
    fn indexed_db_events(&mut self, message: IndexedDbEvents) -> Result<(), Misbehavior> {
        let Ok(events) = Decoder::new(&message.events, Vec::new()).decode::<Vec<Event>>() else {
            return Err(Misbehavior("malformed IndexedDB events"));
        };
        // NB: Another store process may have the client, and this one has no say in that.
        if !self.0.clients.borrow().contains(&message.client_id) {
            return Ok(());
        }
        let vm = Vm::of_this_thread();
        for event in events {
            handle_event(vm, message.client_id, event);
        }
        forget_idle_realms(vm);
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        lose_connection(&self.0);
    }
}

fn lose_connection(connection: &Rc<StorageConnection>) {
    CONNECTIONS.with_borrow_mut(|connections| connections.retain(|other| !Rc::ptr_eq(other, connection)));
    let vm = Vm::of_this_thread();
    for client_id in connection.clients.take() {
        lose_client(vm, client_id);
    }
}

/// Closes the connections of this agent, which is what the end of the store processes looks like from here.
pub(crate) fn lose_connections_for_testing() {
    for connection in CONNECTIONS.with_borrow(Vec::clone) {
        connection.connection.close();
        lose_connection(&connection);
    }
}

/// A connection for the storage key of the environment. Hub finds out the storage key on its own, and connects the
/// other end to the store process of the site, so what is sent until then waits.
fn open_connection(
    environment: &CppEnvironmentSettingsObject,
    storage_key: StorageKey,
) -> Option<Rc<StorageConnection>> {
    let (transport, agent_end) = ChannelEnd::with_transport_of_peer().ok()?;
    environment
        .page_client()
        .connect_to_site_storage(environment, agent_end);
    let connection = Rc::new_cyclic(|this: &Weak<StorageConnection>| {
        let this = this.clone();
        StorageConnection {
            storage_key,
            connection: HostedConnection::new(transport, move |mut messages| {
                if let Some(this) = this.upgrade() {
                    let handler: &mut dyn store_client::Handler = &mut MessagesFromStoreProcess(this);
                    while messages.dispatch_next(handler) {}
                }
            }),
            clients: RefCell::default(),
        }
    });
    CONNECTIONS.with_borrow_mut(|connections| connections.push(Rc::clone(&connection)));
    Some(connection)
}

/// Connects a client for an environment, or returns none when the environment has no storage.
pub(crate) fn connect(environment: &CppEnvironmentSettingsObject) -> Option<u64> {
    let storage_key = obtain_a_storage_key(environment)?;
    let connection = CONNECTIONS
        .with_borrow(|connections| {
            connections
                .iter()
                .find(|connection| {
                    connection.storage_key == storage_key && connection.connection.connection().is_open()
                })
                .cloned()
        })
        .or_else(|| open_connection(environment, storage_key))?;

    let client_id = LAST_CLIENT_ID.get() + 1;
    LAST_CLIENT_ID.set(client_id);
    connection.clients.borrow_mut().push(client_id);
    connection.connection.post(requests::IndexedDbConnect { client_id });
    Some(client_id)
}

fn connection_of(client_id: u64) -> Option<Rc<StorageConnection>> {
    CONNECTIONS.with_borrow(|connections| {
        connections
            .iter()
            .find(|connection| connection.clients.borrow().contains(&client_id))
            .cloned()
    })
}

fn post(client_id: u64, message: impl EndpointMessage<Endpoint = store_server::Endpoint>) {
    match connection_of(client_id) {
        Some(connection) => connection.connection.post(message),
        // NB: The client was lost, and something used it once more before the script heard of that. Nothing answers
        //     what it waits for now, so that is lost as well.
        None => CoreEventLoop::current().deferred_invoke_local(move || lose_client(Vm::of_this_thread(), client_id)),
    }
}

pub(crate) fn send(client_id: u64, request: &Request) {
    let mut encoder = Encoder::new();
    if encoder.encode(request).is_err() {
        return;
    }
    let (request, _) = encoder.finish();
    post(client_id, requests::IndexedDbRequest { client_id, request });
}

pub(crate) fn disconnect(client_id: u64) {
    let Some(connection) = connection_of(client_id) else {
        return;
    };
    connection.connection.post(requests::IndexedDbDisconnect { client_id });
    connection.clients.borrow_mut().retain(|other| *other != client_id);
    // NB: The store process ends once nothing is connected to it, so a connection that is not used does not stay
    // open.
    if connection.clients.borrow().is_empty() {
        CONNECTIONS.with_borrow_mut(|connections| connections.retain(|other| !Rc::ptr_eq(other, &connection)));
    }
}

pub(crate) fn inspect(client_id: u64, inspection: &Inspection) -> Option<InspectionResult> {
    let connection = connection_of(client_id)?;
    let mut encoder = Encoder::new();
    encoder.encode(inspection).ok()?;
    let (inspection, _) = encoder.finish();
    let response = connection
        .connection
        .connection()
        .request(requests::IndexedDbInspect { client_id, inspection })
        .ok()?;
    Decoder::new(&response.result, Vec::new()).decode().ok()
}
