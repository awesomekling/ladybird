/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/IndexedDB/IndexedDBClient.h>

namespace Web::IndexedDB {

extern "C" {

void web_rust_indexed_db_close_connections();
FlatPtr web_rust_indexed_db_answer_devtools(DOM::Document&, InspectionRequest, FlatPtr host, FlatPtr names, FlatPtr options);
}

void close_storage_connections()
{
    web_rust_indexed_db_close_connections();
}

Optional<JsonValue> answer_devtools(DOM::Document& document, InspectionRequest request, String const& host, JsonValue const& names, JsonValue const& options)
{
    auto utf16_host = Utf16String::from_utf8(host);
    auto utf16_names = Utf16String::from_utf8(names.serialized());
    auto utf16_options = Utf16String::from_utf8(options.serialized());
    auto answer = web_rust_indexed_db_answer_devtools(document, request, utf16_host.raw_identity(), utf16_names.raw_identity(), utf16_options.raw_identity());
    if (!answer)
        return {};
    return MUST(JsonValue::from_string(Utf16String::adopt_raw(answer).to_utf8()));
}

}
