/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/Format.h>
#include <AK/NeverDestroyed.h>
#include <AK/Vector.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/WebRTC/HelperConnection.h>

namespace Web::WebRTC {

struct RustHostLookupReply;

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/helper_connection.rs.
void web_rust_rtc_answer_host_lookup(RustHostLookupReply*, ReadonlySpan<ReadonlyBytes> addresses);
void web_rust_rtc_abandon_host_lookup(RustHostLookupReply*);

// Called by Bindings/Rust/src/web_rtc/helper_connection.rs.
bool web_rtc_launch_helper(LadybirdIPCTransportHandle client);
void web_rtc_resolve_host_for_helper(RustHostLookupReply*, ReadonlyBytes host);
}

static NeverDestroyed<HelperLauncher> s_launcher;

void set_helper_launcher(HelperLauncher launcher)
{
    *s_launcher = move(launcher);
}

bool web_rtc_launch_helper(LadybirdIPCTransportHandle ffi_client)
{
    IPC::ChannelEnd<WebRTCClientServerEndpoint> client { IPC::transport_handle_from_ffi(ffi_client) };
    if (!*s_launcher) {
        dbgln("WebRTC: No way to reach a WebRTC helper in this process");
        return false;
    }
    (*s_launcher)(move(client));
    return true;
}

// The helper learns that no answer comes if this is destroyed without one.
class HostLookupReply {
    AK_MAKE_NONCOPYABLE(HostLookupReply);

public:
    explicit HostLookupReply(RustHostLookupReply* reply)
        : m_reply(reply)
    {
    }

    HostLookupReply(HostLookupReply&& other)
        : m_reply(exchange(other.m_reply, nullptr))
    {
    }

    ~HostLookupReply()
    {
        if (m_reply)
            web_rust_rtc_abandon_host_lookup(m_reply);
    }

    void send(ReadonlySpan<ByteString> addresses)
    {
        Vector<ReadonlyBytes> address_bytes;
        address_bytes.ensure_capacity(addresses.size());
        for (auto const& address : addresses)
            address_bytes.unchecked_append(address.bytes());
        web_rust_rtc_answer_host_lookup(exchange(m_reply, nullptr), address_bytes);
    }

private:
    RustHostLookupReply* m_reply { nullptr };
};

void web_rtc_resolve_host_for_helper(RustHostLookupReply* rust_reply, ReadonlyBytes host)
{
    HostLookupReply reply { rust_reply };

    // NB: A lookup carries no site's state, so it goes to the RequestServer with no site.
    auto request_client = ResourceLoader::the().request_client_for_top_level_site({});
    if (!request_client) {
        reply.send({});
        return;
    }
    request_client->resolve_host(ByteString { StringView { host } }, Requests::RequestClient::HostCacheUse::Normal, [reply = move(reply)](Vector<ByteString> addresses, ByteString) mutable {
        reply.send(addresses);
    });
}

}
