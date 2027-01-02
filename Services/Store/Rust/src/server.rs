/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The service itself: the connection to Hub that controls it, and the connections of the renderers' environments.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use ak::time::Duration;
use libcore_rust::event_loop_handle::{EventLoopHandle, LoopBoundWeak, Timer};
use libcore_rust::process::terminate_immediately;
use libipc_rust::Reply;
use libipc_rust::hosted_connection::HostedConnection;
use libipc_rust::transport::Transport;
use libipc_rust::wire::{Misbehavior, Utf8String};

use crate::bucket::Bucket;
use crate::ipc_types::{store_client, store_control, store_control_client, store_server};
use store_control::messages as control;
use store_server::messages;

/// How long after a write the files are brought up to date.
const CHECKPOINT_DELAY: Duration = Duration::from_seconds(1);

/// How long buckets stay open once nothing uses them, as the next page of the site is likely to.
const IDLE_DELAY: Duration = Duration::from_seconds(10);

type ControlConnection = HostedConnection<store_control::Endpoint, store_control_client::Endpoint>;
type ClientConnection = HostedConnection<store_server::Endpoint, store_client::Endpoint>;

type ConnectionId = u64;

/// Names a client in the backends. The agents number theirs on their own, so those numbers only go with a connection.
type BackendClientId = u64;

struct Client {
    connection: Rc<ClientConnection>,
    storage_key: Rc<str>,
    /// By the number that the agent gave each.
    indexed_db_clients: HashMap<u64, BackendClientId>,
}

pub struct Server {
    this: Weak<Server>,
    control: Rc<ControlConnection>,
    /// The directory of the site, which has a directory for each storage key. None if everything is kept in memory.
    directory: Option<PathBuf>,
    memory_limit: u64,
    buckets: RefCell<HashMap<Rc<str>, Bucket>>,
    clients: RefCell<HashMap<ConnectionId, Client>>,
    /// What events of the backends go to.
    indexed_db_clients: RefCell<HashMap<BackendClientId, (ConnectionId, u64)>>,
    last_id: Cell<u64>,
    handled_control_message_count: Cell<u64>,
    checkpoint_timer: Timer,
    idle_timer: Timer,
}

impl Server {
    pub fn new(
        event_loop: EventLoopHandle,
        control: Transport,
        directory: Option<PathBuf>,
        memory_limit: u64,
    ) -> Rc<Self> {
        Rc::new_cyclic(|this: &Weak<Self>| {
            let create_timer = |delay: Duration, on_timeout: fn(&Server)| {
                let this = LoopBoundWeak::new(event_loop.clone(), this.clone());
                Timer::create_single_shot(event_loop.clone(), delay, move || {
                    if let Some(this) = this.upgrade() {
                        on_timeout(&this);
                    }
                })
            };
            let control = HostedConnection::new(control, {
                let this = this.clone();
                move |mut messages| {
                    if let Some(server) = this.upgrade() {
                        let handler: &mut dyn store_control::Handler = &mut MessagesFromHub(server);
                        while messages.dispatch_next(handler) {}
                    }
                }
            });
            Self {
                this: this.clone(),
                control,
                directory,
                memory_limit,
                buckets: RefCell::default(),
                clients: RefCell::default(),
                indexed_db_clients: RefCell::default(),
                last_id: Cell::new(0),
                handled_control_message_count: Cell::new(0),
                checkpoint_timer: create_timer(CHECKPOINT_DELAY, Server::checkpoint),
                idle_timer: create_timer(IDLE_DELAY, Server::close_unused_buckets),
            }
        })
    }

    /// Runs the callback with the bucket of the storage key, which is opened if need be, and sends the clients what
    /// happened in it.
    fn with_bucket<T>(&self, storage_key: &Rc<str>, directory: &str, callback: impl FnOnce(&mut Bucket) -> T) -> T {
        let result = {
            let mut buckets = self.buckets.borrow_mut();
            // NB: The storage keys of a site share what the process may take.
            let used_by_others: u64 = buckets
                .iter()
                .filter(|(other, _)| *other != storage_key)
                .map(|(_, bucket)| bucket.bytes_in_memory())
                .sum();
            let bucket = buckets.entry(Rc::clone(storage_key)).or_insert_with(|| {
                // NB: Without a directory of its own, a storage key keeps nothing on disk.
                let directory = self
                    .directory
                    .as_ref()
                    .filter(|_| !directory.is_empty())
                    .map(|site_directory| site_directory.join(directory));
                Bucket::open(directory)
            });
            bucket.set_memory_limit(self.memory_limit.saturating_sub(used_by_others));
            let result = callback(bucket);
            self.send_events(bucket);
            if bucket.has_uncheckpointed_writes() && !self.checkpoint_timer.is_active() {
                self.checkpoint_timer.start();
            }
            result
        };
        if !self.idle_timer.is_active() {
            self.idle_timer.start();
        }
        result
    }

