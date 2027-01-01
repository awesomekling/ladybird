/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebRTC/RTCEncodedVideoFrame.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransformer.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_encoded_video_frame.rs.
bool web_rust_rtc_encoded_video_frame_enqueue(RTCRtpScriptTransformer*, ReadonlyBytes payload, RTCEncodedVideoFramePacket const*, size_t mime_type);
void web_rust_rtc_encoded_video_frame_packet(RTCEncodedVideoFrame const*, RTCEncodedVideoFramePacket*, ReadonlyBytes* data);
}

static Utf16String mime_type_of(Media::CodecID codec)
{
    switch (codec) {
    case Media::CodecID::VP8:
        return "video/VP8"_utf16;
    case Media::CodecID::VP9:
        return "video/VP9"_utf16;
    case Media::CodecID::H264:
        return "video/H264"_utf16;
    default:
        VERIFY_NOT_REACHED();
    }
}

RTCEncodedVideoFramePacket RTCEncodedVideoFramePacket::from(EncodedFrame const& frame)
{
    auto const& video = frame.video.value();
    return {
        .ssrc = frame.ssrc,
        .payload_type = frame.payload_type,
        .rtp_timestamp = frame.rtp_timestamp,
        .video = {
            .codec = video.codec,
            .is_key_frame = video.is_key_frame,
            .frame_id = video.frame_id,
            .sender_pipeline = video.sender_pipeline,
            .receiver_id = video.receiver_id,
        },
    };
}

ErrorOr<EncodedFrame> RTCEncodedVideoFramePacket::to_encoded_frame(ReadonlyBytes data) const
{
    return EncodedFrame {
        .payload = TRY(ByteBuffer::copy(data)),
        .ssrc = ssrc,
        .payload_type = payload_type,
        .rtp_timestamp = rtp_timestamp,
        .sequence_number = 0,
        .video = EncodedFrame::Video {
            .codec = video.codec,
            .is_key_frame = video.is_key_frame,
            .frame_id = video.frame_id,
            .sender_pipeline = video.sender_pipeline,
            .receiver_id = video.receiver_id,
        },
    };
}

bool RTCEncodedVideoFrame::enqueue_encoded_frame(RTCRtpScriptTransformer& transformer, EncodedFrame const& encoded_frame)
{
    auto packet = RTCEncodedVideoFramePacket::from(encoded_frame);
    auto mime_type = mime_type_of(packet.video.codec);
    return web_rust_rtc_encoded_video_frame_enqueue(&transformer, encoded_frame.payload.bytes(), &packet, mime_type.raw_identity());
}

ErrorOr<EncodedFrame> RTCEncodedVideoFrame::to_encoded_frame() const
{
    RTCEncodedVideoFramePacket packet {};
    ReadonlyBytes data;
    web_rust_rtc_encoded_video_frame_packet(this, &packet, &data);
    return packet.to_encoded_frame(data);
}

}
