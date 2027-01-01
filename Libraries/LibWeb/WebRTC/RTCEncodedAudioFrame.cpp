/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebRTC/RTCEncodedAudioFrame.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_encoded_audio_frame.rs.
bool web_rust_rtc_encoded_audio_frame_enqueue(RTCRtpScriptTransformer*, ReadonlyBytes payload, RTCEncodedAudioFramePacket const*);
void web_rust_rtc_encoded_audio_frame_packet(RTCEncodedAudioFrame const*, RTCEncodedAudioFramePacket*, ReadonlyBytes* data);
}

RTCEncodedAudioFramePacket RTCEncodedAudioFramePacket::from(EncodedFrame const& frame)
{
    return {
        .ssrc = frame.ssrc,
        .payload_type = frame.payload_type,
        .rtp_timestamp = frame.rtp_timestamp,
        .sequence_number = frame.sequence_number,
    };
}

ErrorOr<EncodedFrame> RTCEncodedAudioFramePacket::to_encoded_frame(ReadonlyBytes data) const
{
    return EncodedFrame {
        .payload = TRY(ByteBuffer::copy(data)),
        .ssrc = ssrc,
        .payload_type = payload_type,
        .rtp_timestamp = rtp_timestamp,
        .sequence_number = sequence_number,
        .video = {},
    };
}

bool RTCEncodedAudioFrame::enqueue_encoded_frame(RTCRtpScriptTransformer& transformer, EncodedFrame const& encoded_frame)
{
    auto packet = RTCEncodedAudioFramePacket::from(encoded_frame);
    return web_rust_rtc_encoded_audio_frame_enqueue(&transformer, encoded_frame.payload.bytes(), &packet);
}

ErrorOr<EncodedFrame> RTCEncodedAudioFrame::to_encoded_frame() const
{
    RTCEncodedAudioFramePacket packet {};
    ReadonlyBytes data;
    web_rust_rtc_encoded_audio_frame_packet(this, &packet, &data);
    return packet.to_encoded_frame(data);
}

}
