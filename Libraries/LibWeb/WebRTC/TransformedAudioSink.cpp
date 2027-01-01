/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/DedicatedWorkerThreadLink.h>
#include <LibWeb/WebRTC/RTCEncodedAudioFrame.h>
#include <LibWeb/WebRTC/TransformedAudioSink.h>

namespace Web::WebRTC {

extern "C" {
// Defined in Bindings/Rust/src/web_rtc/transformed_audio.rs.
void web_rust_rtc_transformed_audio_sink_take(RustTransformedAudioSink const*, u64 transform_id, RTCEncodedAudioFramePacket const*, ReadonlyBytes payload);
void web_rust_rtc_transformed_audio_sink_release(RustTransformedAudioSink*);

// Called by Bindings/Rust/src/web_rtc/transformed_audio.rs.
void web_dedicated_worker_thread_link_release(HTML::DedicatedWorkerThreadLink*);
void web_dedicated_worker_thread_link_transform_audio_frame(HTML::DedicatedWorkerThreadLink*, u64 transform_id, RTCEncodedAudioFramePacket const*, ReadonlyBytes payload);
void web_dedicated_worker_thread_link_give_audio_to(HTML::DedicatedWorkerThreadLink*, u64 transform_id, RustTransformedAudioSink*);
}

TransformedAudioSink::~TransformedAudioSink()
{
    web_rust_rtc_transformed_audio_sink_release(m_sink);
}

void TransformedAudioSink::take_transformed_frame(u64 transform_id, EncodedFrame const& frame)
{
    auto packet = RTCEncodedAudioFramePacket::from(frame);
    web_rust_rtc_transformed_audio_sink_take(m_sink, transform_id, &packet, frame.payload.bytes());
}

void web_dedicated_worker_thread_link_release(HTML::DedicatedWorkerThreadLink* link)
{
    link->unref();
}

void web_dedicated_worker_thread_link_transform_audio_frame(HTML::DedicatedWorkerThreadLink* link, u64 transform_id, RTCEncodedAudioFramePacket const* packet, ReadonlyBytes payload)
{
    link->rtc_transform_encoded_frame(transform_id, MUST(packet->to_encoded_frame(payload)));
}

void web_dedicated_worker_thread_link_give_audio_to(HTML::DedicatedWorkerThreadLink* link, u64 transform_id, RustTransformedAudioSink* sink)
{
    link->rtc_transform_give_audio_to(transform_id, adopt_ref(*new TransformedAudioSink(sink)));
}

}
