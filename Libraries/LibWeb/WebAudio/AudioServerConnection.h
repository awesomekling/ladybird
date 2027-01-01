/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Export.h>

class AudioServerEndpoint;

namespace Web::WebAudio {

// Gets the server's end of a new channel to the AudioServer, through the Browser.
using AudioServerConnector = Function<void(IPC::ChannelEnd<AudioServerEndpoint>)>;

// This process plays and records through connections that the connector makes. Called once, on the main thread.
WEB_API void set_audio_server_connector(AudioServerConnector);

}
