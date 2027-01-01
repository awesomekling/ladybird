/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>

class WebRTCClientServerEndpoint;

namespace Web::WebRTC {

// Has the Browser launch a helper that serves the client. If it does not, the client is dropped, which this process
// hears of as of a helper that died.
using HelperLauncher = Function<void(IPC::ChannelEnd<WebRTCClientServerEndpoint> client)>;
WEB_API void set_helper_launcher(HelperLauncher);

}