    fn next_id(&self) -> u64 {
        self.last_id.set(self.last_id.get() + 1);
        self.last_id.get()
    }

    fn send_events(&self, bucket: &mut Bucket) {
        let clients = self.clients.borrow();
        let indexed_db_clients = self.indexed_db_clients.borrow();
        for (backend_client_id, events) in bucket.indexed_db.take_event_messages() {
            let Some(&(connection_id, client_id)) = indexed_db_clients.get(&backend_client_id) else {
                continue;
            };
            if let Some(client) = clients.get(&connection_id) {
                client
                    .connection
                    .post(store_client::messages::IndexedDbEvents { client_id, events });
            }
        }
    }

    /// Runs the callback with the bucket that the connection is bound to, which stays open for as long as there is one.
    fn with_bucket_of<T>(&self, connection_id: ConnectionId, callback: impl FnOnce(&mut Bucket) -> T) -> Option<T> {
        let storage_key = Rc::clone(&self.clients.borrow().get(&connection_id)?.storage_key);
        Some(self.with_bucket(&storage_key, "", callback))
    }

    fn backend_client(&self, connection_id: ConnectionId, client_id: u64) -> Option<BackendClientId> {
        self.clients
            .borrow()
            .get(&connection_id)?
            .indexed_db_clients
            .get(&client_id)
            .copied()
    }

    fn connect_client(&self, message: control::ConnectNewClient) -> Result<(), Misbehavior> {
        let storage_key = storage_key_from(&message.storage_key)?;
        let directory = directory_name_from(&message.directory)?;
        let connection_id = self.next_id();

        let this = self.this.clone();
        let connection = HostedConnection::take_up(message.client, move |mut messages| {
            if let Some(server) = this.upgrade() {
                let handler: &mut dyn store_server::Handler = &mut MessagesFromClient { server, connection_id };
                while messages.dispatch_next(handler) {}
            }
        });
        let connection = match connection {
            Ok(connection) => connection,
            Err(error) => {
                ak::warnln!("Store: Could not take up a client: {error}");
                self.idle_timer.restart();
                return Ok(());
            }
        };
        self.clients.borrow_mut().insert(
            connection_id,
            Client {
                connection,
                storage_key: Rc::clone(&storage_key),
                indexed_db_clients: HashMap::new(),
            },
        );
        self.with_bucket(&storage_key, directory, |_| {});
        Ok(())
    }

    fn connect_indexed_db(&self, connection_id: ConnectionId, client_id: u64) -> Result<(), Misbehavior> {
        let backend_client_id = self.next_id();
        let storage_key = {
            let mut clients = self.clients.borrow_mut();
            let Some(client) = clients.get_mut(&connection_id) else {
                return Ok(());
            };
            if client.indexed_db_clients.contains_key(&client_id) {
                return Err(Misbehavior("a client of IndexedDB that there is already"));
            }
            client.indexed_db_clients.insert(client_id, backend_client_id);
            client.storage_key.to_string()
        };
        self.indexed_db_clients
            .borrow_mut()
            .insert(backend_client_id, (connection_id, client_id));
        self.with_bucket_of(connection_id, |bucket| {
            bucket.indexed_db.connect_client(backend_client_id, storage_key);
        });
        Ok(())
    }

    fn disconnect_indexed_db(&self, connection_id: ConnectionId, client_id: u64) {
        let backend_client_id = self
            .clients
            .borrow_mut()
            .get_mut(&connection_id)
            .and_then(|client| client.indexed_db_clients.remove(&client_id));
        if let Some(backend_client_id) = backend_client_id {
            self.indexed_db_clients.borrow_mut().remove(&backend_client_id);
            self.with_bucket_of(connection_id, |bucket| {
                bucket.indexed_db.disconnect_client(backend_client_id);
            });
        }
    }

    fn client_disconnected(&self, connection_id: ConnectionId) {
        let client_ids: Vec<u64> = self
            .clients
            .borrow()
            .get(&connection_id)
            .map(|client| client.indexed_db_clients.keys().copied().collect())
            .unwrap_or_default();
        for client_id in client_ids {
            self.disconnect_indexed_db(connection_id, client_id);
        }
        self.clients.borrow_mut().remove(&connection_id);
        self.idle_timer.restart();
    }

    fn checkpoint(&self) {
        for bucket in self.buckets.borrow().values() {
            if bucket.has_uncheckpointed_writes() {
                bucket.checkpoint();
            }
        }
    }

