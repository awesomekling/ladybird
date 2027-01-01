/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibGC/Weak.h>
#include <LibWeb/Forward.h>
#include <LibWeb/MediaCapture/AudioTrackSource.h>

namespace Audio {

class RecordStream;

}

namespace Web::MediaCapture {

// Receives interleaved float32 PCM on the producing thread, with the time its first frame was captured at.
// Implementations must hand it off without blocking or touching GC-managed objects.
struct AudioFrameSink final : public AtomicRefCounted<AudioFrameSink> {
    void deliver(float const* samples, size_t frames, u8 channels, u32 rate, MonotonicTime captured_at)
    {
        MutexLocker locker(m_mutex);
        if (on_frames)
            on_frames(samples, frames, channels, rate, captured_at);
    }
    void deactivate() const
    {
        MutexLocker locker(m_mutex);
        on_frames = nullptr;
    }
    mutable Mutex m_mutex;
    mutable Function<void(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at)> on_frames;
};

// Atomically ref-counted because backend callbacks may outlive the GC-managed track.
class AudioFrameFanout final : public AtomicRefCounted<AudioFrameFanout> {
public:
    void add_sink(NonnullRefPtr<AudioFrameSink>);
    void remove_sink(AudioFrameSink const&);

    // While a track is muted or disabled it must render silence rather than nothing, so
    // consumers keep observing the track's timing and format.
    // https://w3c.github.io/mediacapture-main/#dfn-enabled
    void set_silenced(bool silenced) { m_silenced.store(silenced, AK::MemoryOrder::memory_order_relaxed); }
    bool is_silenced() const { return m_silenced.load(AK::MemoryOrder::memory_order_relaxed); }

    void deliver(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at);

private:
    Mutex m_mutex;
    Vector<NonnullRefPtr<AudioFrameSink>> m_sinks;
    Atomic<bool> m_silenced { false };

    Vector<float> m_scratch;
};

// Carries the audio of a track from its source to its sinks. The track owns it.
class TrackMedia final : public GC::Cell {
    GC_CELL(TrackMedia, GC::Cell);
    GC_DECLARE_ALLOCATOR(TrackMedia);

public:
    static GC::Ref<TrackMedia> create();

    // Out-of-line: destroying RefPtr<Audio::RecordStream> requires the complete type.
    virtual ~TrackMedia() override;

    void set_track(GC::Cell& track) { m_track = track; }

    // Without on_started, a device that won't open ends the track.
    void start_audio_capture(Page&, ByteString const& device_id, GC::Ptr<GC::Function<void(ErrorOr<void>)>> on_started);

    void set_silenced(bool silenced) { m_audio_fanout->set_silenced(silenced); }
    NonnullRefPtr<AudioFrameFanout> audio_fanout() const { return m_audio_fanout; }
    NonnullRefPtr<AudioTrackSource> audio_source();
    void add_audio_sink(NonnullRefPtr<AudioFrameSink>);
    void remove_audio_sink(AudioFrameSink const&);

    void deliver_audio_frames(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at);

    // NB: Every track of a device holds a stream of it, and the process keeps the device's capture open while any does.
    void stop_audio_capture();

private:
    TrackMedia();

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void finalize() override;

    GC::Ptr<GC::Cell> m_track;

    NonnullRefPtr<AudioFrameFanout> m_audio_fanout;
    WeakPtr<AudioTrackSource> m_audio_source;
    RefPtr<Audio::RecordStream> m_audio_capture_stream;
    u64 m_audio_capture_request_id { 0 };
};

}
