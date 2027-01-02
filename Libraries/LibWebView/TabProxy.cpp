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
    withdraw_question();
    tab_proxies().remove(m_name);
    if (m_tunnel)
        FFI::webview_ssh_tunnel_destroy(m_tunnel);
}

Optional<int> TabProxy::ask_browser_for_ssh(StringView prompt)
{
    auto bytes = prompt.bytes();
    auto exit_code = FFI::webview_ssh_askpass_run({ bytes.data(), bytes.size() });
    return exit_code < 0 ? Optional<int> {} : exit_code;
}

void TabProxy::retry()
{
    if (!m_tunnel)
        return;
    m_waits_for_visible_view = false;
    m_user_declined = false;
    if (FFI::webview_ssh_tunnel_retry(m_tunnel))
        m_told_why_it_failed = false;
    m_timer->set_interval(CHECK_INTERVAL_WHILE_CONNECTING);
}

void TabProxy::view_did_become_visible()
{
    if (m_waits_for_visible_view)
        retry();
}

Vector<u64> TabProxy::views() const
{
    auto const* default_proxy = Application::request_server_manager().default_proxy();
    Vector<u64> view_ids;
    ViewImplementation::for_each_view([&](ViewImplementation& view) {
        if ((view.tab_proxy() ? view.tab_proxy() : default_proxy) == this)
            view_ids.append(view.view_id());
        return IterationDecision::Continue;
    });
    return view_ids;
}

static SshPrompt prompt_for(FFI::SshQuestionKind kind, String const& proxy_name, String subject, String detail, bool is_again)
{
    switch (kind) {
    case FFI::SshQuestionKind::NewHost:
        return {
            .title = MUST(String::formatted("Connect to {}?", proxy_name)),
            .text = MUST(String::formatted("This is your first connection to {}. Check that its key has this fingerprint:", subject)),
            .fingerprint = move(detail),
            .error = {},
            .asks_for_secret = false,
            .accept_label = "Connect"_string,
        };
    case FFI::SshQuestionKind::OtherKey:
        return {
            .title = MUST(String::formatted("Connect to {}?", proxy_name)),
            .text = MUST(String::formatted("{} now has another type of key than before, so it may not be the same computer. Only connect if its key has this fingerprint:", subject)),
            .fingerprint = move(detail),
            .error = {},
            .asks_for_secret = false,
            .accept_label = "Connect"_string,
        };
    case FFI::SshQuestionKind::Passphrase:
        return {
            .title = "Unlock your SSH key"_string,
            .text = MUST(String::formatted("Enter the passphrase for {}", subject)),
            .fingerprint = {},
            .error = is_again ? "That passphrase didn’t work."_string : Optional<String> {},
            .asks_for_secret = true,
            .accept_label = "Unlock"_string,
        };
    case FFI::SshQuestionKind::Password:
        return {
            .title = MUST(String::formatted("Connect to {}", proxy_name)),
            .text = MUST(String::formatted("Enter the password for {}", subject)),
            .fingerprint = {},
            .error = is_again ? "That password didn’t work."_string : Optional<String> {},
            .asks_for_secret = true,
            .accept_label = "Connect"_string,
        };
    case FFI::SshQuestionKind::Other:
        return {
            .title = MUST(String::formatted("Connect to {}", proxy_name)),
            .text = move(subject),
            .fingerprint = {},
            .error = is_again ? "That didn’t work."_string : Optional<String> {},
            .asks_for_secret = true,
            .accept_label = "Continue"_string,
        };
    }
    VERIFY_NOT_REACHED();
}

// The proxy whose question the user sees, as there is one at a time. The others wait.
static TabProxy* s_proxy_that_asks = nullptr;
static u64 s_next_question_id = 0;