    fn close_unused_buckets(&self) {
        let used: Vec<Rc<str>> = self
            .clients
            .borrow()
            .values()
            .map(|client| Rc::clone(&client.storage_key))
            .collect();
        // NB: What is only in memory has nowhere else to be, so Hub keeps the process for as long as its session.
        self.buckets
            .borrow_mut()
            .retain(|storage_key, bucket| bucket.has_data_only_in_memory() || used.contains(storage_key));
        if self.buckets.borrow().is_empty() && self.clients.borrow().is_empty() {
            self.control.post(store_control_client::messages::DidBecomeIdle {
                handled_message_count: self.handled_control_message_count.get(),
            });
        }
    }

    fn end(&self) -> ! {
        // NB: Every change that a page was told of is in its file by now, so the files need no closing.
        terminate_immediately(0);
    }
}

fn storage_key_from(string: &Utf8String) -> Result<Rc<str>, Misbehavior> {
    string
        .as_str()
        .map(Into::into)
        .map_err(|_| Misbehavior("a storage key that is not UTF-8"))
}

fn directory_name_from(string: &Utf8String) -> Result<&str, Misbehavior> {
    string
        .as_str()
        .ok()
        .filter(|name| name.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .ok_or(Misbehavior("a directory name that Hub does not give"))
}

struct MessagesFromHub(Rc<Server>);

impl MessagesFromHub {
    fn count_message(&self) {
        let count = &self.0.handled_control_message_count;
        count.set(count.get() + 1);
    }
}

impl store_control::Handler for MessagesFromHub {
    fn end(&mut self, _: control::End) -> Result<(), Misbehavior> {
        self.0.end();
    }

    fn connect_new_client(&mut self, message: control::ConnectNewClient) -> Result<(), Misbehavior> {
        self.count_message();
        self.0.connect_client(message)
    }

    fn indexed_db_usage(
        &mut self,
        message: control::IndexedDbUsage,
        reply: Reply<control::IndexedDbUsageResponse>,
    ) -> Result<(), Misbehavior> {
        self.count_message();
        let storage_key = storage_key_from(&message.storage_key)?;
        let directory = directory_name_from(&message.directory)?;
        let usage = self
            .0
            .with_bucket(&storage_key, directory, |bucket| bucket.indexed_db.usage(&storage_key));
        reply.send(control::IndexedDbUsageResponse { usage });
        Ok(())
    }

    fn clear_indexed_db_written_since(
        &mut self,
        message: control::ClearIndexedDbWrittenSince,
        reply: Reply<control::ClearIndexedDbWrittenSinceResponse>,
    ) -> Result<(), Misbehavior> {
        self.count_message();
        let storage_key = storage_key_from(&message.storage_key)?;
        let directory = directory_name_from(&message.directory)?;
        let since = message.since.milliseconds_since_epoch();
        let success = self.0.with_bucket(&storage_key, directory, |bucket| {
            bucket.clear_indexed_db_written_since(&storage_key, since)
        });
        reply.send(control::ClearIndexedDbWrittenSinceResponse { success });
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        self.0.end();
    }
}

struct MessagesFromClient {
    server: Rc<Server>,
    connection_id: ConnectionId,
}

impl store_server::Handler for MessagesFromClient {
    fn indexed_db_connect(&mut self, message: messages::IndexedDbConnect) -> Result<(), Misbehavior> {
        self.server.connect_indexed_db(self.connection_id, message.client_id)
    }

    fn indexed_db_disconnect(&mut self, message: messages::IndexedDbDisconnect) -> Result<(), Misbehavior> {
        self.server.disconnect_indexed_db(self.connection_id, message.client_id);
        Ok(())
    }

    fn indexed_db_request(&mut self, message: messages::IndexedDbRequest) -> Result<(), Misbehavior> {
        let Some(client) = self.server.backend_client(self.connection_id, message.client_id) else {
            return Err(Misbehavior("a request for a client of IndexedDB that there is not"));
        };
        self.server
            .with_bucket_of(self.connection_id, |bucket| {
                bucket.indexed_db.handle_message(client, &message.request)
            })
            .unwrap_or(Ok(()))
            .map_err(|_| Misbehavior("a malformed IndexedDB request"))
    }

    fn indexed_db_inspect(
        &mut self,
        message: messages::IndexedDbInspect,
    ) -> Result<messages::IndexedDbInspectResponse, Misbehavior> {
        let result = self
            .server
            .backend_client(self.connection_id, message.client_id)
            .and_then(|client| {
                self.server.with_bucket_of(self.connection_id, |bucket| {
                    bucket.indexed_db.answer_inspection(client, &message.inspection)
                })
            })
            .unwrap_or_else(|| Ok(Vec::new()))
            .map_err(|_| Misbehavior("a malformed IndexedDB inspection"))?;
        Ok(messages::IndexedDbInspectResponse { result })
    }

    fn peer_disconnected(&mut self) {
        self.server.client_disconnected(self.connection_id);
    }
}
