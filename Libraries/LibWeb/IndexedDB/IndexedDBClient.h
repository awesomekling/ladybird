/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/JsonValue.h>
#include <AK/Optional.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/IndexedDB/InspectionRequest.h>

namespace Web::IndexedDB {

// Closes the connections of this thread to the store processes, before its agent goes away.
WEB_API void close_storage_connections();

// The answer to a request of DevTools about the host's databases of the document, or none if the request failed.
WEB_API Optional<JsonValue> answer_devtools(DOM::Document&, InspectionRequest, String const& host, JsonValue const& names, JsonValue const& options);

}
