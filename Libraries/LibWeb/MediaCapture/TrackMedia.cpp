/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <LibAudio/RecordStream.h>
#include <LibAudio/SampleSpecification.h>
#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/MediaCapture/TrackMedia.h>
#include <LibWeb/MediaClient/RemoteLiveAudioSource.h>
#include <LibWeb/Page/Page.h>

namespace Web::MediaCapture {

GC_DEFINE_ALLOCATOR(TrackMedia);

extern "C" {
// Defined in Bindings/Rust/src/media_capture/media_devices.rs.
void web_rust_media_devices_restart_audio_capture(GC::Cell* track);
void web_rust_media_devices_track_source_ended(GC::Cell* track);
}

// A single make-up gain point for audio delivered by this track's source.
// FIXME: This is where the autoGainControl constraint belongs once constraint processing can
//        negotiate it; until then the track source applies unity gain.
static constexpr float TRACK_SOURCE_GAIN = 1.0f;

void AudioFrameFanout::add_sink(NonnullRefPtr<AudioFrameSink> sink)
{
    MutexLocker locker(m_mutex);
    m_sinks.append(move(sink));
}

void AudioFrameFanout::remove_sink(AudioFrameSink const& sink)
{
    sink.deactivate();
    MutexLocker locker(m_mutex);
    m_sinks.remove_first_matching([&](auto const& existing) { return existing.ptr() == &sink; });
}

void AudioFrameFanout::deliver(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at)
{
    if (frame_count == 0 || channel_count == 0)
        return;

    // Snapshot the sinks so a slow consumer never holds up add/remove on other threads.
    Vector<NonnullRefPtr<AudioFrameSink>> sinks;
    {
        MutexLocker locker(m_mutex);
        sinks = m_sinks;
    }
    if (sinks.is_empty())
        return;

    auto sample_count = frame_count * channel_count;
    if (is_silenced()) {
        // A muted or disabled track delivers silence in the same shape as the live signal,
        // so consumers keep observing the track's timing and format.
        // https://w3c.github.io/mediacapture-main/#dfn-enabled
        m_scratch.resize(sample_count);
        m_scratch.span().fill(0.f);
        samples = m_scratch.data();
    } else if constexpr (TRACK_SOURCE_GAIN != 1.0f) {
        m_scratch.resize(sample_count);
        for (size_t sample_index = 0; sample_index < sample_count; ++sample_index)
            m_scratch[sample_index] = samples[sample_index] * TRACK_SOURCE_GAIN;
        samples = m_scratch.data();
    }

    // AudioBlock consumers accept at most 1024 frames per delivery.
    for (size_t offset = 0; offset < frame_count; offset += 1024) {
        auto frames = min(static_cast<size_t>(1024), frame_count - offset);
        auto chunk_captured_at = captured_at + AK::Duration::from_time_units(static_cast<i64>(offset), 1, sample_rate);
        for (auto const& sink : sinks)
            sink->deliver(samples + offset * channel_count, frames, channel_count, sample_rate, chunk_captured_at);
    }
}

GC::Ref<TrackMedia> TrackMedia::create()
{
    return GC::Heap::the().allocate<TrackMedia>();
}

TrackMedia::TrackMedia()
    : m_audio_fanout(adopt_ref(*new AudioFrameFanout))
{
}

TrackMedia::~TrackMedia() = default;

void TrackMedia::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_track);
}

NonnullRefPtr<AudioTrackSource> TrackMedia::audio_source()
{
    if (auto source = m_audio_source.strong_ref())
        return source.release_nonnull();
    auto source = adopt_ref(*new AudioTrackSource(m_audio_fanout));
    m_audio_source = source->make_weak_ptr();
    return source;
}

void TrackMedia::add_audio_sink(NonnullRefPtr<AudioFrameSink> sink)
{
    m_audio_fanout->add_sink(move(sink));
}

void TrackMedia::remove_audio_sink(AudioFrameSink const& sink)
{
    m_audio_fanout->remove_sink(sink);
}

void TrackMedia::deliver_audio_frames(float const* samples, size_t frame_count, u8 channel_count, u32 sample_rate, MonotonicTime captured_at)
{
    m_audio_fanout->deliver(samples, frame_count, channel_count, sample_rate, captured_at);
}

