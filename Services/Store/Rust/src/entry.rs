/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use libcore_rust::core_event_loop::CoreEventLoop;
use libipc_rust::startup_transport::take_over_startup_transport;

use crate::rust_panic::abort_on_panic;
use crate::server::Server;

thread_local! {
    static SERVER: RefCell<Option<Rc<Server>>> = const { RefCell::new(None) };
}

fn path_from(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// Serves Hub's control connection, and the clients it connects, on the Core::EventLoop of the calling thread, which
/// the caller runs once this returns 0.
///
/// `directory` is the one of the site, or empty to keep everything in memory. `memory_limit` bounds the bytes that
/// what the site stores may take in memory.
#[unsafe(no_mangle)]
pub extern "C" fn store_initialize(
    mach_server_name: ak::Span<'_, u8>,
    directory: ak::Span<'_, u8>,
    memory_limit: u64,
) -> i32 {
    abort_on_panic(|| {
        let mach_server_name = String::from_utf8_lossy(mach_server_name.as_slice());
        let directory = directory.as_slice();
        let directory = (!directory.is_empty()).then(|| path_from(directory));
        match take_over_startup_transport(&mach_server_name) {
            Ok(transport) => {
                SERVER.set(Some(Server::new(
                    CoreEventLoop::current(),
                    transport,
                    directory,
                    memory_limit,
                )));
                0
            }
            Err(error) => {
                ak::warnln!("Store: {error}");
                ak::report_main_returned_error(&error);
                1
            }
        }
    })
}
