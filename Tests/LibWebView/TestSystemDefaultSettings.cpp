/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/LexicalPath.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibFileSystem/FileSystem.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibURL/InternalURLs.h>
#include <LibURL/Parser.h>
#include <LibWebView/Settings.h>

#if !defined(AK_OS_WINDOWS)
#    include <sys/stat.h>
#endif

namespace {

// A profile and two system configuration directories, the first more important, all in a directory of the test's own.
class TestDirectory {
public:
    ByteString profile_path() const { return LexicalPath::join(m_root.path().string(), "profile"sv, "Settings.json"sv).string(); }
    ByteString other_profile_path() const { return LexicalPath::join(m_root.path().string(), "other-profile"sv, "Settings.json"sv).string(); }
    ByteString system_path(size_t index) const { return LexicalPath::join(m_root.path().string(), ByteString::number(index), "Ladybird"sv, "Settings.json"sv).string(); }
    Vector<ByteString> system_paths() const { return { system_path(0), system_path(1) }; }

    WebView::Settings create() const { return WebView::Settings::create(profile_path(), {}, system_paths()); }

private:
    Test::TemporaryDirectory m_root { "TestSystemDefaultSettings"sv };
};

}

static void write_file(ByteString const& path, StringView contents)
{
    MUST(Core::Directory::create(LexicalPath { path }.parent(), Core::Directory::CreateDirectories::Yes));
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted(contents.bytes()));
}

static ByteString read_file(ByteString const& path)
{
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Read));
    auto contents = MUST(file->read_until_eof());
    return ByteString { contents.bytes() };
}

static JsonValue read_json(ByteString const& path)
{
    return MUST(JsonValue::from_string(read_file(path)));
}

static JsonValue parse_json(StringView json)
{
    return MUST(JsonValue::from_string(json));
}

TEST_CASE(missing_system_files_change_nothing)
{
    TestDirectory directory;

    auto settings = directory.create();
    auto built_in_settings = WebView::Settings::create(directory.other_profile_path());
    EXPECT(settings.serialize_json().equals(built_in_settings.serialize_json()));
    EXPECT_EQ(settings.default_new_tab_page_url(), URL::about_newtab());

    // The profile's file holds what was changed, and no more.
    settings.set_restore_previous_session(true);
    EXPECT_EQ(read_file(directory.profile_path()), R"({"restorePreviousSession":true,"version":2})"sv);
}

TEST_CASE(new_profile_starts_from_system_defaults)
{
    TestDirectory directory;
    auto system_settings = R"({
        "newTabPageURL": "https://intranet.example/",
        "languages": ["de-DE", "de"],
        "appearance": { "colorTheme": "moss", "showHomeButton": true },
        "content": { "zoomPerHost": { "small.example": 1.5 } },
        "searchEngine": { "custom": [{ "name": "Intranet", "url": "https://search.example/?q=%s" }], "engine": "Intranet" },
        "autoplay": { "policy": "allow-audio-and-video", "siteFilters": [{ "filter": "video.example", "policy": "block-audio-and-video" }] },
        "configVariables": { "ui.toolbar.show_feedback_button": false }
    })"sv;
    write_file(directory.system_path(0), system_settings);

    auto settings = directory.create();
    EXPECT_EQ(settings.new_tab_page_url(), URL::URL { *URL::Parser::basic_parse("https://intranet.example/"sv) });
    EXPECT_EQ(settings.default_new_tab_page_url(), settings.new_tab_page_url());
    EXPECT_EQ(settings.languages(), (Vector<String> { "de-DE"_string, "de"_string }));
    EXPECT_EQ(settings.appearance().color_theme, WebView::ColorTheme::Moss);
    EXPECT(settings.appearance().show_home_button);
    EXPECT(settings.appearance().show_sidebar_button);
    EXPECT_EQ(settings.zoom_for_host("small.example"sv), 1.5);
    EXPECT_EQ(settings.search_engine_settings().engine->name, "Intranet"sv);
    EXPECT(settings.autoplay_settings().policy == Web::HTML::AutoplayPolicy::AllowAudioAndVideo);
    EXPECT(settings.autoplay_settings().site_filters.get("video.example"sv) == Web::HTML::AutoplayPolicy::BlockAudioAndVideo);
    EXPECT(!settings.config_variable_as_bool(WebView::ConfigVariableID::ShowFeedbackButton));

    // A save copies none of the defaults into the profile, and never writes a system file.
    settings.set_restore_previous_session(true);
    EXPECT_EQ(read_file(directory.profile_path()), R"({"restorePreviousSession":true,"version":2})"sv);
    EXPECT_EQ(read_file(directory.system_path(0)), system_settings);
    EXPECT(!FileSystem::exists(directory.system_path(1)));
}

