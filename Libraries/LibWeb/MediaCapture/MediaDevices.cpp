/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/MediaCapture/MediaDevices.h>

namespace Web::MediaCapture {

extern "C" {
// Defined in Bindings/Rust/src/media_capture/media_devices.rs.
void web_rust_media_devices_end_tracks_without_permission(MediaDevices*);
void web_rust_media_devices_system_focus_changed(MediaDevices*);

// Called by Bindings/Rust/src/media_capture/camera_server.rs.
bool web_camera_server_connect(LadybirdIPCTransportHandle client);

// Called by Libraries/LibScreenCapture/Rust/src/connection.rs.
bool screen_capture_client_connect_to_server(LadybirdIPCTransportHandle client);
}

void MediaDevices::end_tracks_without_permission()
{
    web_rust_media_devices_end_tracks_without_permission(this);
}

void MediaDevices::system_focus_changed()
{
    web_rust_media_devices_system_focus_changed(this);
}

// NB: A connection serves the thread that made it.
template<typename ServerEndpoint>
static thread_local NeverDestroyed<Function<void(IPC::ChannelEnd<ServerEndpoint>)>> s_server_connector;

// False if this thread has no connector.
template<typename ServerEndpoint>
static bool connect_to_server(LadybirdIPCTransportHandle client)
{
    IPC::ChannelEnd<ServerEndpoint> client_end { IPC::transport_handle_from_ffi(client) };
    if (!*s_server_connector<ServerEndpoint>)
        return false;
    (*s_server_connector<ServerEndpoint>)(move(client_end));
    return true;
}

void set_camera_server_connector(Function<void(IPC::ChannelEnd<CameraServerEndpoint>)> connector)
{
    *s_server_connector<CameraServerEndpoint> = move(connector);
}

void set_screen_capture_server_connector(Function<void(IPC::ChannelEnd<ScreenCaptureServerEndpoint>)> connector)
{
    *s_server_connector<ScreenCaptureServerEndpoint> = move(connector);
}

bool web_camera_server_connect(LadybirdIPCTransportHandle client)
{
    return connect_to_server<CameraServerEndpoint>(client);
}

bool screen_capture_client_connect_to_server(LadybirdIPCTransportHandle client)
{
    return connect_to_server<ScreenCaptureServerEndpoint>(client);
}

}
