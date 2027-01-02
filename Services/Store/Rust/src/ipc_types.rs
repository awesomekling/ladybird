/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The endpoints that the service speaks, which the IPC compiler generates.

include!(concat!(env!("OUT_DIR"), "/StoreClient.rs"));
include!(concat!(env!("OUT_DIR"), "/StoreServer.rs"));
include!(concat!(env!("OUT_DIR"), "/StoreControl.rs"));
include!(concat!(env!("OUT_DIR"), "/StoreControlClient.rs"));
