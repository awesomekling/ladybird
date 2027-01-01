/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibGC/Ptr.h>
#include <LibIPC/ChannelEnd.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

class CameraServerEndpoint;
class ScreenCaptureServerEndpoint;

namespace Web::MediaCapture {

// https://w3c.github.io/mediacapture-main/#mediadevices
// MediaDevices is implemented in Bindings/Rust/src/media_capture/media_devices.rs.
class MediaDevices final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(MediaDevices, media_devices)

public:
    // Ends every live track whose device the document may no longer use: the microphone's, the camera's, or both. A
    // track of a display is held to no permission.
    void end_tracks_without_permission();
    // getUserMedia() waits while the page lacks system focus, and the Window sees no event when that changes.
    void system_focus_changed();
};

// Installed by the process that reaches the Browser, which passes the client on to the CameraServer, and drops the client
// if there is no server to be had.
WEB_API void set_camera_server_connector(Function<void(IPC::ChannelEnd<CameraServerEndpoint>)>);

// Installed by the process that reaches Hub, which passes one client on to each ScreenCaptureServer of the process, and
// drops the client if there is no server.
WEB_API void set_screen_capture_server_connector(Function<void(IPC::ChannelEnd<ScreenCaptureServerEndpoint>)>);

}
