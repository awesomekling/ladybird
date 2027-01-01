/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibCore/Timer.h>
#include <LibWebView/Application.h>
#include <LibWebView/RequestServerManager.h>
#include <LibWebView/RustFFI.h>
#include <LibWebView/TabProxy.h>
#include <LibWebView/ViewImplementation.h>

namespace WebView {

static constexpr auto CHECK_INTERVAL_WHILE_CONNECTING = AK::Duration::from_milliseconds(50);
static constexpr auto CHECK_INTERVAL = AK::Duration::from_seconds(1);

static HashMap<String, TabProxy*>& tab_proxies()
{
    static NeverDestroyed<HashMap<String, TabProxy*>> proxies;
    return *proxies;
}

static bool is_url(StringView name)
{
    return name.contains("://"sv);
}

bool TabProxy::is_valid_name(StringView name)
{
    if (name.length() > 1024)
        return false;
    if (!is_url(name))
        return FFI::webview_ssh_tunnel_is_valid_host({ name.bytes().data(), name.length() });
    // NB: The name shows in the browser's UI, which is no place for a password.
    auto proxy = HTTP::Proxy::parse(name);
    return proxy.has_value() && proxy->userinfo.is_empty();
}

NonnullRefPtr<TabProxy> TabProxy::obtain(String name)
{
    if (auto proxy = tab_proxies().get(name); proxy.has_value())
        return **proxy;
    return adopt_ref(*new TabProxy(move(name)));
}

RefPtr<TabProxy> TabProxy::find(HTTP::Proxy const& proxy)
{
    for (auto& [_, tab_proxy] : tab_proxies()) {
        if (tab_proxy->m_proxy.is_same_server(proxy))
            return tab_proxy;
    }
    return nullptr;
}

TabProxy::TabProxy(String name)
    : m_name(move(name))
{
    tab_proxies().set(m_name, this);

    if (m_name == DIRECT_PROXY_ADDRESS) {
        m_proxy = HTTP::Proxy::direct();
        return;
    }

    if (is_url(m_name)) {
        if (auto proxy = HTTP::Proxy::parse(m_name); proxy.has_value()) {
            m_proxy = proxy.release_value();
            // NB: No name is looked up past the proxy, whether or not its URL asks for that.
            if (m_proxy.type == HTTP::Proxy::Type::SOCKS5)
                m_proxy.type = HTTP::Proxy::Type::SOCKS5Hostname;
            else if (m_proxy.type == HTTP::Proxy::Type::SOCKS4)
                m_proxy.type = HTTP::Proxy::Type::SOCKS4A;
            follow_settings();
            return;
        }
        // NB: This is no valid host for ssh either, so the requests of the tab fail.
    }

    m_is_connected = false;
    auto name_bytes = m_name.bytes();
    m_tunnel = FFI::webview_ssh_tunnel_create({ name_bytes.data(), name_bytes.size() });
    // The host resolves the names, as only it may know them.
    m_proxy = {
        .type = HTTP::Proxy::Type::SOCKS5Hostname,
        .host = m_name.to_byte_string(),
        .port = 0,
        .userinfo = {},
    };
    follow_settings();
    m_timer = Core::Timer::create_repeating(CHECK_INTERVAL_WHILE_CONNECTING, [this] { check_tunnel(); });
    m_timer->start();
}

HTTP::ProxyConfiguration TabProxy::configuration(bool includes_loopback) const
{
    auto proxy = m_proxy;
    proxy.includes_loopback = includes_loopback;
    if (m_tunnel) {
        // NB: Nothing can listen on port 0. The port of a tunnel that ended could be that of another program by now.
        proxy.host = "127.0.0.1"sv;
        proxy.port = m_is_connected ? FFI::webview_ssh_tunnel_port(m_tunnel) : 0;
    }
    return HTTP::ProxyConfiguration::from_proxy(proxy);
}

bool TabProxy::follow_settings()
{
    auto includes_localhost = any_of(Application::settings().proxies(), [&](auto const& saved) { return saved.address == m_name && saved.includes_localhost; });
    return exchange(m_proxy.includes_loopback, includes_localhost) != includes_localhost;
}

void TabProxy::saved_proxies_changed()
{
    for (auto& [_, proxy] : tab_proxies()) {
        if (!proxy->follow_settings())
            continue;
        ViewImplementation::for_each_view([&](ViewImplementation& view) {
            if (view.tab_proxy() == proxy)
                view.tab_proxy_did_change({});
            return IterationDecision::Continue;
        });
    }
}

TabProxy::~TabProxy()
{
    tab_proxies().remove(m_name);
    if (m_tunnel)
        FFI::webview_ssh_tunnel_destroy(m_tunnel);
}

// NB: Laptops sleep and networks change, so ssh starts again whenever it ends. Meanwhile, no request goes out any other
//     way.
void TabProxy::check_tunnel()
{
    auto state = FFI::webview_ssh_tunnel_check(m_tunnel);
    m_timer->set_interval(state == FFI::SshTunnelState::Connecting ? CHECK_INTERVAL_WHILE_CONNECTING : CHECK_INTERVAL);

    auto was_connected = exchange(m_is_connected, state == FFI::SshTunnelState::Connected);
    // A view or a RequestServer may give this proxy up.
    NonnullRefPtr protected_this = *this;
    if (was_connected != m_is_connected)
        Application::request_server_manager().proxy_connection_changed({}, *this);
    else if (state != FFI::SshTunnelState::Failed)
        return;

    String message;
    FFI::webview_ssh_tunnel_failure(m_tunnel, &message, [](void* context, FFI::FfiBytes bytes) {
        *static_cast<String*>(context) = String::from_utf8_with_replacement_character({ bytes.data, bytes.length });
    });

    auto const* default_proxy = Application::request_server_manager().default_proxy();
    Vector<u64> view_ids;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if ((view.tab_proxy() ? view.tab_proxy() : default_proxy) == this)
            view_ids.append(view.view_id());
        return IterationDecision::Continue;
    });
    for (auto view_id : view_ids) {
        auto view = ViewImplementation::find_view_by_id(view_id);
        if (!view.has_value())
            continue;
        if (m_is_connected)
            view->tab_proxy_did_connect({});
        else
            view->tab_proxy_did_fail({}, message);
    }
}

}