void TabProxy::ask_user()
{
    if (s_proxy_that_asks)
        return;

    struct Context {
        String proxy_name;
        Optional<SshPrompt> prompt;
    } context { Application::settings().proxy_name(m_name), {} };
    FFI::webview_ssh_tunnel_take_question(m_tunnel, &context, [](void* opaque_context, FFI::SshQuestionKind kind, FFI::FfiBytes subject, FFI::FfiBytes detail, bool is_again) {
        auto& context = *static_cast<Context*>(opaque_context);
        auto to_string = [](FFI::FfiBytes bytes) { return String::from_utf8_with_replacement_character({ bytes.data, bytes.length }); };
        context.prompt = prompt_for(kind, context.proxy_name, to_string(subject), to_string(detail), is_again);
    });
    if (!context.prompt.has_value())
        return;

    auto is_visible = any_of(views(), [](u64 view_id) {
        auto view = ViewImplementation::find_view_by_id(view_id);
        return view.has_value() && view->traversable().system_visibility_state() == Web::HTML::VisibilityState::Visible;
    });
    if (!is_visible) {
        m_waits_for_visible_view = true;
        FFI::webview_ssh_tunnel_pause(m_tunnel);
        return;
    }

    auto question_id = s_next_question_id++;
    s_proxy_that_asks = this;
    m_question_id = question_id;
    Application::the().show_ssh_prompt(*context.prompt, [question_id](Optional<String> answer) {
        // NB: The question may be gone, and its proxy too.
        if (!s_proxy_that_asks || s_proxy_that_asks->m_question_id != question_id)
            return;
        auto& proxy = *exchange(s_proxy_that_asks, nullptr);
        proxy.m_question_id.clear();
        if (!answer.has_value()) {
            proxy.m_user_declined = true;
            FFI::webview_ssh_tunnel_pause(proxy.m_tunnel);
            return;
        }
        auto bytes = answer->bytes();
        FFI::webview_ssh_tunnel_answer(proxy.m_tunnel, { bytes.data(), bytes.size() });
    });
}

void TabProxy::withdraw_question()
{
    if (s_proxy_that_asks != this)
        return;
    s_proxy_that_asks = nullptr;
    m_question_id.clear();
    Application::the().close_ssh_prompt();
}

// NB: Laptops sleep and networks change, so ssh starts again whenever it ends. Meanwhile, no request goes out any other
//     way.
void TabProxy::check_tunnel()
{
    auto state = FFI::webview_ssh_tunnel_check(m_tunnel);
    if (s_proxy_that_asks == this && views().is_empty()) {
        // NB: The user closed the tab that the answer was for.
        withdraw_question();
        m_waits_for_visible_view = true;
        FFI::webview_ssh_tunnel_pause(m_tunnel);
        state = FFI::SshTunnelState::Paused;
    }
    if (state == FFI::SshTunnelState::Connecting)
        ask_user();
    else
        withdraw_question();
    m_timer->set_interval(state == FFI::SshTunnelState::Connecting ? CHECK_INTERVAL_WHILE_CONNECTING : CHECK_INTERVAL);

    auto was_connected = exchange(m_is_connected, state == FFI::SshTunnelState::Connected);
    // A view or a RequestServer may give this proxy up.
    NonnullRefPtr protected_this = *this;
    if (was_connected != m_is_connected)
        Application::request_server_manager().proxy_connection_changed({}, *this);
    else if (state != FFI::SshTunnelState::Failed && state != FFI::SshTunnelState::Paused)
        return;
    // NB: The user knows why there is no connection, or is not there to read it.
    if (state == FFI::SshTunnelState::Paused && (m_user_declined || m_waits_for_visible_view))
        return;

    if (m_is_connected) {
        m_has_connected = true;
        m_told_why_it_failed = false;
        if (Application::request_server_manager().default_proxy() == this)
            Application::the().default_proxy_did_connect({});
    }

    // NB: A tab that was just given the proxy waits for it. Nothing else tells the user why a proxy that gave up, or a
    //     default one that never worked, has no connection. A connection that is lost comes back by itself.
    auto gave_up = state == FFI::SshTunnelState::Paused
        || (!m_has_connected && Application::request_server_manager().default_proxy() == this);
    auto should_tell_user = !m_is_connected && gave_up && !exchange(m_told_why_it_failed, true);
    for (auto view_id : views()) {
        auto view = ViewImplementation::find_view_by_id(view_id);
        if (!view.has_value())
            continue;
        if (m_is_connected)
            view->tab_proxy_did_connect({});
        else if (view->tab_proxy_did_fail({}))
            should_tell_user = true;
    }
    if (!should_tell_user)
        return;

    String message;
    FFI::webview_ssh_tunnel_failure(m_tunnel, &message, [](void* context, FFI::FfiBytes bytes) {
        *static_cast<String*>(context) = String::from_utf8_with_replacement_character({ bytes.data, bytes.length });
    });
    Application::the().show_notice(MUST(String::formatted("Can’t connect to {}", Application::settings().proxy_name(m_name))), message);
}

}
