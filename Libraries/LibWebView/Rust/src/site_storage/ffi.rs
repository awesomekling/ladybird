/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI of the storage of sites, which LibWebView/SiteStorage.cpp wraps.

use std::ffi::c_void;
use std::path::Path;
use std::rc::Rc;

use ak::time::UnixDateTime;
use libipc_rust::transport_handle_ffi::{FfiTransportHandle, transport_handle_from_ffi, with_transport_handle_for_cpp};

use super::{ControlEnd, ProcessHost, SiteStorage, Sizes};
use crate::ffi_bytes::{FfiBytes, path_bytes};
use crate::rust_panic::abort_on_panic;

/// Launches a store process. The directory has no data if there is none. Returns what identifies the process, or 0 if it
/// could not be launched.
type OnLaunch = unsafe extern "C" fn(
    context: *mut c_void,
    site: FfiBytes,
    directory: FfiBytes,
    server_end: FfiTransportHandle,
) -> u64;

/// Kills the process unless it ends by itself soon.
type OnEnd = unsafe extern "C" fn(context: *mut c_void, child_id: u64);

struct CppProcessHost {
    context: *mut c_void,
    on_launch: OnLaunch,
    on_end: OnEnd,
}

// NB: The creator of the storage gave callbacks that take the context for as long as the storage lives.
impl ProcessHost for CppProcessHost {
    fn launch(&self, site: &str, directory: Option<&Path>, server_end: ControlEnd) -> Option<u64> {
        let mut child_id = 0;
        let directory = directory.map(path_bytes);
        with_transport_handle_for_cpp(server_end.into(), |server_end| {
            let directory = directory.as_deref().map_or(
                FfiBytes {
                    data: std::ptr::null(),
                    length: 0,
                },
                FfiBytes::from_slice,
            );
            // SAFETY: As above.
            child_id = unsafe {
                (self.on_launch)(
                    self.context,
                    FfiBytes::from_slice(site.as_bytes()),
                    directory,
                    server_end,
                )
            };
        });
        (child_id != 0).then_some(child_id)
    }

    fn kill_unless_it_ends(&self, child_id: u64) {
        // SAFETY: As above.
        unsafe { (self.on_end)(self.context, child_id) };
    }
}

/// Makes the storage of a session. Without a directory for the profile data, everything is kept in memory, as it is if a
/// newer version of Ladybird wrote the profile.
///
/// # Safety
/// The callbacks must accept `context` until the storage is destroyed, and `profile_data` must live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_site_storage_create(
    profile_data: FfiBytes,
    profile_is_newer: bool,
    context: *mut c_void,
    on_launch: OnLaunch,
    on_end: OnEnd,
) -> *const SiteStorage {
    abort_on_panic(|| {
        let host = Box::new(CppProcessHost {
            context,
            on_launch,
            on_end,
        });
        Rc::into_raw(if profile_data.length == 0 {
            SiteStorage::in_memory(host)
        } else if profile_is_newer {
            SiteStorage::in_memory_as_profile_is_newer(host)
        } else {
            // SAFETY: The caller lends the bytes.
            SiteStorage::on_disk(host, &unsafe { profile_data.to_path() })
        })
    })
}

/// # Safety
/// `storage` must come from `webview_site_storage_create()`, and not be used again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_site_storage_destroy(storage: *const SiteStorage) {
    // SAFETY: The caller gives back what Rc::into_raw() returned.
    abort_on_panic(|| drop(unsafe { Rc::from_raw(storage) }));
}

/// # Safety
/// `storage_key` must live for the call, and the caller must hand over `agent`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_site_storage_connect(
    storage: &SiteStorage,
    storage_key: FfiBytes,
    agent: FfiTransportHandle,
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes, and hands over the channel end.
        let (storage_key, agent) = unsafe { (storage_key.to_string_lossy(), transport_handle_from_ffi(agent)) };
        storage.connect(storage_key, agent.into());
    });
}

/// # Safety
/// `on_storage_key` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_site_storage_for_each_storage_key(
    storage: &SiteStorage,
    context: *mut c_void,
    on_storage_key: unsafe extern "C" fn(context: *mut c_void, storage_key: FfiBytes),
) {
    abort_on_panic(|| {
        for storage_key in storage.storage_keys() {
            // SAFETY: The caller gives a callback that takes the context.
            unsafe { on_storage_key(context, FfiBytes::from_slice(storage_key.as_bytes())) };
        }
    });
}

/// # Safety
/// `storage_key` must live for the call, and `on_done`, which is called once, must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_site_storage_indexed_db_usage(
    storage: &SiteStorage,
    storage_key: FfiBytes,
    context: *mut c_void,
    on_done: unsafe extern "C" fn(context: *mut c_void, usage: u64),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let storage_key = unsafe { storage_key.to_string_lossy() };
        storage.indexed_db_usage(
            storage_key,
            // SAFETY: The caller gives a callback that takes the context.
            Box::new(move |usage| unsafe { on_done(context, usage) }),
        );
    });
}

/// # Safety
/// The storage keys must live for the call, and `on_done`, which is called once, must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_site_storage_clear_indexed_db_written_since(
    storage: &SiteStorage,
    storage_keys: *const FfiBytes,
    storage_key_count: usize,
    since_in_milliseconds: i64,
    context: *mut c_void,
    on_done: unsafe extern "C" fn(context: *mut c_void, success: bool),
) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the storage keys.
        let storage_keys = unsafe { ak::slice_from_raw_parts(storage_keys, storage_key_count) }
            .iter()
            // SAFETY: As above.
            .map(|storage_key| unsafe { storage_key.to_string_lossy() })
            .collect();
        storage.clear_indexed_db_written_since(
            storage_keys,
            UnixDateTime::from_milliseconds_since_epoch(since_in_milliseconds),
            // SAFETY: The caller gives a callback that takes the context.
            Box::new(move |success| unsafe { on_done(context, success) }),
        );
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_site_storage_sizes_written_since(
    storage: &SiteStorage,
    since_in_milliseconds: i64,
    since_requested_time: &mut u64,
    total: &mut u64,
) {
    abort_on_panic(|| {
        let sizes: Sizes =
            storage.sizes_written_since(UnixDateTime::from_milliseconds_since_epoch(since_in_milliseconds));
        *since_requested_time = sizes.since_requested_time;
        *total = sizes.total;
    });
}
