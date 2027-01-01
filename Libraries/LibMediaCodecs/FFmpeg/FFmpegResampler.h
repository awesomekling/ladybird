/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibAudio/SampleSpecification.h>
#include <LibMediaCodecs/DecoderFFI.h>
#include <LibMediaCodecs/Export.h>
#include <LibMediaCodecs/FFmpeg/FFmpegForward.h>

// Converting planes of float samples through the bundled libswresample, which must have been loaded.
// Libraries/LibMediaCodecs/Rust/src/ffmpeg/ffmpeg_audio_converter.rs declares the same functions.

extern "C" {

MEDIACODECS_API LadybirdMediaError ladybird_media_ffmpeg_resampler_create(Audio::SampleSpecification const* input, Audio::SampleSpecification const* output, SwrContext** resampler);
MEDIACODECS_API void ladybird_media_ffmpeg_resampler_destroy(SwrContext*);
// The frames that the resampler still holds, counted at the given sample rate.
MEDIACODECS_API i64 ladybird_media_ffmpeg_resampler_delay(SwrContext*, u32 sample_rate);
// An upper bound on the frames that come out of a conversion without input.
MEDIACODECS_API i32 ladybird_media_ffmpeg_resampler_drain_capacity(SwrContext*);
// Null input drains the resampler.
MEDIACODECS_API LadybirdMediaError ladybird_media_ffmpeg_resampler_convert(SwrContext*, float* const* output, i32 output_capacity, float const* const* input, i32 input_frame_count, i32* output_frame_count);
// Drops the frames that the resampler still holds.
MEDIACODECS_API void ladybird_media_ffmpeg_resampler_reset(SwrContext*);
}
