/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/Dump.h>
#include <LibWeb/Painting/PaintingRustBridge.h>

namespace Web {

Optional<Utf16String> dump_layout_tree(DOM::Node const& node)
{
    auto dump = Layout::RustFFI::rust_dom_node_dump_layout_tree(&node);
    if (!dump)
        return {};
    return Utf16String::adopt_raw(dump);
}

Utf16String serialize_dom_tree(DOM::Node const& node)
{
    return Utf16String::adopt_raw(DOM::RustFFI::rust_devtools_serialize_dom_tree(&node));
}

bool dom_tree_layout_is_up_to_date(DOM::Node const& node)
{
    return DOM::RustFFI::rust_devtools_dom_tree_layout_is_up_to_date(&node);
}

}
