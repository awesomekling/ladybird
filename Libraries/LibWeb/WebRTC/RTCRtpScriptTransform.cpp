/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/WorkerAgentParent.h>
#include <LibWeb/WebRTC/RTCEncodedVideoFrame.h>
#include <LibWeb/WebRTC/RTCRtpScriptTransform.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/rtc_rtp_script_transform.rs.
u64 web_rust_rtc_rtp_script_transform_id(RTCRtpScriptTransform const*);
HTML::WorkerAgentParent* web_rust_rtc_rtp_script_transform_agent(RTCRtpScriptTransform const*);
void web_rust_rtc_rtp_script_transform_frame_written(RTCRtpScriptTransform const*, RTCEncodedVideoFramePacket const*, ReadonlyBytes payload);

// Called by Bindings/Rust/src/web_rtc/rtc_rtp_script_transform.rs.
void web_rtc_rtp_script_transform_init(HTML::WorkerAgentParent*, u64 transform_id, HTML::SerializedTransferRecord* serialized_options);
void web_rtc_rtp_script_transform_teardown(HTML::WorkerAgentParent*, u64 transform_id);
void web_rtc_rtp_script_transform_take_written_frames(HTML::WorkerAgentParent*, u64 transform_id, RTCRtpScriptTransform*);
void web_rtc_rtp_script_transform_enqueue_video_frame(HTML::WorkerAgentParent*, u64 transform_id, RTCEncodedVideoFramePacket const*, ReadonlyBytes payload);
}

u64 RTCRtpScriptTransform::transform_id() const
{
    return web_rust_rtc_rtp_script_transform_id(this);
}

RefPtr<HTML::DedicatedWorkerThreadLink> RTCRtpScriptTransform::worker_thread_link() const
{
    if (GC::Ptr agent = web_rust_rtc_rtp_script_transform_agent(this))
        return agent->dedicated_worker_thread_link();
    return {};
}

void web_rtc_rtp_script_transform_init(HTML::WorkerAgentParent* agent, u64 transform_id, HTML::SerializedTransferRecord* serialized_options)
{
    agent->rtc_transform_init(transform_id, move(*adopt_own(*serialized_options)));
}

void web_rtc_rtp_script_transform_teardown(HTML::WorkerAgentParent* agent, u64 transform_id)
{
    agent->rtc_transform_teardown(transform_id);
}

void web_rtc_rtp_script_transform_take_written_frames(HTML::WorkerAgentParent* agent, u64 transform_id, RTCRtpScriptTransform* transform)
{
    agent->register_transform_frame_callback(transform_id, [weak_transform = GC::Weak { *transform }](EncodedFrame frame) {
        auto transform = weak_transform.ptr();
        if (!transform || !frame.video.has_value())
            return;
        auto packet = RTCEncodedVideoFramePacket::from(frame);
        web_rust_rtc_rtp_script_transform_frame_written(transform.ptr(), &packet, frame.payload.bytes());
    });
}

void web_rtc_rtp_script_transform_enqueue_video_frame(HTML::WorkerAgentParent* agent, u64 transform_id, RTCEncodedVideoFramePacket const* packet, ReadonlyBytes payload)
{
    agent->rtc_transform_encoded_frame(transform_id, MUST(packet->to_encoded_frame(payload)));
}

}
