/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibAudio/AudioDevices.h>
#include <LibCamera/CaptureStream.h>
#include <LibCamera/Devices.h>
#include <LibCamera/StreamRequest.h>
#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibGC/Weak.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaCapture/MediaDevices.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Bindings/MediaDeviceInfo.h>

namespace Web::MediaCapture {

// Bindings/Rust/src/media_capture/media_devices.rs shares these layouts.
struct DeviceABI {
    FlatPtr dom_device_id;
    FlatPtr label;
    FlatPtr group_id;
    bool is_default;
    u32 sample_rate_hz;
    u32 channel_count;
};

enum class DeviceAccess : u8 {
    Granted,
    NotPermitted,
    NotReadable,
    Failed,
};

using OnDevice = void (*)(void* devices, DeviceABI);
using OnMicrophoneOpened = void (*)(GC::Cell* opening, DeviceAccess);
using OnCameraOpened = void (*)(GC::Cell* opening, DeviceAccess, Camera::CaptureStream*, Camera::StreamRequest settings);

extern "C" {
// Defined in Bindings/Rust/src/media_capture/media_devices.rs.
void web_rust_media_devices_audio_device_list_changed(MediaDevices*);
void web_rust_media_devices_camera_list_changed(MediaDevices*);
void web_rust_media_devices_end_tracks_without_permission(MediaDevices*);
void web_rust_media_devices_system_focus_changed(MediaDevices*);

// Called by Bindings/Rust/src/media_capture/media_devices.rs.
u64 web_media_devices_add_audio_device_list_listener(MediaDevices*);
void web_media_devices_remove_audio_device_list_listener(u64 listener_id);
bool web_media_devices_has_audio_device_list();
bool web_media_devices_request_fresh_audio_device_list();
u64 web_media_devices_add_camera_list_listener(MediaDevices*);
void web_media_devices_remove_camera_list_listener(u64 listener_id);
void web_media_devices_ensure_watching_cameras();
bool web_media_devices_has_camera_list();
bool web_media_devices_request_fresh_camera_list();
void web_media_devices_for_each_device(Bindings::MediaDeviceKind, void* devices, OnDevice);
void web_media_devices_start_audio_capture(TrackMedia*, HTML::Window*, FlatPtr platform_device_id, GC::Cell* opening, OnMicrophoneOpened);
void web_media_devices_open_camera(HTML::Window*, FlatPtr platform_device_id, Camera::StreamRequest const*, GC::Cell* opening, OnCameraOpened);

// Called by Bindings/Rust/src/media_capture/camera_source.rs.
void web_camera_stream_set_on_gone(Camera::CaptureStream*, void const* source, void (*on_gone)(void const* source));
void web_camera_stream_attach_reader(Camera::CaptureStream*, LadybirdIPCTransportHandle reader);
void web_camera_stream_release(Camera::CaptureStream*);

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

u64 web_media_devices_add_audio_device_list_listener(MediaDevices* media_devices)
{
    return Audio::AudioDevices::the().add_devices_changed_listener([weak_media_devices = GC::Weak { *media_devices }] {
        if (auto media_devices = weak_media_devices.ptr())
            web_rust_media_devices_audio_device_list_changed(media_devices.ptr());
    });
}

void web_media_devices_remove_audio_device_list_listener(u64 listener_id)
{
    Audio::AudioDevices::the().remove_devices_changed_listener(listener_id);
}

bool web_media_devices_has_audio_device_list()
{
    return Audio::AudioDevices::the().has_device_list();
}

bool web_media_devices_request_fresh_audio_device_list()
{
    return Audio::AudioDevices::the().request_fresh_device_list();
}

u64 web_media_devices_add_camera_list_listener(MediaDevices* media_devices)
{
    return Camera::Devices::the().add_devices_changed_listener([weak_media_devices = GC::Weak { *media_devices }] {
        if (auto media_devices = weak_media_devices.ptr())
            web_rust_media_devices_camera_list_changed(media_devices.ptr());
    });
}

void web_media_devices_remove_camera_list_listener(u64 listener_id)
{
    Camera::Devices::the().remove_devices_changed_listener(listener_id);
}

void web_media_devices_ensure_watching_cameras()
{
    Camera::Devices::the().ensure_watching();
}

bool web_media_devices_has_camera_list()
{
    return Camera::Devices::the().has_device_list();
}

bool web_media_devices_request_fresh_camera_list()
{
    return Camera::Devices::the().request_fresh_device_list();
}

template<typename Device>
static DeviceABI device_to_abi(Device const& device)
{
    return {
        .dom_device_id = Utf16String::from_utf8_with_replacement_character(device.dom_device_id.view()).into_raw(),
        .label = Utf16String::from_utf8_with_replacement_character(device.label.view()).into_raw(),
        .group_id = Utf16String::from_utf8_with_replacement_character(device.group_id.view()).into_raw(),
        .is_default = device.is_default,
        .sample_rate_hz = 0,
        .channel_count = 0,
    };
}

static void for_each_audio_device(Vector<Audio::AudioDeviceInfo> const& audio_devices, void* devices, OnDevice on_device)
{
    for (auto const& audio_device : audio_devices) {
        auto device = device_to_abi(audio_device);
        device.sample_rate_hz = audio_device.sample_rate_hz;
        device.channel_count = audio_device.channel_count;
        on_device(devices, device);
    }
}

void web_media_devices_for_each_device(Bindings::MediaDeviceKind kind, void* devices, OnDevice on_device)
{
    switch (kind) {
    case Bindings::MediaDeviceKind::Audioinput:
        for_each_audio_device(Audio::AudioDevices::the().input_devices(), devices, on_device);
        return;
    case Bindings::MediaDeviceKind::Audiooutput:
        for_each_audio_device(Audio::AudioDevices::the().output_devices(), devices, on_device);
        return;
    case Bindings::MediaDeviceKind::Videoinput:
        for (auto const& camera : Camera::Devices::the().devices())
            on_device(devices, device_to_abi(camera));
        return;
    }
    VERIFY_NOT_REACHED();
}

static DeviceAccess device_access(ErrorOr<void> const& access)
{
    if (!access.is_error())
        return DeviceAccess::Granted;
    if (access.error().is_errno() && access.error().code() == EPERM)
        return DeviceAccess::NotPermitted;
    if (access.error().is_errno() && access.error().code() == EIO)
        return DeviceAccess::NotReadable;
    return DeviceAccess::Failed;
}

void web_media_devices_start_audio_capture(TrackMedia* track_media, HTML::Window* window, FlatPtr platform_device_id, GC::Cell* opening, OnMicrophoneOpened on_opened)
{
    GC::Ptr<GC::Function<void(ErrorOr<void>)>> on_started;
    if (opening) {
        on_started = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *opening }, on_opened), [](auto& opening, auto& on_opened, ErrorOr<void> access) {
            on_opened(opening.ptr(), device_access(access));
        });
    }
    track_media->start_audio_capture(window->page(), Utf16String::from_raw(platform_device_id).to_byte_string(), on_started);
}

