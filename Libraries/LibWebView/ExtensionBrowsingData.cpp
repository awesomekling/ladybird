/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibURL/Parser.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionBrowsingData.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/FileDownloader.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/SiteStorage.h>
#include <LibWebView/StorageJar.h>
#include <LibWebView/ViewImplementation.h>

namespace WebView::ExtensionBrowsingData {

enum class IncludePort : u8 {
    No,
    Yes,
};

static bool is_storage_key_of_hosts(String const& storage_key, Optional<HashTable<String>> const& hosts, IncludePort include_port)
{
    // A storage key is the serialized origin. Only clear website storage, leaving
    // the browser's own pages and extensions alone even when no hosts were given.
    auto url = URL::Parser::basic_parse(storage_key);
    if (!url.has_value() || !url->scheme().is_one_of("http"sv, "https"sv, "file"sv))
        return false;
    if (!hosts.has_value())
        return true;
    // Firefox includes the port for local storage and IndexedDB but not session storage.
    if (include_port == IncludePort::Yes && url->port().has_value())
        return hosts->contains(MUST(String::formatted("{}:{}", url->serialized_host(), *url->port())));
    return hosts->contains(url->serialized_host());
}

static ErrorOr<void> clear_site_data(BrowsingSession& session, JsonObject const& options, UnixDateTime since, Optional<HashTable<String>> const& hosts)
{
    auto matches = [&](String const& storage_key, IncludePort include_port) {
        return is_storage_key_of_hosts(storage_key, hosts, include_port);
    };
    Function<bool(String const&)> matches_origin = [&](String const& key) { return matches(key, IncludePort::Yes); };

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/browsingData/removeLocalStorage
    if (options.get_bool("localStorage"sv).value()) {
        TRY(session.storage_jar->clear_matching(StorageEndpointType::LocalStorage, matches_origin));
        ViewImplementation::for_each_session_storage(session, [&](StorageJar& jar) {
            // Session storage is always transient.
            MUST(jar.clear_matching(StorageEndpointType::SessionStorage, [&](auto const& key) {
                return matches(key, IncludePort::No);
            }));
        });
    }

    // https://developer.chrome.com/docs/extensions/reference/api/browsingData#method-removeServiceWorkers
    // https://developer.chrome.com/docs/extensions/reference/api/browsingData#method-removeCacheStorage
    Function<bool(URL::Origin const&)> matches_worker_origin = [&](URL::Origin const& origin) {
        return matches(origin.serialize(), IncludePort::No);
    };
    if (options.get_bool("serviceWorkers"sv).value())
        TRY(session.service_worker_registry->clear_registrations_since(since, matches_worker_origin));
    if (options.get_bool("cacheStorage"sv).value())
        TRY(session.service_worker_registry->clear_caches_since(since, matches_worker_origin));

    if (options.get_bool("cookies"sv).value())
        TRY(session.cookie_jar->remove_cookies_created_since(since, hosts));
    return {};
}

static Optional<HashTable<String>> selected_hosts(JsonObject const& options)
{
    Optional<HashTable<String>> domains;
    if (auto hosts = options.get_array("hostnames"sv); hosts.has_value()) {
        domains.emplace();
        for (auto const& host : hosts->values())
            domains->set(host.as_string());
    }
    return domains;
}

// https://developer.chrome.com/docs/extensions/reference/api/browsingData#method-removeIndexedDB
static void clear_indexed_db(JsonObject const& options, UnixDateTime since, BrowsingDataScope scope, Function<void(bool success)> on_done)
{
    // Calls back once every session that was selected is done with it.
    struct Pending : public RefCounted<Pending> {
        explicit Pending(Function<void(bool)> on_done)
            : on_done(move(on_done))
        {
        }
        ~Pending() { on_done(success); }

        Function<void(bool)> on_done;
        bool success { true };
    };
    auto pending = make_ref_counted<Pending>(move(on_done));
    if (!options.get_bool("indexedDB"sv).value())
        return;

    auto hosts = selected_hosts(options);
    auto clear_session = [&](BrowsingSession& session) {
        auto storage_keys = session.site_storage->storage_keys();
        storage_keys.remove_all_matching([&](auto const& key) { return !is_storage_key_of_hosts(key, hosts, IncludePort::Yes); });
        session.site_storage->clear_indexed_db_written_since(storage_keys, since, [pending](bool success) { pending->success &= success; });
    };
    if (options.get_bool("defaultStore"sv).value())
        clear_session(Application::default_session());
    if (options.get_bool("privateStore"sv).value()) {
        if (auto session = Application::private_session_if_open(); session && scope.includes(*session))
            clear_session(*session);
    }
}

static ErrorOr<void> clear_site_data(JsonObject const& options, UnixDateTime since, BrowsingDataScope scope)
{
    auto domains = selected_hosts(options);
    if (options.get_bool("defaultStore"sv).value())
        TRY(clear_site_data(Application::default_session(), options, since, domains));
    if (options.get_bool("privateStore"sv).value()) {
        if (auto session = Application::private_session_if_open(); session && scope.includes(*session))
            TRY(clear_site_data(*session, options, since, domains));
    }
    return {};
}

static void clear_downloads_and_cache(JsonObject const& data, UnixDateTime start_time, BrowsingDataScope selected, ExtensionAPIReply reply)
{
    if (data.get_bool("downloads"sv).value() && !Application::the().file_downloader().remove_inactive_downloads_created_since(start_time, selected))
        return reply("Could not clear download history"_string, {});
    if (!data.get_bool("cache"sv).value())
        return reply({}, "null"_string);

    struct PendingClear : RefCounted<PendingClear> {
        explicit PendingClear(ExtensionAPIReply reply)
            : reply(move(reply))
        {
        }
        ExtensionAPIReply reply;
    };
    auto pending = adopt_ref(*new PendingClear(move(reply)));
    selected.websites_only = true;
    auto promise = RequestServerManager::the().clear_cache(start_time, selected);
    promise->when_resolved([pending](Empty) { pending->reply({}, "null"_string); })
        .when_rejected([pending](Error const& error) {
            warnln("Unable to clear the HTTP cache: {}", error);
            pending->reply("Could not clear the HTTP cache"_string, {});
        });
}

// The Hub validated the complete selection and its filters in web_extensions/browsing_data.rs.
void remove(Extension const& extension, StringView options_json, ExtensionAPIReply reply)
{
    auto removal = MUST(JsonValue::from_string(options_json));
    auto const& options = removal.as_object();
    // A shared disk cache cannot tell website entries from those of extension pages.
    bool cache = options.get_bool("cache"sv).value();
    if (cache && !RequestServerManager::the().uses_site_request_servers())
        return reply("Cannot clear only website caches with a shared RequestServer"_string, {});
    bool history = options.get_bool("history"sv).value();
    bool site_data = options.get_bool("cookies"sv).value() || options.get_bool("localStorage"sv).value() || options.get_bool("indexedDB"sv).value()
        || options.get_bool("serviceWorkers"sv).value() || options.get_bool("cacheStorage"sv).value();
    if (!cache && !options.get_bool("downloads"sv).value() && !site_data) {
        if (history)
            return ExtensionPlaces::clear_history(extension, move(reply));
        return reply({}, "null"_string);
    }

    BrowsingDataScope scope;
    if (extension.may_run_in(IsPrivate::Yes)) {
        if (auto session = Application::private_session_if_open())
            scope.private_session_id = session->id();
    }
    auto clear_data = [id = extension.id(), serial = extension.load_serial(), scope, site_data, removal = move(removal)](ExtensionAPIReply reply) {
        // The UI can answer after the extension was unloaded or its permissions changed.
        auto current = Application::extension_registry().find_by_id(id);
        if (!current || current->load_serial() != serial || !current->has_api_permission("browsingData"sv))
            return reply("The extension can no longer clear browsing data"_string, {});
        // A private browsing reset can leave the old session alive while a new one is open.
        auto private_session = Application::private_session_if_open();
        auto selected = current->may_run_in(IsPrivate::Yes) && private_session && scope.includes(*private_session) ? scope : BrowsingDataScope {};
        auto const& data = removal.as_object();
        auto since = data.get_i64("since"sv).value();
        auto start_time = since == 0 ? UnixDateTime::earliest() : UnixDateTime::from_milliseconds_since_epoch(since);
        if (site_data) {
            if (auto result = clear_site_data(data, start_time, selected); result.is_error()) {
                warnln("Unable to clear site data: {}", result.error());
                return reply("Could not clear site data"_string, {});
            }
        }
        clear_indexed_db(data, start_time, selected, [data = JsonObject { data }, start_time, selected, reply = move(reply)](bool success) mutable {
            if (!success)
                return reply("Could not clear site data"_string, {});
            clear_downloads_and_cache(data, start_time, selected, move(reply));
        });
    };
    if (history)
        ExtensionPlaces::clear_history(extension, move(reply), move(clear_data));
    else
        clear_data(move(reply));
}

}
