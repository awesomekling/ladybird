/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web {

// The layout tree of the node as it is, or none where it has no layout node.
WEB_API Optional<Utf16String> dump_layout_tree(DOM::Node const&);

// The node and everything below it as JSON, for DevTools.
WEB_API Utf16String serialize_dom_tree(DOM::Node const&);
// Whether the layout that serialize_dom_tree() reads is up to date, where a rendering update brings it up to date.
WEB_API bool dom_tree_layout_is_up_to_date(DOM::Node const&);

}