void web_media_devices_open_camera(HTML::Window* window, FlatPtr platform_device_id, Camera::StreamRequest const* request, GC::Cell* opening, OnCameraOpened on_opened)
{
    auto device_id = Utf16String::from_raw(platform_device_id).to_byte_string();
    Camera::StreamRequest stream_request {
        .width = min(request->width, Camera::MAXIMUM_PICTURE_DIMENSION),
        .height = min(request->height, Camera::MAXIMUM_PICTURE_DIMENSION),
        .frame_rate = request->frame_rate,
    };
    auto promise = window->page().client().create_camera_capture_stream(device_id, stream_request);
    promise->when_resolved([opening = GC::Root<GC::Cell>(*opening), on_opened](NonnullRefPtr<Camera::CaptureStream>& stream) {
        Camera::StreamRequest settings {
            .width = stream->width(),
            .height = stream->height(),
            .frame_rate = stream->frame_rate(),
        };
        on_opened(opening.ptr(), DeviceAccess::Granted, &NonnullRefPtr { stream }.leak_ref(), settings);
    });
    promise->when_rejected([opening = GC::Root<GC::Cell>(*opening), on_opened](Error& error) {
        on_opened(opening.ptr(), device_access(Error::copy(error)), nullptr, {});
    });
}

void web_camera_stream_set_on_gone(Camera::CaptureStream* stream, void const* source, void (*on_gone)(void const* source))
{
    stream->on_capture_lost = [source, on_gone] { on_gone(source); };
    stream->on_capture_ended = [source, on_gone] { on_gone(source); };
}

void web_camera_stream_attach_reader(Camera::CaptureStream* stream, LadybirdIPCTransportHandle reader)
{
    stream->attach_reader(IPC::ChannelEnd<PictureFeedServerEndpoint> { IPC::transport_handle_from_ffi(reader) });
}

void web_camera_stream_release(Camera::CaptureStream* stream)
{
    stream->on_capture_lost = nullptr;
    stream->on_capture_ended = nullptr;
    stream->unref();
}

using ScreenCaptureServerConnector = Function<void(IPC::ChannelEnd<ScreenCaptureServerEndpoint>)>;

// A connection serves the thread that made it.
static thread_local NeverDestroyed<ScreenCaptureServerConnector> s_screen_capture_server_connector;

void set_screen_capture_server_connector(ScreenCaptureServerConnector connector)
{
    *s_screen_capture_server_connector = move(connector);
}

// False if this thread has no connector.
bool screen_capture_client_connect_to_server(LadybirdIPCTransportHandle client)
{
    IPC::ChannelEnd<ScreenCaptureServerEndpoint> client_end { IPC::transport_handle_from_ffi(client) };
    if (!*s_screen_capture_server_connector)
        return false;
    (*s_screen_capture_server_connector)(move(client_end));
    return true;
}

}