TEST_CASE(a_changed_default_reaches_what_the_profile_never_set)
{
    TestDirectory directory;
    write_file(directory.system_path(0), R"({ "appearance": { "colorTheme": "moss" }, "restorePreviousSession": true })"sv);
    {
        auto settings = directory.create();
        auto appearance = settings.appearance();
        appearance.show_home_button = true;
        settings.set_appearance(appearance);
    }

    write_file(directory.system_path(0), R"({ "appearance": { "colorTheme": "lagoon" } })"sv);

    auto settings = directory.create();
    EXPECT_EQ(settings.appearance().color_theme, WebView::ColorTheme::Lagoon);
    EXPECT(settings.appearance().show_home_button);
    EXPECT(!settings.restore_previous_session());
}

TEST_CASE(a_choice_of_the_built_in_value_survives_another_default)
{
    TestDirectory directory;
    write_file(directory.system_path(0), R"({ "appearance": { "colorTheme": "moss" }, "searchEngine": { "engine": "Bing" } })"sv);
    {
        auto settings = directory.create();
        auto appearance = settings.appearance();
        appearance.color_theme = WebView::ColorTheme::Neutral;
        settings.set_appearance(appearance);
        settings.set_search_engine_settings({});
    }

    auto settings = directory.create();
    EXPECT_EQ(settings.appearance().color_theme, WebView::ColorTheme::Neutral);
    EXPECT(!settings.search_engine_settings().engine.has_value());
}

TEST_CASE(lists_are_replaced_and_objects_are_merged)
{
    TestDirectory directory;
    write_file(directory.system_path(0), R"({
        "languages": ["de-DE", "de"],
        "content": { "zoomPerHost": { "a.example": 1.5, "b.example": 2 } },
        "searchEngine": { "custom": [{ "name": "Intranet", "url": "https://search.example/?q=%s" }] }
    })"sv);
    {
        auto settings = directory.create();
        settings.set_languages({ "fr"_string });
        settings.set_zoom_for_host("c.example"_string, 1.25);
        settings.reset_host_setting(WebView::HostSetting::Zoom, "a.example"sv);
        settings.remove_custom_search_engine(*settings.find_search_engine_by_name("Intranet"sv));
    }

    auto saved_json = read_json(directory.profile_path());
    auto const& saved = saved_json.as_object();
    EXPECT(saved.get_object("content"sv)->get_object("zoomPerHost"sv)->get("a.example"sv)->is_null());
    EXPECT(saved.get_object("searchEngine"sv)->get("custom"sv)->is_null());

    write_file(directory.system_path(0), R"({
        "languages": ["de-DE", "de", "en"],
        "content": { "zoomPerHost": { "a.example": 1.5, "b.example": 3 } },
        "searchEngine": { "custom": [{ "name": "Intranet", "url": "https://search.example/?q=%s" }] }
    })"sv);

    auto settings = directory.create();
    EXPECT_EQ(settings.languages(), Vector<String> { "fr"_string });
    EXPECT_EQ(settings.zoom_for_host("a.example"sv), 1.0);
    EXPECT_EQ(settings.zoom_for_host("b.example"sv), 3.0);
    EXPECT_EQ(settings.zoom_for_host("c.example"sv), 1.25);
    EXPECT(!settings.find_search_engine_by_name("Intranet"sv).has_value());
}

