/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <AK/Noncopyable.h>
#include <AK/OwnPtr.h>
#include <LibAudio/AudioDevices.h>
#include <LibAudio/RecordStream.h>
#include <LibAudio/SampleSpecification.h>
#include <LibCamera/CaptureStream.h>
#include <LibCamera/Devices.h>
#include <LibCamera/StreamRequest.h>
#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibGC/Weak.h>
#include <LibIPC/TransportHandleFFI.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaCapture/MediaDevices.h>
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

struct AudioFrameFanout;
struct MicrophoneCaptureStart;

using OnDevice = void (*)(void* devices, DeviceABI);
using OnMicrophoneOpened = void (*)(MicrophoneCaptureStart*, DeviceAccess, Audio::RecordStream*);
using OnCameraOpened = void (*)(GC::Cell* opening, DeviceAccess, Camera::CaptureStream*, Camera::StreamRequest settings);

extern "C" {
// Defined in Bindings/Rust/src/media_capture/media_devices.rs.
void web_rust_media_devices_audio_device_list_changed(MediaDevices*);
void web_rust_media_devices_camera_list_changed(MediaDevices*);
void web_rust_media_devices_end_tracks_without_permission(MediaDevices*);
void web_rust_media_devices_system_focus_changed(MediaDevices*);

// Defined in Bindings/Rust/src/media_capture/track_audio.rs.
void web_rust_audio_frame_fanout_deliver(AudioFrameFanout const*, ReadonlySpan<float> interleaved_samples, u8 channel_count, u32 sample_rate, i64 captured_at_ns);
void web_rust_audio_frame_fanout_release(AudioFrameFanout const*);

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
void web_media_devices_open_microphone(HTML::Window*, FlatPtr platform_device_id, AudioFrameFanout const*, MicrophoneCaptureStart*, OnMicrophoneOpened);
void web_media_devices_open_camera(HTML::Window*, FlatPtr platform_device_id, Camera::StreamRequest const*, GC::Cell* opening, OnCameraOpened);

// Called by Bindings/Rust/src/media_capture/track_audio.rs.
void web_microphone_stream_set_on_gone(Audio::RecordStream*, void const* track, void (*on_lost)(void const* track), void (*on_revoked)(void const* track));
void web_microphone_stream_release(Audio::RecordStream*);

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

static DeviceAccess device_access(Error const& error)
{
    if (error.is_errno() && error.code() == EPERM)
        return DeviceAccess::NotPermitted;
    if (error.is_errno() && error.code() == EIO)
        return DeviceAccess::NotReadable;
    return DeviceAccess::Failed;
}

struct AudioFrameFanoutReference {
    AK_MAKE_NONCOPYABLE(AudioFrameFanoutReference);
    AK_MAKE_NONMOVABLE(AudioFrameFanoutReference);
    AK_ALLOC_WITH_KMALLOC;

public:
    explicit AudioFrameFanoutReference(AudioFrameFanout const* fanout)
        : fanout(fanout)
    {
    }
    ~AudioFrameFanoutReference() { web_rust_audio_frame_fanout_release(fanout); }

    AudioFrameFanout const* const fanout;
};

void web_media_devices_open_microphone(HTML::Window* window, FlatPtr platform_device_id, AudioFrameFanout const* fanout, MicrophoneCaptureStart* start, OnMicrophoneOpened on_opened)
{
    auto promise = window->page().client().create_audio_record_stream(Utf16String::from_raw(platform_device_id).to_byte_string(),
        [reference = make<AudioFrameFanoutReference>(fanout)](ReadonlyBytes data, Audio::SampleSpecification const& specification, MonotonicTime captured_at) {
            // Runs on the audio backend's capture thread. Only the ref-counted fan-out is captured here: the GC may reap
            // the track while a callback is in flight, so the callback must never reference it.
            ReadonlySpan<float> samples { reinterpret_cast<float const*>(data.data()), data.size() / sizeof(float) };
            web_rust_audio_frame_fanout_deliver(reference->fanout, samples, specification.channel_count(), specification.sample_rate(), (captured_at - MonotonicTime {}).to_nanoseconds());
        });
    promise->when_resolved([start, on_opened](NonnullRefPtr<Audio::RecordStream>& stream) {
        on_opened(start, DeviceAccess::Granted, &NonnullRefPtr { stream }.leak_ref());
    });
    promise->when_rejected([start, on_opened](Error& error) {
        on_opened(start, device_access(error), nullptr);
    });
}

void web_microphone_stream_set_on_gone(Audio::RecordStream* stream, void const* track, void (*on_lost)(void const* track), void (*on_revoked)(void const* track))
{
    stream->on_capture_lost = [track, on_lost] { on_lost(track); };
    stream->on_capture_revoked = [track, on_revoked] { on_revoked(track); };
}

void web_microphone_stream_release(Audio::RecordStream* stream)
{
    stream->on_capture_lost = nullptr;
    stream->on_capture_revoked = nullptr;
    stream->unref();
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
        on_opened(opening.ptr(), device_access(error), nullptr, {});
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
