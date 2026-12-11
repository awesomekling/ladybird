/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16View.h>
#include <LibWeb/SVG/ParserRustFFI.h>

namespace Web::SVG {

inline RustFFI::FfiUtf16View ffi_svg_input(Utf16View input)
{
    return {
        .latin1 = input.has_latin1_storage() ? input.latin1_span().data() : nullptr,
        .utf16 = input.has_latin1_storage() ? nullptr : reinterpret_cast<u16 const*>(input.utf16_span().data()),
        .length = input.length_in_code_units(),
    };
}

}
