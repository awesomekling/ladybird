/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connections of this process and of its workers to the Browser, and the messages of the Browser that are about no
//! page. Those about a page are in page/messages_from_browser.rs.

use std::cell::RefCell;
use std::rc::Rc;

use libipc_rust::cpp_connection::{CppConnection, FfiConnection, RawMessage};
use libipc_rust::wire::{EndpointMessage, Misbehavior};

use crate::indexed_db::client::did_receive_events;
use crate::ipc_types::web_content_server::messages::{
    self, StorageAreaChanged, StorageAreaReset, StorageAreaWriteAcknowledged, StorageAreaWriteFailed,
    StorageAreaWriteRefused,
};
use crate::ipc_types::web_content_server::{UnroutedStub, dispatch_unrouted};
use crate::ipc_types::{web_worker_client, web_worker_server};
use crate::service_worker::service_worker_registration::{
    service_worker_registration_state_changed, service_worker_registration_update_via_cache_changed,
    service_worker_update_found,
};
use crate::storage_api::storage_area_messages;
use crate::storage_api::storage_area_mirror::{StorageAreaMirror, set_storage_area_mirror_client};
use crate::web_locks;

#[derive(Clone)]
pub(crate) enum ConnectionToBrowser {
    /// The connection of the process, on its main thread.
    OfProcess(&'static CppConnection),
    OfWorker(Rc<CppConnection>),
}

thread_local! {
    static CONNECTION: RefCell<Option<ConnectionToBrowser>> = const { RefCell::new(None) };
}

/// The connection of this thread to the Browser, if it has one.
pub(crate) fn connection_to_browser() -> Option<ConnectionToBrowser> {
    // NB: What goes as its thread exits finds no connection.
    CONNECTION.try_with(|connection| connection.borrow().clone()).ok()?
}

pub(crate) fn this_thread_is_a_worker() -> bool {
    matches!(connection_to_browser(), Some(ConnectionToBrowser::OfWorker(_)))
}

/// Posts the message of a worker, which is lost once the agent goes away.
pub(crate) fn post_as_worker(message: impl EndpointMessage<Endpoint = web_worker_client::Endpoint>) {
    if let Some(ConnectionToBrowser::OfWorker(connection)) = connection_to_browser() {
        connection.post(message);
    }
}

/// Receives the messages about no page.
struct Process;

type Handled = Result<(), Misbehavior>;

impl UnroutedStub for Process {
    fn storage_area_changed(&mut self, message: StorageAreaChanged) -> Handled {
        storage_area_messages::did_change(message)
    }

    fn storage_area_write_acknowledged(&mut self, message: StorageAreaWriteAcknowledged) -> Handled {
        StorageAreaMirror::did_acknowledge_write(message.area_id);
        Ok(())
    }

    fn storage_area_write_refused(&mut self, message: StorageAreaWriteRefused) -> Handled {
        storage_area_messages::did_refuse_write(message);
        Ok(())
    }

    fn storage_area_write_failed(&mut self, message: StorageAreaWriteFailed) -> Handled {
        storage_area_messages::did_fail_write(message.area_id);
        Ok(())
    }

    fn storage_area_reset(&mut self, message: StorageAreaReset) -> Handled {
        storage_area_messages::did_reset(message);
        Ok(())
    }

    fn indexed_db_events(&mut self, message: messages::IndexedDbEvents) -> Handled {
        did_receive_events(message.client_id, &message.events);
        Ok(())
    }

    fn web_lock_notice(&mut self, message: messages::WebLockNotice) -> Handled {
        web_locks::agent::did_receive_notice(message.notice);
        Ok(())
    }

    fn service_worker_registration_state_changed(
        &mut self,
        message: messages::ServiceWorkerRegistrationStateChanged,
    ) -> Handled {
        service_worker_registration_state_changed(message.registration_id, message.target, message.source);
        Ok(())
    }

    fn service_worker_registration_update_via_cache_changed(
        &mut self,
        message: messages::ServiceWorkerRegistrationUpdateViaCacheChanged,
    ) -> Handled {
        service_worker_registration_update_via_cache_changed(message.registration_id, message.update_via_cache);
        Ok(())
    }

    fn service_worker_update_found(&mut self, message: messages::ServiceWorkerUpdateFound) -> Handled {
        service_worker_update_found(message.registration_id);
        Ok(())
    }
}

/// Receives the messages to a worker.
struct Worker;

impl web_worker_server::Stub for Worker {
    fn indexed_db_events(&mut self, message: web_worker_server::messages::IndexedDbEvents) -> Handled {
        did_receive_events(message.client_id, &message.events);
        Ok(())
    }

    fn web_lock_notice(&mut self, message: web_worker_server::messages::WebLockNotice) -> Handled {
        web_locks::agent::did_receive_notice(message.notice);
        Ok(())
    }

    fn service_worker_registration_state_changed(
        &mut self,
        message: web_worker_server::messages::ServiceWorkerRegistrationStateChanged,
    ) -> Handled {
        service_worker_registration_state_changed(message.registration_id, message.target, message.source);
        Ok(())
    }

    fn service_worker_registration_update_via_cache_changed(
        &mut self,
        message: web_worker_server::messages::ServiceWorkerRegistrationUpdateViaCacheChanged,
    ) -> Handled {
        service_worker_registration_update_via_cache_changed(message.registration_id, message.update_via_cache);
        Ok(())
    }

    fn service_worker_update_found(
        &mut self,
        message: web_worker_server::messages::ServiceWorkerUpdateFound,
    ) -> Handled {
        service_worker_update_found(message.registration_id);
        Ok(())
    }
}

/// Keeps the connection of this process to the Browser for as long as the process lives.
///
/// # Safety
///
/// `connection` must hold one reference to a live connection of this thread, which the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_set_connection_to_browser(connection: FfiConnection) {
    // SAFETY: Guaranteed by the caller.
    let connection = Box::leak(Box::new(unsafe { CppConnection::adopt(connection) }));
    CONNECTION.set(Some(ConnectionToBrowser::OfProcess(connection)));
    set_storage_area_mirror_client(Some(Rc::new(storage_area_messages::Browser(connection))));
}

/// Handles a message about no page that names Rust as its receiver.
///
/// # Safety
///
/// The message must be one of WebContentServer that `IPC::RawMessage::hand_to_rust()` made for this call. Runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_handle_message_from_browser(message: RawMessage<'_>) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        message.hand_to(|bytes, attachments, reply_to| dispatch_unrouted(&mut Process, bytes, attachments, reply_to));
    }
}

/// Keeps the connection of the worker of this thread to the Browser, until web_forget_worker_connection_to_browser().
///
/// # Safety
///
/// `connection` must hold one reference to a live connection of this thread, which the caller gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_set_worker_connection_to_browser(connection: FfiConnection) {
    // SAFETY: Guaranteed by the caller.
    let connection = Rc::new(unsafe { CppConnection::adopt(connection) });
    CONNECTION.set(Some(ConnectionToBrowser::OfWorker(connection)));
}

#[unsafe(no_mangle)]
pub extern "C" fn web_forget_worker_connection_to_browser() {
    CONNECTION.take();
}

/// Handles a message to the worker of this thread that names Rust as its receiver.
///
/// # Safety
///
/// The message must be one of WebWorkerServer that `IPC::RawMessage::hand_to_rust()` made for this call. Runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_handle_message_to_worker(message: RawMessage<'_>) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        message.hand_to(|bytes, attachments, reply_to| {
            web_worker_server::dispatch(&mut Worker, bytes, attachments, reply_to)
        });
    }
}
