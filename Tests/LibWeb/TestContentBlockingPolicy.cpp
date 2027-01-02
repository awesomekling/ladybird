/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "TestPageClient.h"
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/HTML/HTMLDocument.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Page/Page.h>

TEST_CASE(content_blocking_policy_isolated_between_pages)
{
    install_font_plugin();
    (void)Web::Bindings::create_a_window_for_testing();
    auto make_page = [&] {
        auto client = GC::Heap::the().allocate<TestPageClient>();
        auto page = Web::Page::create(client);
        client->m_page = page.ptr();
        auto traversable = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
        page->set_top_level_traversable(traversable);
        return page;
    };
    auto first_page = make_page();
    auto second_page = make_page();
    auto& first_document = *static_cast<Web::HTML::LocalNavigable&>(*first_page->top_level_traversable()).active_document();
    auto& second_document = *static_cast<Web::HTML::LocalNavigable&>(*second_page->top_level_traversable()).active_document();
    first_page->set_content_blocking_policy(false, {});
    EXPECT(!first_document.content_blocking_enabled());
    EXPECT(second_document.content_blocking_enabled());
    first_page->set_content_blocking_policy(true, {});
    auto site = URL::Parser::basic_parse("https://example.com:8443/"sv).value();
    first_document.relevant_settings_object().set_top_level_creation_url(site);
    second_document.relevant_settings_object().set_top_level_creation_url(site);
    first_page->set_content_blocking_policy(true, { { "example.com"_string } });
    EXPECT(!first_page->content_blocking_enabled_for_url(site));
    EXPECT(second_page->content_blocking_enabled_for_url(site));
    EXPECT(first_page->content_blocking_enabled_for_url(URL::Parser::basic_parse("https://shop.example.com/"sv).value()));
}
