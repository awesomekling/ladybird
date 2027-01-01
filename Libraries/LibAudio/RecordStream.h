/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Time.h>
#include <LibAudio/Export.h>
#include <LibAudio/SampleSpecification.h>
#include <LibCore/Promise.h>

namespace Audio {

// A cross-platform interface for capturing audio from an input device. Implementations
// deliver interleaved float32 samples matching the sample specification passed alongside
// them. The callback is invoked on a thread owned by the audio backend; it must hand the
// data off to whichever thread wants to consume it without blocking.
class AUDIO_API RecordStream : public AtomicRefCounted<RecordStream> {
public:
    using CreatePromise = Core::Promise<NonnullRefPtr<RecordStream>>;
    // The time is when the first of the frames was captured.
    using RecordCallback = Function<void(ReadonlyBytes, SampleSpecification const&, MonotonicTime captured_at)>;

    virtual ~RecordStream() = default;

    virtual SampleSpecification const& sample_specification() const = 0;
};

}