TEST_CASE(the_dns_settings_of_a_profile_are_kept_whole)
{
    TestDirectory directory;
    write_file(directory.system_path(0), R"({ "dnsSettings": { "mode": "custom", "server": "dns.example", "port": 443, "type": "https", "path": "/dns-query" } })"sv);
    {
        // Another server at the same port and path.
        auto settings = directory.create();
        settings.set_dns_settings(WebView::DNSOverHTTPS { .server_address = "other.example"sv, .port = 443, .path = "/dns-query"sv, .validate_dnssec_locally = false });
    }

    // A server of the default's next type and port is no part of the profile's server.
    write_file(directory.system_path(0), R"({ "dnsSettings": { "mode": "custom", "server": "dns.example", "port": 853, "type": "tls" } })"sv);

    auto settings = directory.create();
    auto const* server = settings.dns_settings().get_pointer<WebView::DNSOverHTTPS>();
    EXPECT(server);
    if (!server)
        return;
    EXPECT_EQ(server->server_address, "other.example"sv);
    EXPECT_EQ(server->port, 443);
    EXPECT_EQ(server->path, "/dns-query"sv);
}

TEST_CASE(the_more_important_system_directory_wins_per_key)
{
    TestDirectory directory;
    write_file(directory.system_path(0), R"({ "appearance": { "colorTheme": "moss" } })"sv);
    write_file(directory.system_path(1), R"({ "appearance": { "colorTheme": "cherry", "showHomeButton": true }, "restorePreviousSession": true })"sv);

    auto settings = directory.create();
    EXPECT_EQ(settings.appearance().color_theme, WebView::ColorTheme::Moss);
    EXPECT(settings.appearance().show_home_button);
    EXPECT(settings.restore_previous_session());
}

TEST_CASE(broken_system_files_are_ignored)
{
    TestDirectory directory;
    auto built_in_settings = directory.create().serialize_json();

    for (auto contents : { "{ \"restorePreviousSession\": tru"sv, "[1, 2]"sv, "\"text\""sv, ""sv }) {
        write_file(directory.system_path(0), contents);
        EXPECT(directory.create().serialize_json().equals(built_in_settings));
    }

    // A directory in the file's place.
    MUST(FileSystem::remove(directory.system_path(0), FileSystem::RecursionMode::Disallowed));
    MUST(Core::Directory::create(directory.system_path(0), Core::Directory::CreateDirectories::Yes));
    EXPECT(directory.create().serialize_json().equals(built_in_settings));
    MUST(FileSystem::remove(directory.system_path(0), FileSystem::RecursionMode::Allowed));

#if !defined(AK_OS_WINDOWS)
    // A pipe with no writer, which would keep a read waiting forever.
    VERIFY(mkfifo(directory.system_path(0).characters(), 0600) == 0);
    EXPECT(directory.create().serialize_json().equals(built_in_settings));
    MUST(FileSystem::remove(directory.system_path(0), FileSystem::RecursionMode::Disallowed));
#endif

    // A file too large to be settings, valid as it may be.
    StringBuilder large;
    large.append(R"({ "restorePreviousSession": true, "padding": ")"sv);
    large.append_repeated('x', 1 * MiB);
    large.append(R"(" })"sv);
    write_file(directory.system_path(0), large.string_view());
    EXPECT(directory.create().serialize_json().equals(built_in_settings));

    // A broken file leaves a less important one in use.
    write_file(directory.system_path(0), "{"sv);
    write_file(directory.system_path(1), R"({ "restorePreviousSession": true })"sv);
    EXPECT(directory.create().restore_previous_session());
}

TEST_CASE(invalid_values_in_a_system_file_leave_the_built_in_ones)
{
    TestDirectory directory;
    write_file(directory.system_path(0), R"({
        "restorePreviousSession": "yes",
        "appearance": { "colorTheme": "plaid", "showHomeButton": true },
        "languages": 5,
        "content": "big",
        "unknownSetting": { "a": 1 }
    })"sv);

    auto settings = directory.create();
    EXPECT(!settings.restore_previous_session());
    EXPECT_EQ(settings.appearance().color_theme, WebView::ColorTheme::Neutral);
    EXPECT(settings.appearance().show_home_button);
    EXPECT_EQ(settings.content_settings().default_zoom_level_factor, 1.0);

    // What was not valid is no default the profile differs from.
    settings.set_restore_previous_session(true);
    EXPECT_EQ(read_file(directory.profile_path()), R"({"restorePreviousSession":true,"version":2})"sv);
}

