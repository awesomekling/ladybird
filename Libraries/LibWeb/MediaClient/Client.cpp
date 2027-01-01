/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/MediaClient/Client.h>
#include <LibWeb/MediaClient/RustFFI.h>

namespace MediaClient {

// A connection serves the thread that made it, so each agent has one of its own.
static thread_local NeverDestroyed<ServerConnector> s_server_connector;

void set_server_connector(ServerConnector connector)
{
    *s_server_connector = move(connector);
    if (!*s_server_connector)
        RustFFI::media_client_forget_client_of_this_thread();
}

bool RustFFI::media_client_connect_to_server(LadybirdIPCTransportHandle client)
{
    IPC::ChannelEnd<MediaServerEndpoint> end { IPC::transport_handle_from_ffi(client) };
    if (!*s_server_connector)
        return false;
    (*s_server_connector)(move(end));
    return true;
}

}