void TrackMedia::start_audio_capture(Page& page, ByteString const& device_id, GC::Ptr<GC::Function<void(ErrorOr<void>)>> on_started)
{
    auto capture_request_id = ++m_audio_capture_request_id;

    auto stream_promise = page.client().create_audio_record_stream(device_id,
        [fanout = m_audio_fanout](ReadonlyBytes data, Audio::SampleSpecification const& stream_specification, MonotonicTime captured_at) {
            // Runs on the audio backend's capture thread. Only the ref-counted fan-out is
            // captured here: the GC may reap this object while a callback is in flight, so the
            // callback must never reference it.
            auto channel_count = stream_specification.channel_count();
            if (channel_count == 0)
                return;
            // RecordStream fragments contain complete interleaved stream frames.
            auto bytes_per_frame = sizeof(float) * channel_count;
            if (data.size() % bytes_per_frame != 0) {
                dbgln("TrackMedia: Dropping unaligned audio capture fragment ({} bytes for {} channels)", data.size(), channel_count);
                return;
            }
            auto frame_count = data.size() / bytes_per_frame;
            if (frame_count == 0)
                return;
            fanout->deliver(reinterpret_cast<float const*>(data.data()), frame_count, channel_count, stream_specification.sample_rate(), captured_at);
        });
    // The promise's callbacks don't keep the track alive, so a track nothing else holds can be collected while its
    // capture start is pending, and then there's nothing left to start.
    stream_promise->when_resolved([weak_self = GC::Weak { *this }, capture_request_id, on_started = GC::Root(on_started)](NonnullRefPtr<Audio::RecordStream>& stream) {
        auto self = weak_self.ptr();
        if (!self || self->m_audio_capture_request_id != capture_request_id)
            return;
        self->m_audio_capture_stream = stream;
        // The backend behind the stream is gone for good; a fresh stream picks the capture up again.
        stream->on_capture_lost = [weak_self = GC::Weak { *self }, capture_request_id] {
            auto self = weak_self.ptr();
            if (!self || self->m_audio_capture_request_id != capture_request_id)
                return;
            self->m_audio_capture_stream = nullptr;
            web_rust_media_devices_restart_audio_capture(self->m_track.ptr());
        };
        stream->on_capture_revoked = [weak_self = GC::Weak { *self }, capture_request_id] {
            auto self = weak_self.ptr();
            if (!self || self->m_audio_capture_request_id != capture_request_id)
                return;
            web_rust_media_devices_track_source_ended(self->m_track.ptr());
        };
        if (on_started)
            on_started->function()({});
    });
    stream_promise->when_rejected([weak_self = GC::Weak { *this }, capture_request_id, on_started = GC::Root(on_started)](Error& error) {
        auto self = weak_self.ptr();
        if (!self || self->m_audio_capture_request_id != capture_request_id)
            return;
        if (on_started) {
            on_started->function()(Error::copy(error));
            return;
        }
        // A device the track can't capture from again has permanently ended production of live samples.
        web_rust_media_devices_track_source_ended(self->m_track.ptr());
    });
}

void TrackMedia::stop_audio_capture()
{
    ++m_audio_capture_request_id;
    m_audio_capture_stream = nullptr;
}

void TrackMedia::finalize()
{
    Base::finalize();

    // Tearing the capture stream down here cannot race a capture callback into freed memory:
    // the callback only references the atomically ref-counted fan-out, never this GC-managed
    // object.
    stop_audio_capture();
}

extern "C" {

// Called by Bindings/Rust/src/media_capture/media_stream_track.rs.
TrackMedia* web_track_media_create();
void web_track_media_set_track(TrackMedia*, GC::Cell* track);
void web_track_media_set_silenced(TrackMedia*, bool silenced);
void web_track_media_stop_audio_capture(TrackMedia*);

TrackMedia* web_track_media_create()
{
    return TrackMedia::create().ptr();
}

void web_track_media_set_track(TrackMedia* media, GC::Cell* track)
{
    media->set_track(*track);
}

void web_track_media_set_silenced(TrackMedia* media, bool silenced)
{
    media->set_silenced(silenced);
}

void web_track_media_stop_audio_capture(TrackMedia* media)
{
    media->stop_audio_capture();
}
}

// The context of callbacks into Rust, destroyed with the last of them.
struct RustCallbackContext : public RefCounted<RustCallbackContext> {
    RustCallbackContext(void* context, void (*destroy)(void*))
        : context(context)
        , destroy(destroy)
    {
    }
    ~RustCallbackContext() { destroy(context); }

    void* context;
    void (*destroy)(void*);
};

extern "C" {

// Called by Bindings/Rust/src/media_capture/track_audio.rs.
AudioTrackSource::Subscription* web_track_media_subscribe_to_audio_source(TrackMedia*, void* context, void (*on_subscribe)(void*, MediaClient::RustFFI::RemoteLiveAudioSource const*), void (*destroy)(void*));
void web_audio_track_source_unsubscribe(AudioTrackSource::Subscription*);

AudioTrackSource::Subscription* web_track_media_subscribe_to_audio_source(TrackMedia* media, void* context, void (*on_subscribe)(void*, MediaClient::RustFFI::RemoteLiveAudioSource const*), void (*destroy)(void*))
{
    return new AudioTrackSource::Subscription(*media->audio_source(), [context = adopt_ref(*new RustCallbackContext(context, destroy)), on_subscribe](MediaClient::RemoteLiveAudioSource const& source) {
        on_subscribe(context->context, &source.rust_source());
    });
}

void web_audio_track_source_unsubscribe(AudioTrackSource::Subscription* subscription)
{
    delete subscription;
}
}

}

// Declared in Bindings/Rust/src/web_audio/media_stream_audio_destination_node.rs.
extern "C" void web_media_capture_deliver_audio_frames(Web::MediaCapture::TrackMedia& media, ReadonlySpan<float> interleaved_samples, u8 channel_count, u32 sample_rate, i64 captured_at_ns);
void web_media_capture_deliver_audio_frames(Web::MediaCapture::TrackMedia& media, ReadonlySpan<float> interleaved_samples, u8 channel_count, u32 sample_rate, i64 captured_at_ns)
{
    media.deliver_audio_frames(interleaved_samples.data(), interleaved_samples.size() / channel_count, channel_count, sample_rate, MonotonicTime {} + AK::Duration::from_nanoseconds(captured_at_ns));
}