TEST_CASE(the_profiles_own_file_is_no_system_file)
{
    // As when $XDG_CONFIG_DIRS names the user's own configuration directory.
    TestDirectory directory;
    write_file(directory.profile_path(), R"({ "version": 2, "restorePreviousSession": true })"sv);

    auto settings = WebView::Settings::create(directory.profile_path(), {}, { directory.profile_path() });
    settings.set_global_privacy_control(WebView::GlobalPrivacyControl::Yes);
    EXPECT(read_json(directory.profile_path()).equals(parse_json(R"({"restorePreviousSession":true,"globalPrivacyControl":true,"version":2})"sv)));
}

// Every member that is not an object, with the keys that lead to it. A key may have dots, as config variables do.
static void for_each_leaf(JsonObject const& object, Function<void(Vector<String> const&, JsonValue const&)> const& callback, Vector<String> keys = {})
{
    object.for_each_member([&](auto const& key, auto const& value) {
        keys.append(key);
        if (value.is_object())
            for_each_leaf(value.as_object(), callback, keys);
        else
            callback(keys, value);
        keys.take_last();
    });
}

static void change_every_flag_and_number(JsonObject& object)
{
    Vector<String> keys;
    object.for_each_member([&](auto const& key, auto const&) { keys.append(key); });
    for (auto const& key : keys) {
        auto& value = *object.get(key);
        if (value.is_object())
            change_every_flag_and_number(value.as_object());
        else if (value.is_bool())
            value = JsonValue { !value.as_bool() };
        else if (auto integer = value.get_integer<i64>(); integer.has_value())
            value = JsonValue { *integer + 1 };
        else if (value.is_number())
            value = JsonValue { value.get_double_with_precision_loss().value() + 0.25 };
    }
}

