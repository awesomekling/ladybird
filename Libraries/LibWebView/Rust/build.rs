/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::path::PathBuf;

const STORE_ENDPOINTS: [&str; 3] = ["StoreServer", "StoreControl", "StoreControlClient"];

fn generate_store_endpoints() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let definitions = manifest_dir.join("../../../Services/Store");
    ladybird_build_support::generate_ipc_rust_modules(STORE_ENDPOINTS.map(|endpoint| {
        (
            definitions.join(format!("{endpoint}.ipc")),
            out_dir.join(format!("{endpoint}.rs")),
        )
    }))
    .expect("generate the protocol of the store process");
}

fn main() {
    generate_store_endpoints();
    ladybird_build_support::link_ak_for_tests();
    ladybird_build_support::generate_crate_ffi_header("RustFFI.h");
}
