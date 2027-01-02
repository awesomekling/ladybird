/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The connection of this process to the Browser, and the messages of the Browser that are about no page. Those about a
//! page are in page/messages_from_browser.rs.

use std::cell::OnceCell;
use std::rc::Rc;

use libipc_rust::cpp_connection::{CppConnection, FfiConnection, RawMessage};
use libipc_rust::wire::Misbehavior;

use crate::ipc_types::web_content_server::messages::{
    StorageAreaChanged, StorageAreaReset, StorageAreaWriteAcknowledged, StorageAreaWriteFailed, StorageAreaWriteRefused,
};
use crate::ipc_types::web_content_server::{UnroutedStub, dispatch_unrouted};
use crate::storage_api::storage_area_messages;
use crate::storage_api::storage_area_mirror::{StorageAreaMirror, set_storage_area_mirror_client};

thread_local! {
    static CONNECTION: OnceCell<&'static CppConnection> = const { OnceCell::new() };
}

/// The connection to the Browser, on the main thread. Worker threads have none of their own.
pub(crate) fn connection_to_browser() -> &'static CppConnection {
    CONNECTION.with(|connection| *connection.get().expect("only the main thread talks to the Browser"))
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
    let is_first = CONNECTION.with(|slot| slot.set(connection).is_ok());
    assert!(is_first, "a process has one connection to the Browser");
    set_storage_area_mirror_client(Some(Rc::new(storage_area_messages::Browser)));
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
