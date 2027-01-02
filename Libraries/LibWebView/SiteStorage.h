/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <LibIPC/Forward.h>
#include <LibRequests/CacheSizes.h>
#include <LibWebView/Forward.h>

class StoreServerEndpoint;

namespace WebView::FFI {

struct SiteStorage;

}

namespace WebView {

// What the sites of a browsing session store in processes of their own, which Hub launches and connects agents to. See
// Libraries/LibWebView/Rust/src/site_storage/mod.rs.
class WEBVIEW_API SiteStorage {
    AK_MAKE_NONCOPYABLE(SiteStorage);
    AK_MAKE_NONMOVABLE(SiteStorage);
    AK_ALLOC_WITH_KMALLOC;

public:
    enum class ProfileIsNewer {
        No,
        Yes,
    };
    // Without a directory of profile data, everything is kept in memory for as long as the session lasts. So it is if a
    // newer version of Ladybird wrote the profile, whose files are left alone then.
    static NonnullOwnPtr<SiteStorage> create(IsPrivate, Optional<ByteString> const& profile_data = {}, ProfileIsNewer = ProfileIsNewer::No);
    ~SiteStorage();

    void connect(String const& storage_key, IPC::ChannelEnd<StoreServerEndpoint> const&);

    Vector<String> storage_keys() const;

    // The functions below call back with their answer, which they wait for a store process to give.
    void indexed_db_usage(String const& storage_key, Function<void(u64)> on_done) const;
    void clear_indexed_db_written_since(ReadonlySpan<String> storage_keys, UnixDateTime since, Function<void(bool success)> on_done);

    Requests::CacheSizes sizes_written_since(UnixDateTime) const;

private:
    SiteStorage(IsPrivate, Optional<ByteString> const& profile_data, ProfileIsNewer);

    IsPrivate m_is_private { IsPrivate::No };
    bool m_is_being_destroyed { false };
    FFI::SiteStorage const* m_storage { nullptr };
};

}