TEST_CASE(a_full_settings_file_of_an_older_version_keeps_every_setting)
{
    TestDirectory directory;
    auto built_in_settings = WebView::Settings::create_from_json(JsonObject {}).serialize_json();

    // An older version wrote every setting, as the settings serialize, and this file has another value for each.
    auto changed_settings = built_in_settings.as_object();
    change_every_flag_and_number(changed_settings);
    WebView::Settings::apply_changes(changed_settings, parse_json(R"({
        "newTabPageURL": "https://start.example/",
        "window": { "position": { "x": 10, "y": 20 } },
        "languages": ["fr-FR", "fr"],
        "appearance": { "showBookmarksBar": "onHover", "interfaceTheme": "dark", "websiteColorScheme": "light", "colorTheme": "moss" },
        "content": { "zoomPerHost": { "a.example": 1.5 }, "forceDarkPerHost": { "b.example": false } },
        "tabs": { "horizontalTabSize": "large", "verticalTabsPosition": "right", "verticalTabsExpandedWidth": 300, "tabProcesses": "perTab" },
        "searchEngine": { "custom": [{ "name": "Intranet", "url": "https://search.example/?q=%s", "suggestionsUrl": "https://search.example/s?q=%s" }], "engine": "Intranet" },
        "autoplay": { "policy": "block-audio-and-video", "siteFilters": [{ "filter": "video.example", "policy": "allow-audio-and-video" }] },
        "crashReportSending": "never",
        "contentBlockers": {
            "disabledSites": ["c.example"],
            "customSubscriptions": [{ "identifier": "subscription", "enabled": true, "url": "https://lists.example/list.txt" }],
            "localLists": [{ "identifier": "local", "enabled": false, "name": "Local" }],
            "customFilters": "##.ad"
        },
        "dnsSettings": { "mode": "custom", "server": "dns.example", "port": 853, "type": "tls", "dnssec": true, "auto": true, "exceptions": ["d.example"] }
    })"sv)
                                                           .as_object());
    built_in_settings.as_object().for_each_member([&](auto const& key, auto const& value) {
        if (value.is_object() && value.as_object().size() == 1 && value.as_object().get_string("policy"sv) == "ask"sv)
            changed_settings.set(key, parse_json(R"({ "policy": "block" })"sv));
    });
    auto older_file = WebView::Settings::create_from_json(changed_settings).serialize_json();
    for_each_leaf(built_in_settings.as_object(), [&](auto const& keys, auto const& built_in_value) {
        Optional<JsonValue const&> value = older_file.as_object().get(keys.first());
        for (auto const& key : keys.span().slice(1))
            value = value.has_value() && value->is_object() ? value->as_object().get(key) : Optional<JsonValue const&> {};
        if (!value.has_value() || value->equals(built_in_value))
            FAIL(MUST(String::formatted("{} has its built-in value", MUST(String::join(" > "sv, keys)))));
    });
    write_file(directory.profile_path(), older_file.serialized());

    // The file is read as before.
    auto settings = WebView::Settings::create(directory.profile_path());
    EXPECT(settings.serialize_json().equals(older_file));

    // A save writes every setting again, and the file reads back the same, also in a version that reads what is there
    // over the built-in defaults, as the older ones do.
    settings.replace_with_json(older_file, WebView::Settings::PersistChange::Yes);
    auto saved_file = read_json(directory.profile_path());
    EXPECT(saved_file.as_object().has("version"sv));
    EXPECT(WebView::Settings::create(directory.profile_path()).serialize_json().equals(older_file));
    EXPECT(WebView::Settings::create_from_json(saved_file).serialize_json().equals(older_file));

    // An older file of a profile that changed nothing is all built-in values. The platform's languages were in it.
    write_file(directory.profile_path(), WebView::Settings::create(directory.other_profile_path(), { "de-DE"_string }).serialize_json().serialized());
    auto unchanged_settings = WebView::Settings::create(directory.profile_path(), { "de-DE"_string });
    EXPECT_EQ(unchanged_settings.languages(), (Vector<String> { "de-DE"_string, "de"_string }));
    unchanged_settings.set_restore_previous_session(true);
    EXPECT_EQ(read_file(directory.profile_path()), R"({"restorePreviousSession":true,"version":2})"sv);
}

TEST_CASE(an_older_settings_file_takes_the_system_defaults_where_it_has_built_in_values)
{
    TestDirectory directory;

    // Older files hold every setting.
    auto older_settings = WebView::Settings::create(directory.other_profile_path()).serialize_json();
    older_settings.as_object().get_object("appearance"sv)->set("showHomeButton"sv, true);
    write_file(directory.profile_path(), older_settings.serialized());

    write_file(directory.system_path(0), R"({ "appearance": { "colorTheme": "moss", "showHomeButton": false }, "searchEngine": { "engine": "Bing" } })"sv);

    auto settings = directory.create();
    EXPECT_EQ(settings.appearance().color_theme, WebView::ColorTheme::Moss);
    EXPECT(settings.appearance().show_home_button);
    EXPECT_EQ(settings.search_engine_settings().engine->name, "Bing"sv);

    // Once saved, the file holds only what differs.
    settings.set_restore_previous_session(true);
    EXPECT(read_json(directory.profile_path()).equals(parse_json(R"({"appearance":{"showHomeButton":true},"restorePreviousSession":true,"version":2})"sv)));
}

TEST_CASE(settings_replaced_by_another_process_can_remove_a_default)
{
    TestDirectory directory;
    write_file(directory.system_path(0), R"({ "content": { "zoomPerHost": { "a.example": 1.5 } } })"sv);
    {
        // The UI sends every setting, as they are after its change.
        auto settings = directory.create();
        auto json = settings.serialize_json();
        json.as_object().get_object("content"sv)->get_object("zoomPerHost"sv)->remove("a.example"sv);
        settings.replace_with_json(json, WebView::Settings::PersistChange::Yes);
        EXPECT_EQ(settings.zoom_for_host("a.example"sv), 1.0);
    }

    EXPECT_EQ(directory.create().zoom_for_host("a.example"sv), 1.0);
}
