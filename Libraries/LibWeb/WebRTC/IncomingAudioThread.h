/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <LibIPC/ChannelEnd.h>
#include <LibIPC/Forward.h>

class ReceivedAudioWriterEndpoint;

namespace Web::WebRTC {

// Starts a thread that receives audio packets from a WebRTC helper for as long as the helper lives, whatever the main
// thread is doing. Returns the end of the connection that the helper sends the packets through.
ErrorOr<IPC::ChannelEnd<ReceivedAudioWriterEndpoint>> start_incoming_audio_thread();

}
