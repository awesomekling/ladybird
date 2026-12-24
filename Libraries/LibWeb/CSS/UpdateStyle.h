/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>

namespace Web::CSS {

bool can_keep_style_for_geometry_read(Layout::BegunRead const&, DOM::Document&);

}
