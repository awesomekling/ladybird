/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibCore/Environment.h>
#include <LibCore/File.h>
#include <LibTest/TestCase.h>

// The fonts that DevTools shows for elements of a page, which are those that the system has for them.

static void add_nodes_with_ids(JsonObject const& node, HashMap<String, Web::UniqueNodeID>& nodes)
{
    if (auto attributes = node.get_object("attributes"sv); attributes.has_value()) {
        if (auto id = attributes->get_string("id"sv); id.has_value())
            nodes.set(*id, Web::UniqueNodeID { node.get_integer<i64>("id"sv).value() });
    }
    if (auto children = node.get_array("children"sv); children.has_value()) {
        for (auto const& child : children->values())
            add_nodes_with_ids(child.as_object(), nodes);
    }
}

// The family of the first font of each element of the page that has an id.
static HashMap<String, String> first_fonts(WebView::HeadlessWebView& view, StringView html)
{
    bool loaded = false;
    view.on_load_finish = [&](auto const&) { loaded = true; };
    view.load_html(html);
    VERIFY(Test::spin_until([&] { return loaded; }));

    HashMap<String, Web::UniqueNodeID> nodes;
    view.inspect_dom_tree([&](ErrorOr<JsonValue> tree) { add_nodes_with_ids(MUST(move(tree)).as_object(), nodes); });
    VERIFY(Test::spin_until([&] { return !nodes.is_empty(); }));

    HashMap<String, String> families;
    for (auto const& [id, node] : nodes) {
        view.inspect_dom_node(node, WebView::DOMNodeProperties::Type::UsedFonts, {}, JsonObject {}, [&](WebView::DOMNodeProperties properties) {
            auto const& fonts = properties.properties.as_array();
            families.set(id, fonts.is_empty() ? String {} : fonts.at(0).as_object().get_string("name"sv).value());
        });
    }
    VERIFY(Test::spin_until([&] { return families.size() == nodes.size(); }));
    return families;
}

#ifndef AK_OS_MACOS
TEST_CASE(text_is_in_the_bundled_font_without_installed_fonts)
{
    Test::HeadlessTestEnvironment environment { "TestUsedFontsBundled"sv };
    auto configuration = ByteString::formatted("{}/fonts.conf", environment.directory());
    auto file = TRY_OR_FAIL(Core::File::open(configuration, Core::File::OpenMode::Write));
    TRY_OR_FAIL(file->write_until_depleted("<fontconfig/>"sv));
    TRY_OR_FAIL(Core::Environment::set("FONTCONFIG_FILE"sv, configuration, Core::Environment::Overwrite::Yes));

    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    EXPECT_EQ(first_fonts(*view, "<p id=text>Well hello friends</p>"sv).get("text"sv).value(), "SerenitySans"sv);
}
#else
TEST_CASE(generic_font_families_follow_the_content_language)
{
    struct {
        StringView generic;
        StringView language;
        StringView family;
    } const expectations[] {
        { "sans-serif"sv, "zh"sv, "PingFang SC"sv },
        { "sans-serif"sv, "zh-Hant-CN"sv, "PingFang TC"sv },
        { "sans-serif"sv, "JA-jp"sv, "Hiragino Sans"sv },
        { "sans-serif"sv, "ko"sv, "Apple SD Gothic Neo"sv },
        { "serif"sv, "zh-Hans-TW"sv, "Songti SC"sv },
        { "serif"sv, "zh-TW"sv, "Songti TC"sv },
        { "serif"sv, "zh-HK"sv, "Songti TC"sv },
        { "serif"sv, "ja"sv, "Hiragino Mincho ProN"sv },
        { "serif"sv, "ko"sv, "AppleMyungjo"sv },
    };
    StringBuilder html;
    size_t index = 0;
    for (auto const& [generic, language, family] : expectations) {
        html.appendff("<div id=default-{} style='font-family: {}'><p lang={}><span id=actual-{}>1A</span></p></div>", index, generic, language, index);
        html.appendff("<p id=family-{} style='font-family: \"{}\"'>1A</p>", index, family);
        ++index;
    }

    Test::HeadlessTestEnvironment environment { "TestUsedFontsLanguage"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    auto fonts = first_fonts(*view, html.string_view());
    for (index = 0; index < array_size(expectations); ++index) {
        auto font_of = [&](StringView name) { return fonts.get(MUST(String::formatted("{}-{}", name, index))).value(); };
        auto is_installed = font_of("family"sv) == expectations[index].family;
        EXPECT_EQ(font_of("actual"sv), is_installed ? font_of("family"sv) : font_of("default"sv));
    }
}

TEST_CASE(generic_fonts_follow_font_feature_values_changes)
{
    struct {
        StringView language;
        StringView generic;
        StringView family;
    } const fonts[] {
        { "ja"sv, "serif"sv, "Hiragino Mincho ProN"sv },
        { "ja"sv, "sans-serif"sv, "Hiragino Sans"sv },
        { "ko"sv, "sans-serif"sv, "Apple SD Gothic Neo"sv },
    };

    Test::HeadlessTestEnvironment environment { "TestUsedFontsFeatureValues"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();
    Optional<Utf16String> title;
    view->on_title_change = [&](Utf16String const& new_title) { title = new_title; };
    for (auto const& [language, generic, family] : fonts) {
        // NB: The annotation forms of the characters, which put them into circles and parentheses, are wider.
        auto html = MUST(String::formatted(R"~~~(
<p id=family style="font-family: '{1}'">1A</p>
<span id=target lang={0} style="display: inline-block; font-variant-alternates: annotation(foo); font-family: {2}">1A</span>
<script>
    const width = () => target.getBoundingClientRect().width;
    const plainWidth = width();
    const style = document.createElement("style");
    style.textContent = "@font-feature-values '{1}' {{ @annotation {{ foo: 1; }} }}";
    const results = [];
    for (let i = 0; i < 2; ++i) {{
        document.body.append(style);
        results.push(width() > plainWidth);
        style.remove();
        results.push(width() === plainWidth);
    }}
    document.title = results.join();
</script>)~~~",
            language, family, generic));
        title = {};
        auto is_installed = first_fonts(*view, html).get("family"sv).value() == family;
        VERIFY(Test::spin_until([&] { return title.has_value(); }));
        if (is_installed)
            EXPECT_EQ(*title, "true,true,true,true"sv);
    }
}
#endif
