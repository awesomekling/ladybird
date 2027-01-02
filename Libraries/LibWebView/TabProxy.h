/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibHTTP/Proxy.h>
#include <LibWebView/Export.h>

namespace WebView {

namespace FFI {

struct SshTunnel;

}

// What ssh wants to know from the user, in words for the user. Parts of it are what a host sent.
struct SshPrompt {
    String title;
    String text;
    Optional<String> fingerprint;
    // Why the user is asked again.
    Optional<String> error;
    bool asks_for_secret { false };
    String accept_label;
};

// A proxy that the user chose for a tab, or as the default one. Its name is the URL of the proxy, DIRECT_PROXY_ADDRESS,
// or else that of a host for ssh to connect to. All that go through the proxy share it, and ssh runs for as long as
// there are any.
class WEBVIEW_API TabProxy : public RefCounted<TabProxy> {
public:
    static bool is_valid_name(StringView);
    static NonnullRefPtr<TabProxy> obtain(String name);
    // The one that the proxy() is from, if it is still there.
    static RefPtr<TabProxy> find(HTTP::Proxy const&);
    static void saved_proxies_changed();
    // ssh starts this program again to ask the user something. Gives the exit code of the process if this is one of those.
    static Optional<int> ask_browser_for_ssh(StringView prompt);
    ~TabProxy();

    String const& name() const { return m_name; }
    // Tells this proxy from others for as long as it exists. See configuration() for where requests go.
    HTTP::Proxy const& proxy() const { return m_proxy; }
    // While the proxy is not connected, every request fails with this.
    HTTP::ProxyConfiguration configuration(bool includes_loopback) const;

    // If not, the views that go through the proxy hear of it once it is.
    bool is_connected() const { return m_is_connected; }

    // Connects again, which the proxy does not do by itself if the user did not answer what ssh asked.
    void retry();
    // The user is only asked while a view with the proxy is there to see.
    void view_did_become_visible();

private:
    explicit TabProxy(String name);

    // Returns whether that changed anything. A proxy that is gone from the settings no longer includes localhost.
    bool follow_settings();
    void check_tunnel();
    void ask_user();
    void withdraw_question();
    Vector<u64> views() const;

    String m_name;
    HTTP::Proxy m_proxy;
    bool m_is_connected { true };
    // Null for the URL of a proxy.
    FFI::SshTunnel* m_tunnel { nullptr };
    RefPtr<Core::Timer> m_timer;
    Optional<u64> m_question_id;
    bool m_waits_for_visible_view { false };
    bool m_user_declined { false };
    bool m_has_connected { false };
    bool m_told_why_it_failed { false };
};

}
