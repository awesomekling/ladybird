/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The C ABI of the client, for LibWeb.

#![allow(unsafe_code)]
#![allow(clippy::missing_safety_doc)]

use crate::client::Client;
use core::ffi::c_void;
use libmedia_rust::container_id::{ContainerMimeType, container_mime_type_from_mime_type};
use libmedia_rust::demuxer_registry::is_supported_file_container;
use std::rc::Rc;

unsafe fn adopt_rc<T>(pointer: *const T) -> Rc<T> {
    // SAFETY: The caller hands over one strong reference that Rc::into_raw() made.
    unsafe { Rc::from_raw(pointer) }
}

unsafe fn borrow_rc<T>(pointer: *const T) -> Rc<T> {
    // SAFETY: The caller holds a strong reference that Rc::into_raw() made, of which this makes one more.
    unsafe {
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    }
}

// One reference to the client of this thread, or null with the reason given to write_error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_acquire(
    error_sink: *mut c_void,
    write_error: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
) -> *const Client {
    match Client::acquire() {
        Ok(client) => Rc::into_raw(client),
        Err(error) => {
            // SAFETY: C++ copies the bytes.
            unsafe { write_error(error_sink, ak::Span::new(error.as_bytes())) };
            std::ptr::null()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_release(client: *const Client) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { adopt_rc(client) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_shutdown(client: *const Client) {
    // SAFETY: The caller holds a reference to the client.
    let client = unsafe { borrow_rc(client) };
    client.shutdown();
}

fn container_mime_type_of(r#type: ak::Span<'_, u8>, subtype: ak::Span<'_, u8>) -> Option<ContainerMimeType> {
    container_mime_type_from_mime_type(
        std::str::from_utf8(r#type.as_slice()).ok()?,
        std::str::from_utf8(subtype.as_slice()).ok()?,
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_is_supported_file_container(
    r#type: ak::Span<'_, u8>,
    subtype: ak::Span<'_, u8>,
) -> bool {
    container_mime_type_of(r#type, subtype).is_some_and(is_supported_file_container)
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_forget_client_of_this_thread() {
    Client::forget_client_of_this_thread();
}
