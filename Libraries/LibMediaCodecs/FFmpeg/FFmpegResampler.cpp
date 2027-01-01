/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibMediaCodecs/FFmpeg/FFmpegChannelLayout.h>
#include <LibMediaCodecs/FFmpeg/FFmpegHelpers.h>
#include <LibMediaCodecs/FFmpeg/FFmpegResampler.h>

extern "C" {
#include <libswresample/swresample.h>
}

namespace Media::FFmpeg {

static constexpr LadybirdMediaError NO_ERROR { .code = 0, .string_literal = { nullptr, 0 } };

// libswresample's remix matrices are always this many channels square, whatever the layouts' channel counts.
static constexpr size_t libswresample_matrix_size = 64;

// libswresample refuses channels in no known position, and between different speakers, a layout with no front speaker or
// half of a speaker pair.
static ErrorOr<bool> libswresample_can_remix(AVChannelLayout const& input_layout, AVChannelLayout const& output_layout)
{
    if (static_cast<size_t>(input_layout.nb_channels) > libswresample_matrix_size || static_cast<size_t>(output_layout.nb_channels) > libswresample_matrix_size)
        return false;
    Vector<double> matrix;
    TRY(matrix.try_resize(libswresample_matrix_size * libswresample_matrix_size));
    auto result = FFmpegFunctions::bundled().swr_build_matrix2(&input_layout, &output_layout, AK::Sqrt1_2<double>, AK::Sqrt1_2<double>,
        0.0, 1.0, 1.0, matrix.data(), libswresample_matrix_size, AV_MATRIX_ENCODING_NONE, nullptr);
    return result >= 0;
}

// A layout libswresample can't remix is taken as the default for its channel count, if the count has one.
static ErrorOr<FFmpegChannelLayout> remixable_channel_layout(Audio::ChannelMap const& channel_map)
{
    auto const& functions = FFmpegFunctions::bundled();
    auto layout = TRY(FFmpegChannelLayout::from_channel_map(functions, channel_map));
    auto other_speakers = TRY(FFmpegChannelLayout::from_channel_map(functions,
        channel_map == Audio::ChannelMap::mono() ? Audio::ChannelMap::stereo() : Audio::ChannelMap::mono()));
    if (TRY(libswresample_can_remix(layout.layout(), other_speakers.layout())))
        return layout;
    auto default_channel_map = Audio::ChannelMap::default_for_channel_count(channel_map.channel_count());
    if (!default_channel_map.is_valid())
        return layout;
    return FFmpegChannelLayout::from_channel_map(functions, default_channel_map);
}

static ErrorOr<void> remix_by_channel_index(SwrContext* context, size_t input_channel_count, size_t output_channel_count)
{
    Vector<double> matrix;
    TRY(matrix.try_resize(input_channel_count * output_channel_count));
    for (size_t channel = 0; channel < min(input_channel_count, output_channel_count); channel++)
        matrix[(channel * input_channel_count) + channel] = 1.0;
    auto result = FFmpegFunctions::bundled().swr_set_matrix(context, matrix.data(), static_cast<int>(input_channel_count));
    if (result < 0)
        return Error::from_string_view(av_error_code_to_string(result));
    return {};
}

static ErrorOr<SwrContext*> create_resampler(Audio::SampleSpecification const& input, Audio::SampleSpecification const& output)
{
    auto const& functions = FFmpegFunctions::bundled();
    auto input_channel_layout = TRY(FFmpegChannelLayout::from_channel_map(functions, input.channel_map()));
    auto output_channel_layout = TRY(FFmpegChannelLayout::from_channel_map(functions, output.channel_map()));
    auto remix_by_index = false;
    if (!TRY(libswresample_can_remix(input_channel_layout.layout(), output_channel_layout.layout()))) {
        input_channel_layout = TRY(remixable_channel_layout(input.channel_map()));
        output_channel_layout = TRY(remixable_channel_layout(output.channel_map()));
        remix_by_index = !TRY(libswresample_can_remix(input_channel_layout.layout(), output_channel_layout.layout()));
    }

    SwrContext* context = nullptr;
    ArmedScopeGuard free_context = [&] { functions.swr_free(&context); };
    auto allocation_result = functions.swr_alloc_set_opts2(&context,
        &output_channel_layout.layout(), AVSampleFormat::AV_SAMPLE_FMT_FLTP, static_cast<int>(output.sample_rate()),
        &input_channel_layout.layout(), AVSampleFormat::AV_SAMPLE_FMT_FLTP, static_cast<int>(input.sample_rate()),
        0, nullptr);
    if (allocation_result < 0)
        return Error::from_string_view(av_error_code_to_string(allocation_result));

    if (remix_by_index)
        TRY(remix_by_channel_index(context, input.channel_count(), output.channel_count()));

    auto init_result = functions.swr_init(context);
    if (init_result < 0)
        return Error::from_string_view(av_error_code_to_string(init_result));

    free_context.disarm();
    return context;
}

}

using namespace Media::FFmpeg;

LadybirdMediaError ladybird_media_ffmpeg_resampler_create(Audio::SampleSpecification const* input, Audio::SampleSpecification const* output, SwrContext** resampler)
{
    auto resampler_or_error = create_resampler(*input, *output);
    if (resampler_or_error.is_error())
        return Media::to_ffi_error(resampler_or_error.error());
    *resampler = resampler_or_error.value();
    return NO_ERROR;
}

void ladybird_media_ffmpeg_resampler_destroy(SwrContext* resampler)
{
    FFmpegFunctions::bundled().swr_free(&resampler);
}

i64 ladybird_media_ffmpeg_resampler_delay(SwrContext* resampler, u32 sample_rate)
{
    return FFmpegFunctions::bundled().swr_get_delay(resampler, sample_rate);
}

i32 ladybird_media_ffmpeg_resampler_drain_capacity(SwrContext* resampler)
{
    return FFmpegFunctions::bundled().swr_get_out_samples(resampler, 0);
}

LadybirdMediaError ladybird_media_ffmpeg_resampler_convert(SwrContext* resampler, float* const* output, i32 output_capacity, float const* const* input, i32 input_frame_count, i32* output_frame_count)
{
    auto result = FFmpegFunctions::bundled().swr_convert(resampler, reinterpret_cast<u8* const*>(output), output_capacity, reinterpret_cast<u8 const* const*>(input), input_frame_count);
    if (result < 0)
        return Media::to_ffi_error(Error::from_string_view(av_error_code_to_string(result)));
    *output_frame_count = result;
    return NO_ERROR;
}

void ladybird_media_ffmpeg_resampler_reset(SwrContext* resampler)
{
    VERIFY(FFmpegFunctions::bundled().swr_init(resampler) >= 0);
}
