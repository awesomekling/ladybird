/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebRTC/EncodedFrame.h>
#include <LibWebCommon/Bindings/RTCEncodedVideoFrame.h>

namespace Web::WebRTC {

// What a transform can't change about a frame, as Bindings/Rust/src/web_rtc/rtc_encoded_video_frame.rs has it.
struct RTCEncodedVideoFrameVideo {
    Media::CodecID codec { Media::CodecID::Unknown };
    bool is_key_frame { false };
    u64 frame_id { 0 };
    u64 sender_pipeline { 0 };
    u64 receiver_id { 0 };
};

// What a frame carries besides its data, as Bindings/Rust/src/web_rtc/rtc_encoded_video_frame.rs has it.
struct RTCEncodedVideoFramePacket {
    static RTCEncodedVideoFramePacket from(EncodedFrame const&);
    ErrorOr<EncodedFrame> to_encoded_frame(ReadonlyBytes data) const;

    u32 ssrc { 0 };
    u8 payload_type { 0 };
    u32 rtp_timestamp { 0 };
    RTCEncodedVideoFrameVideo video;
};

// https://w3c.github.io/webrtc-encoded-transform/#rtcencodedvideoframe
// RTCEncodedVideoFrame is implemented in Bindings/Rust/src/web_rtc/rtc_encoded_video_frame.rs.
class WEB_API RTCEncodedVideoFrame final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCEncodedVideoFrame, rtc_encoded_video_frame)

public:
    // Enqueues a new frame of the encoded frame into the readable of the transformer, as the frame enters a script
    // transform, returning whether that succeeded, and the encoded frame of a frame as it leaves one.
    static bool enqueue_encoded_frame(RTCRtpScriptTransformer&, EncodedFrame const&);
    ErrorOr<EncodedFrame> to_encoded_frame() const;
};

}
