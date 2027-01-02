/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

namespace Web::DOM {

// Registers the root of the lists of nodes that Rust code makes in frames of its own with the heap of the main thread,
// which must be the current heap. See with_rooted_node_list() in Rust/src/dom/rooted_nodes.rs.
void register_rust_rooted_node_lists();

}
