/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The store process: the process that keeps what the pages of one site store.
//!
//! Hub launches one for each site of a browsing session that stores something, and its sandbox lets it reach the
//! directory of that site and nothing else. So a page that takes it over gets at no other site's data, and what parses
//! a page's requests, and the files that they end up in, is no part of Hub.

// The unit tests link through it what the libraries that link the crate link it with.
#[cfg(test)]
use ladybird_test_links as _;

// The executable that links this crate links SQLite, but the crate's unit tests are no such executable.
#[cfg(test)]
#[link(name = "sqlite3")]
unsafe extern "C" {}

#[cfg(test)]
#[path = "../../../../AK/Rust/strings_without_ak.rs"]
mod strings_without_ak;

#[cfg(feature = "allocator")]
extern crate ladybird_allocator;

#[path = "../../../../Libraries/RustDemangle.rs"]
mod rust_demangle;

#[path = "../../../../Libraries/RustPanic.rs"]
mod rust_panic;

mod bucket;
mod entry;
mod indexed_db_file;
mod ipc_types;
mod server;
