/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

// NB: libweb_rust runs the steps of HTML elements, see Rust/src/html/html_element.rs.

// https://html.spec.whatwg.org/multipage/dom.html#get-the-text-steps
Utf16String get_the_text_steps(HTMLElement const& element)
{
    // NB: libweb_rust runs the steps, see Rust/src/html/inner_text.rs.
    return Utf16String::adopt_raw(DOM::RustFFI::rust_html_get_the_text_steps(&element));
}

}
