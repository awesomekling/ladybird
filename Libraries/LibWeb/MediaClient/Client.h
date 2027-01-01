/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>

class MediaServerEndpoint;

namespace MediaClient {

// Installed by the process that reaches the Browser, which spawns a MediaServer for each client that it is handed. If it
// cannot, the client is dropped, and the connection dies.
using ServerConnector = Function<void(IPC::ChannelEnd<MediaServerEndpoint>)>;
WEB_API void set_server_connector(ServerConnector);

}
