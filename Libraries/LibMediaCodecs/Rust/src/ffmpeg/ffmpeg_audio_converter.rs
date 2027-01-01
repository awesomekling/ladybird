/*
 * Copyright (c) 2026-present, the Ladybird developers.
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::ffi::{FfiError, result_from_ffi};
use ak::error::{Error, ErrorOr};
use ak::math::clamp_to;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::limits::audio_sample_rate_is_outside_limits;
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use std::ptr::NonNull;

pub trait AudioConverter: Send {
    fn set_output_sample_specification(&mut self, sample_specification: SampleSpecification) -> ErrorOr<()>;

    fn push_block(&mut self, block: &AudioBlock) -> ErrorOr<()>;
    fn retrieve_block(&mut self, into: &mut AudioBlock) -> DecoderErrorOr<()>;
    fn signal_end_of_stream(&mut self);
    fn flush(&mut self);
}

// The functions of LibMediaCodecs/FFmpeg/FFmpegResampler.h.

#[repr(C)]
struct SwrContext {
    opaque: [u8; 0],
}

unsafe extern "C" {
    fn ladybird_media_ffmpeg_resampler_create(
        input: *const SampleSpecification,
        output: *const SampleSpecification,
        resampler: *mut *mut SwrContext,
    ) -> FfiError;
    fn ladybird_media_ffmpeg_resampler_destroy(resampler: *mut SwrContext);
    fn ladybird_media_ffmpeg_resampler_delay(resampler: *mut SwrContext, sample_rate: u32) -> i64;
    fn ladybird_media_ffmpeg_resampler_drain_capacity(resampler: *mut SwrContext) -> i32;
    fn ladybird_media_ffmpeg_resampler_convert(
        resampler: *mut SwrContext,
        output: *const *mut f32,
        output_capacity: i32,
        input: *const *const f32,
        input_frame_count: i32,
        output_frame_count: *mut i32,
    ) -> FfiError;
    fn ladybird_media_ffmpeg_resampler_reset(resampler: *mut SwrContext);
}

struct Resampler {
    context: NonNull<SwrContext>,
    input_specification: SampleSpecification,
    output_specification: SampleSpecification,
}

// SAFETY: A resampler is not bound to the thread that created it, and it is only called through its one owner.
unsafe impl Send for Resampler {}

impl Resampler {
    fn new(input_specification: SampleSpecification, output_specification: SampleSpecification) -> ErrorOr<Resampler> {
        let mut context = std::ptr::null_mut();
        // SAFETY: The specifications have the C++ SampleSpecification's layout, and the context is set on success.
        result_from_ffi(&unsafe {
            ladybird_media_ffmpeg_resampler_create(
                &raw const input_specification,
                &raw const output_specification,
                &raw mut context,
            )
        })?;
        Ok(Resampler {
            context: NonNull::new(context).unwrap(),
            input_specification,
            output_specification,
        })
    }

    // The frames that the resampler still holds, counted at the given sample rate.
    fn delay(&self, sample_rate: u32) -> u64 {
        // SAFETY: `self` owns the context, which only Drop destroys.
        let delay = unsafe { ladybird_media_ffmpeg_resampler_delay(self.context.as_ptr(), sample_rate) };
        u64::try_from(delay).unwrap()
    }

    fn maximum_output_frames(&self, input_frame_count: usize) -> usize {
        let input_rate = u64::from(self.input_specification.sample_rate());
        let output_rate = u64::from(self.output_specification.sample_rate());
        let frames = (input_frame_count as u64).saturating_add(self.delay(self.input_specification.sample_rate()));
        clamp_to::<usize, _>(frames.saturating_mul(output_rate).div_ceil(input_rate))
    }

    // An upper bound on the frames that come out of a conversion without input. FFmpeg itself asserts that it is one, so
    // a single conversion with this capacity fully drains the resampler.
    fn drain_capacity(&self) -> usize {
        // SAFETY: `self` owns the context, which only Drop destroys.
        let capacity = unsafe { ladybird_media_ffmpeg_resampler_drain_capacity(self.context.as_ptr()) };
        clamp_to::<usize, _>(capacity)
    }

    // Converts the block, or what the resampler still holds if there is none, to planes of the given capacity, and
    // returns the count of frames written to each.
    fn convert(&mut self, input: Option<&AudioBlock>, output: &mut [f32], frame_capacity: usize) -> ErrorOr<usize> {
        let output_capacity =
            i32::try_from(frame_capacity).map_err(|_| Error::from_string_literal("Input is too large"))?;
        let mut output_planes = [std::ptr::null_mut(); ChannelMap::capacity()];
        let output_channel_count = usize::from(self.output_specification.channel_count());
        assert!(output.len() >= frame_capacity.checked_mul(output_channel_count).unwrap());
        for (pointer, plane) in output_planes
            .iter_mut()
            .zip(output.chunks_exact_mut(frame_capacity).take(output_channel_count))
        {
            *pointer = plane.as_mut_ptr();
        }

        let mut input_planes = [std::ptr::null(); ChannelMap::capacity()];
        if let Some(input) = input {
            assert_eq!(*input.sample_specification(), self.input_specification);
            for (channel, plane) in input_planes[..usize::from(input.channel_count())]
                .iter_mut()
                .enumerate()
            {
                *plane = input.channel_data(channel).as_ptr();
            }
        }

        let mut output_frame_count = 0;
        // SAFETY: `self` owns the context, which takes a plane of each channel of the input specification, each with the
        //         block's count of frames, and writes at most the capacity to a plane of each channel of the output.
        result_from_ffi(&unsafe {
            ladybird_media_ffmpeg_resampler_convert(
                self.context.as_ptr(),
                output_planes.as_ptr(),
                output_capacity,
                input.map_or(std::ptr::null(), |_| input_planes.as_ptr()),
                input.map_or(0, |input| clamp_to::<i32, _>(input.frame_count())),
                &raw mut output_frame_count,
            )
        })?;
        let output_frame_count = usize::try_from(output_frame_count).unwrap();
        assert!(output_frame_count <= frame_capacity);
        Ok(output_frame_count)
    }

    fn reset(&mut self) {
        // SAFETY: `self` owns the context, which only Drop destroys.
        unsafe { ladybird_media_ffmpeg_resampler_reset(self.context.as_ptr()) };
    }
}

impl Drop for Resampler {
    fn drop(&mut self) {
        // SAFETY: This owns the context.
        unsafe { ladybird_media_ffmpeg_resampler_destroy(self.context.as_ptr()) };
    }
}

// The samples of a conversion, which can be more than a single block has room for, so they are retrieved in chunks of a
// block. Each channel's samples are in a plane of the frame capacity.
#[derive(Default)]
struct ConvertedSamples {
    samples: Vec<f32>,
    sample_specification: SampleSpecification,
    media_time_start: Duration,
    frame_capacity: usize,
    frame_count: usize,
    retrieved_frame_count: usize,
}

impl ConvertedSamples {
    fn ensure_capacity(&mut self, frame_capacity: usize, channel_count: u8) -> ErrorOr<()> {
        let sample_count = frame_capacity
            .checked_mul(usize::from(channel_count))
            .ok_or_else(|| Error::from_string_literal("Audio conversion buffer is too large"))?;
        if let Some(additional) = sample_count.checked_sub(self.samples.len()) {
            self.samples
                .try_reserve(additional)
                .map_err(|_| Error::from_errno(libc::ENOMEM))?;
            self.samples.resize(sample_count, 0.0);
        }
        self.frame_capacity = frame_capacity;
        Ok(())
    }

    fn is_empty(&self) -> bool {
        self.retrieved_frame_count == self.frame_count
    }

    fn time_of_frame(&self, frame: usize) -> Duration {
        self.media_time_start
            + Duration::from_time_units(clamp_to::<i64, _>(frame), 1, self.sample_specification.sample_rate())
    }

    fn set_contents(
        &mut self,
        sample_specification: SampleSpecification,
        media_time_start: Duration,
        frame_count: usize,
    ) {
        self.sample_specification = sample_specification;
        self.media_time_start = media_time_start;
        self.frame_count = frame_count;
        self.retrieved_frame_count = 0;
    }

    // There have to be samples left to retrieve.
    fn retrieve_block(&mut self, into: &mut AudioBlock) {
        let start = self.retrieved_frame_count;
        let max_frame_count = AudioBlock::max_frame_count(usize::from(self.sample_specification.channel_count()));
        let end = self.frame_count.min(start.saturating_add(max_frame_count));
        into.initialize_at_media_time(
            self.sample_specification,
            self.time_of_frame(start),
            end.saturating_sub(start),
        );
        for (channel_data, plane) in into
            .all_channel_data_mut()
            .zip(self.samples.chunks_exact(self.frame_capacity))
        {
            channel_data.copy_from_slice(&plane[start..end]);
        }
        self.retrieved_frame_count = end;
    }
}

#[derive(Default)]
pub struct FFmpegAudioConverter {
    input_specification: SampleSpecification,
    output_specification: SampleSpecification,
    // None while blocks need no conversion.
    resampler: Option<Resampler>,
    converted: ConvertedSamples,
    converted_media_time_end: Duration,
    input_media_time_end: Duration,
    is_at_end_of_stream: bool,
}

impl FFmpegAudioConverter {
    fn set_sample_specifications(&mut self, input: SampleSpecification, output: SampleSpecification) -> ErrorOr<()> {
        let conversion_is_needed = input.is_valid() && output.is_valid() && input != output;
        if self.input_specification == input
            && self.output_specification == output
            && self.resampler.is_some() == conversion_is_needed
        {
            return Ok(());
        }
        self.resampler = None;
        self.input_specification = input;
        self.output_specification = output;
        if conversion_is_needed {
            self.resampler = Some(Resampler::new(input, output)?);
        }
        Ok(())
    }

    // Converts what the resampler still holds at the end of the stream.
    fn drain(&mut self) -> ErrorOr<()> {
        let Some(resampler) = &mut self.resampler else {
            return Ok(());
        };
        assert!(self.converted.is_empty());
        let capacity = resampler.drain_capacity();
        if capacity == 0 {
            return Ok(());
        }
        self.converted
            .ensure_capacity(capacity, self.output_specification.channel_count())?;
        let drained_frame_count = resampler.convert(None, &mut self.converted.samples, capacity)?;

        // The resampler outputs whole frames, which can leave part of one past the input's end.
        let sample_rate = self.output_specification.sample_rate();
        let frames_until_input_end = self
            .input_media_time_end
            .to_time_units(1, sample_rate)
            .saturating_sub(self.converted_media_time_end.to_time_units(1, sample_rate));
        self.set_converted(
            self.converted_media_time_end,
            drained_frame_count.min(clamp_to::<usize, _>(frames_until_input_end)),
        );
        Ok(())
    }

    fn set_converted(&mut self, media_time_start: Duration, frame_count: usize) {
        self.converted
            .set_contents(self.output_specification, media_time_start, frame_count);
        self.converted_media_time_end = self.converted.time_of_frame(frame_count);
    }
}

fn check_sample_rate(sample_specification: &SampleSpecification) -> ErrorOr<()> {
    if audio_sample_rate_is_outside_limits(u64::from(sample_specification.sample_rate())) {
        return Err(Error::from_string_literal(
            "Audio sample rate is outside the supported range",
        ));
    }
    Ok(())
}

impl AudioConverter for FFmpegAudioConverter {
    fn set_output_sample_specification(&mut self, sample_specification: SampleSpecification) -> ErrorOr<()> {
        check_sample_rate(&sample_specification)?;
        self.set_sample_specifications(self.input_specification, sample_specification)
    }

    fn push_block(&mut self, block: &AudioBlock) -> ErrorOr<()> {
        assert!(self.converted.is_empty());
        assert!(!self.is_at_end_of_stream);
        let input_specification = *block.sample_specification();
        check_sample_rate(&input_specification)?;
        self.set_sample_specifications(input_specification, self.output_specification)?;

        let Some(resampler) = &mut self.resampler else {
            self.converted
                .ensure_capacity(block.frame_count(), block.channel_count())?;
            for channel in 0..usize::from(block.channel_count()) {
                let start = channel.saturating_mul(block.frame_count());
                self.converted.samples[start..][..block.frame_count()].copy_from_slice(block.channel_data(channel));
            }
            self.converted
                .set_contents(input_specification, block.media_time_start(), block.frame_count());
            self.converted_media_time_end = block.media_time_end();
            return Ok(());
        };

        let capacity = resampler.maximum_output_frames(block.frame_count());
        self.converted
            .ensure_capacity(capacity, self.output_specification.channel_count())?;
        let output_rate = self.output_specification.sample_rate();
        let delay = clamp_to::<i64, _>(resampler.delay(output_rate));
        let media_time_start = block.media_time_start() - Duration::from_time_units(delay, 1, output_rate);
        let frame_count = resampler.convert(Some(block), &mut self.converted.samples, capacity)?;
        self.input_media_time_end = block.media_time_end();
        self.set_converted(media_time_start, frame_count);
        Ok(())
    }

    fn retrieve_block(&mut self, into: &mut AudioBlock) -> DecoderErrorOr<()> {
        if self.converted.is_empty() {
            return Err(if self.is_at_end_of_stream {
                DecoderError::with_description(DecoderErrorCategory::EndOfStream, "End of stream")
            } else {
                DecoderError::with_description(DecoderErrorCategory::NeedsMoreInput, "Need more input")
            });
        }
        self.converted.retrieve_block(into);
        Ok(())
    }

    fn signal_end_of_stream(&mut self) {
        if self.is_at_end_of_stream {
            return;
        }
        self.is_at_end_of_stream = true;
        if let Err(error) = self.drain() {
            ak::dbgln!("FFmpegAudioConverter: Failed to drain the resampler at the end of the stream: {error}");
        }
    }

    fn flush(&mut self) {
        self.converted.frame_count = 0;
        self.converted.retrieved_frame_count = 0;
        self.is_at_end_of_stream = false;
        if let Some(resampler) = &mut self.resampler {
            resampler.reset();
        }
    }
}
