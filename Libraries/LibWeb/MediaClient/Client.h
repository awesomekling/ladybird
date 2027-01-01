/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>
#include <LibWeb/MediaClient/RustFFI.h>

class MediaServerEndpoint;

namespace MediaClient {

// A reference to the connection of this thread to its MediaServer, which the client in Rust holds.
class WEB_API Client final : public RefCounted<Client> {
public:
    using ServerConnector = Function<void(IPC::ChannelEnd<MediaServerEndpoint>)>;

    // Installed by the process that reaches the Browser, which spawns a MediaServer for each client that it is handed. If
    // it cannot, the client is dropped, and the connection dies.
    static void set_server_connector(ServerConnector);

    // The process's connection to its MediaServer, established on first use and dropped once it has had no
    // sessions for a while. Each connection is a fresh server process.
    static ErrorOr<NonnullRefPtr<Client>, ByteString> acquire();

    ~Client();

    // False for a client that was lost because no server could be launched for it.
    bool did_server_start() const;
    void shutdown();

private:
    friend class RemoteLiveAudioSource;
    explicit Client(RustFFI::Client const*);

    RustFFI::Client const* m_client { nullptr };
};

}
