/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace WebView {

// The most code units of a document's title that a renderer reports, and that the browser shows and stores.
static constexpr size_t MAX_PAGE_TITLE_LENGTH = 4096;

}
