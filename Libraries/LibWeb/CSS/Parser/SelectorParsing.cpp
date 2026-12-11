/*
 * Copyright (c) 2018-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/RustUtf16View.h>
#include <LibWeb/SelectorRustFFI.h>

namespace Web::CSS::Parser {

Optional<SelectorList> Parser::parse_as_selector(Utf16View source, SelectorParsingMode mode)
{
    return parse_selector_list_in_rust(source, m_declared_namespaces, false, mode == SelectorParsingMode::Forgiving);
}

Optional<Selector::PseudoElementSelector> Parser::parse_as_pseudo_element_selector(Utf16View input_view, PseudoElementParsingMode mode)
{
    auto input = ffi_utf16_view(input_view);
    auto parsed = SelectorFFI::rust_selector_parse_pseudo_element(input, mode == PseudoElementParsingMode::ComputedStyle);
    if (!parsed.selector)
        return {};
    auto selector = Selector::create(parsed.selector);
    auto highlight_name = parsed.highlight_name ? Utf16FlyString::adopt_raw(parsed.highlight_name) : Utf16FlyString {};
    auto pseudo_element = pseudo_element_from_ffi(parsed.pseudo_element);
    if (!pseudo_element.has_value())
        return {};
    return Selector::PseudoElementSelector { pseudo_element.release_value(), selector->serialize(), move(highlight_name) };
}

}
