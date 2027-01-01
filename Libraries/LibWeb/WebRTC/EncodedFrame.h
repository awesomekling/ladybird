/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Optional.h>
#include <AK/Types.h>
#include <LibMediaCodecs/CodecID.h>

namespace Web::WebRTC {

// An encoded frame on its way through a script transform: to the worker that transforms it, and back again.
struct EncodedFrame {
    ByteBuffer payload;
    u32 ssrc { 0 };
    u8 payload_type { 0 };
    u32 rtp_timestamp { 0 };
    // An audio frame is the payload of one RTP packet.
    u16 sequence_number { 0 };

    struct Video {
        Media::CodecID codec { Media::CodecID::Unknown };
        bool is_key_frame { false };
        // What these tell apart is described in Bindings/Rust/src/web_rtc/rtc_encoded_video_frame.rs.
        u64 frame_id { 0 };
        u64 sender_pipeline { 0 };
        u64 receiver_id { 0 };
    };
    Optional<Video> video;
};

}
