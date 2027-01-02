/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibIPC/ChannelEnd.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/HelperProcess.h>
#include <LibWebView/ProcessManager.h>
#include <LibWebView/RustFFI.h>
#include <LibWebView/SiteStorage.h>
#include <LibWebView/StringFFI.h>

namespace WebView {

// How long a store process that was told to end may take to do so.
static constexpr int STORE_PROCESS_EXIT_TIMEOUT_MS = 5000;

NonnullOwnPtr<SiteStorage> SiteStorage::create(IsPrivate is_private, Optional<ByteString> const& profile_data, ProfileIsNewer profile_is_newer)
{
    return adopt_own(*new SiteStorage(is_private, profile_data, profile_is_newer));
}

SiteStorage::SiteStorage(IsPrivate is_private, Optional<ByteString> const& profile_data, ProfileIsNewer profile_is_newer)
    : m_is_private(is_private)
{
    auto launch = [](void* context, FFI::FfiBytes site, FFI::FfiBytes directory, LadybirdIPCTransportHandle server_end) {
        auto const& storage = *static_cast<SiteStorage const*>(context);
        auto handle = IPC::transport_handle_from_ffi(server_end);
        auto result = launch_store_process(string_view(site), directory.length > 0 ? string_view(directory) : Optional<StringView> {}, storage.m_is_private, handle);
        if (result.is_error()) {
            warnln("Unable to launch a store process: {}", result.error());
            return u64 { 0 };
        }
        return result.value().child_id;
    };
    auto end = [](void* context, u64 child_id) {
        // NB: The storage of the profile goes with Hub, which takes all of its processes with it. So does that of a
        //     private session that is still open then, which can outlast the application.
        auto const& storage = *static_cast<SiteStorage const*>(context);
        if (Application::is_initialized() && (!storage.m_is_being_destroyed || storage.m_is_private == IsPrivate::Yes))
            Application::process_manager().force_exit_after_timeout(child_id, STORE_PROCESS_EXIT_TIMEOUT_MS);
    };
    m_storage = FFI::webview_site_storage_create(profile_data.has_value() ? ffi_bytes(*profile_data) : FFI::FfiBytes {}, profile_is_newer == ProfileIsNewer::Yes, this, launch, end);
}

SiteStorage::~SiteStorage()
{
    m_is_being_destroyed = true;
    FFI::webview_site_storage_destroy(m_storage);
}

void SiteStorage::connect(String const& storage_key, IPC::ChannelEnd<StoreServerEndpoint> const& agent)
{
    auto result = agent.handle().hand_over_to_rust([&](LadybirdIPCTransportHandle handle) {
        FFI::webview_site_storage_connect(m_storage, ffi_bytes(storage_key), handle);
    });
    if (result.is_error())
        warnln("Unable to connect an agent to a store process: {}", result.error());
}

Vector<String> SiteStorage::storage_keys() const
{
    Vector<String> storage_keys;
    FFI::webview_site_storage_for_each_storage_key(m_storage, &storage_keys, [](void* context, FFI::FfiBytes storage_key) {
        static_cast<Vector<String>*>(context)->append(MUST(String::from_utf8(string_view(storage_key))));
    });
    return storage_keys;
}

// Gives a function to call once to the other side of the C ABI, as a context and a callback that takes it.
template<typename Argument>
static void call_and_delete(void* context, Argument argument)
{
    auto on_done = adopt_own(*static_cast<Function<void(Argument)>*>(context));
    (*on_done)(argument);
}

void SiteStorage::indexed_db_usage(String const& storage_key, Function<void(u64)> on_done) const
{
    auto* context = new Function<void(u64)>(move(on_done));
    FFI::webview_site_storage_indexed_db_usage(m_storage, ffi_bytes(storage_key), context, call_and_delete<u64>);
}

void SiteStorage::clear_indexed_db_written_since(ReadonlySpan<String> storage_keys, UnixDateTime since, Function<void(bool)> on_done)
{
    Vector<FFI::FfiBytes> keys;
    keys.ensure_capacity(storage_keys.size());
    for (auto const& storage_key : storage_keys)
        keys.unchecked_append(ffi_bytes(storage_key));
    auto* context = new Function<void(bool)>(move(on_done));
    FFI::webview_site_storage_clear_indexed_db_written_since(m_storage, keys.data(), keys.size(), since.milliseconds_since_epoch(), context, call_and_delete<bool>);
}

Requests::CacheSizes SiteStorage::sizes_written_since(UnixDateTime since) const
{
    Requests::CacheSizes sizes;
    FFI::webview_site_storage_sizes_written_since(m_storage, since.milliseconds_since_epoch(), &sizes.since_requested_time, &sizes.total);
    return sizes;
}

}
