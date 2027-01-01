/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Types.h>
#include <LibWeb/Export.h>
#include <LibWeb/WebRTC/EncodedFrame.h>

namespace Web::WebRTC {

struct RustTransformedAudioSink;

// Where the audio frames that a script transform writes go, which Bindings/Rust/src/web_rtc/transformed_audio.rs
// implements.
class TransformedAudioSink final : public AtomicRefCounted<TransformedAudioSink> {
public:
    explicit TransformedAudioSink(RustTransformedAudioSink* sink)
        : m_sink(sink)
    {
    }
    WEB_API ~TransformedAudioSink();

    // Called on the thread of the worker whose transform wrote the frame.
    WEB_API void take_transformed_frame(u64 transform_id, EncodedFrame const&);

private:
    RustTransformedAudioSink* const m_sink;
};

}
