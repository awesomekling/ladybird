/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::decoder_registrations::audio_decoders;
use crate::tests::read_test_file;
use ak::time::Duration;
use libaudio_rust::channel_map::{Channel, ChannelMap};
use libaudio_rust::limits::{MAX_AUDIO_SAMPLE_RATE, MIN_AUDIO_SAMPLE_RATE};
use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codecs::aac;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::decoder_capabilities::CodecQuery;
use libmedia_rust::decoder_error::DecoderErrorCategory;
use libmedia_rust::frame_flags::FrameFlags;
use libmediadecoders_rust::ffi::load_bundled_ffmpeg;
use libmediadecoders_rust::ffmpeg::ffmpeg_audio_converter::{AudioConverter, FFmpegAudioConverter};

struct CodedAudioStream {
    codec: ParsedCodec,
    sample_specification: SampleSpecification,
    codec_initialization_data: Vec<u8>,
    frames: Vec<CodedFrame>,
    frame_count: usize,
}

fn create_audio_frame(
    codec_id: CodecID,
    frame_index: usize,
    frames_per_packet: i64,
    sample_rate: u32,
    data: &[u8],
) -> CodedFrame {
    let timestamp = Duration::from_time_units(frame_index as i64 * frames_per_packet, 1, sample_rate);
    let duration = Duration::from_time_units((frame_index as i64 + 1) * frames_per_packet, 1, sample_rate) - timestamp;
    CodedFrame::new(
        codec_id,
        timestamp,
        timestamp,
        duration,
        FrameFlags::Keyframe,
        data.into(),
        None,
    )
}

fn read_adts_stream(path: &str) -> CodedAudioStream {
    const SAMPLE_RATES: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    const FRAMES_PER_PACKET: i64 = 1024;

    let data = read_test_file(path);
    let audio_object_type = (data[2] >> 6) + 1;
    let sample_rate_index = (data[2] >> 2) & 0xF;
    let channel_configuration = ((data[2] & 1) << 2) | (data[3] >> 6);
    assert_eq!(channel_configuration, 2);
    let sample_rate = SAMPLE_RATES[usize::from(sample_rate_index)];

    let mut frames = Vec::new();
    let mut position = 0;
    while position + 7 <= data.len() {
        let header = &data[position..];
        assert_eq!(header[0], 0xFF);
        assert_eq!(header[1] & 0xF6, 0xF0);
        let header_size = if header[1] & 1 == 1 { 7 } else { 9 };
        let frame_size =
            (usize::from(header[3] & 3) << 11) | (usize::from(header[4]) << 3) | usize::from(header[5] >> 5);
        frames.push(create_audio_frame(
            CodecID::AAC,
            frames.len(),
            FRAMES_PER_PACKET,
            sample_rate,
            &header[header_size..frame_size],
        ));
        position += frame_size;
    }

    CodedAudioStream {
        codec: ParsedCodec::from_aac(aac::Parameters {
            object_type_indication: 0x40,
            audio_object_type: Some(u32::from(audio_object_type)),
        }),
        sample_specification: SampleSpecification::new(sample_rate, ChannelMap::stereo()),
        codec_initialization_data: vec![
            (audio_object_type << 3) | (sample_rate_index >> 1),
            ((sample_rate_index & 1) << 7) | (channel_configuration << 3),
        ],
        frame_count: frames.len() * FRAMES_PER_PACKET as usize,
        frames,
    }
}

// Reads a stream of MPEG-1 Layer III frames.
fn read_mp3_stream(path: &str) -> CodedAudioStream {
    const BIT_RATES: [usize; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const SAMPLE_RATES: [u32; 3] = [44100, 48000, 32000];
    const FRAMES_PER_PACKET: i64 = 1152;

    let data = read_test_file(path);
    let sample_rate = SAMPLE_RATES[usize::from((data[2] >> 2) & 3)];

    let mut frames = Vec::new();
    let mut position = 0;
    while position + 4 <= data.len() {
        let header = &data[position..];
        assert_eq!(header[0], 0xFF);
        assert_eq!(header[1] & 0xFE, 0xFA);
        let bit_rate = BIT_RATES[usize::from(header[2] >> 4)];
        let padding = usize::from((header[2] >> 1) & 1);
        let frame_size = (144_000 * bit_rate / sample_rate as usize + padding).min(header.len());
        frames.push(create_audio_frame(
            CodecID::MP3,
            frames.len(),
            FRAMES_PER_PACKET,
            sample_rate,
            &header[..frame_size],
        ));
        position += frame_size;
    }

    CodedAudioStream {
        codec: ParsedCodec::new(CodecID::MP3),
        sample_specification: SampleSpecification::new(sample_rate, ChannelMap::stereo()),
        codec_initialization_data: Vec::new(),
        frame_count: frames.len() * FRAMES_PER_PACKET as usize,
        frames,
    }
}

// Returns the names of the decoders that decoded the stream.
fn decode_with_every_audio_decoder_for(stream: &CodedAudioStream) -> Vec<String> {
    let mut decoder_names = Vec::new();
    for registration in audio_decoders() {
        if registration.capabilities(&CodecQuery::new(&stream.codec)).is_none() {
            continue;
        }
        let mut decoder = registration
            .create(
                stream.codec.codec_id(),
                &stream.sample_specification,
                &stream.codec_initialization_data,
            )
            .unwrap();
        assert!(!decoder.name().is_empty());
        decoder_names.push(decoder.name());

        let mut block = Box::<AudioBlock>::default();
        let mut decoded_frame_count = 0;
        let mut has_any_sound = false;
        // The blocks follow on from each other, to within the rounding of their timestamps.
        let mut expected_start = stream.frames[0].presentation_timestamp();
        let mut write_blocks = |decoder: &mut dyn AudioDecoder| {
            loop {
                match decoder.write_next_block(&mut block) {
                    Ok(()) => {
                        assert_eq!(*block.sample_specification(), stream.sample_specification);
                        assert!(block.frame_count() > 0);
                        assert!(block.media_time_start() >= expected_start - Duration::from_milliseconds(1));
                        assert!(block.media_time_start() <= expected_start + Duration::from_milliseconds(1));
                        expected_start = block.media_time_end();
                        decoded_frame_count += block.frame_count();
                        has_any_sound |= block.channel_data(0).iter().any(|&sample| sample != 0.0);
                    }
                    Err(error) => return error.category(),
                }
            }
        };
        for coded_frame in &stream.frames {
            decoder.receive_coded_data(coded_frame).unwrap();
            assert_eq!(write_blocks(decoder.as_mut()), DecoderErrorCategory::NeedsMoreInput);
        }
        decoder.signal_end_of_stream();
        assert_eq!(write_blocks(decoder.as_mut()), DecoderErrorCategory::EndOfStream);

        assert!(has_any_sound);
        assert_eq!(decoded_frame_count, stream.frame_count);

        decoder.flush();
        decoder.receive_coded_data(&stream.frames[0]).unwrap();
    }
    decoder_names
}

#[test]
fn the_audio_decoders_decode_into_blocks() {
    load_bundled_ffmpeg().unwrap();

    let aac_decoder_names = decode_with_every_audio_decoder_for(&read_adts_stream("./bbb.adts"));
    let mp3_decoder_names = decode_with_every_audio_decoder_for(&read_mp3_stream("./bbb_without_stream_info.mp3"));
    assert!(!mp3_decoder_names.is_empty());

    // AudioToolbox decodes AAC, which FFmpeg is not built with a decoder of, and FFmpeg decodes MP3.
    #[cfg(target_os = "macos")]
    {
        assert_eq!(audio_decoders().len(), 2);
        assert_eq!(aac_decoder_names.len(), 1);
        assert_eq!(mp3_decoder_names.len(), 1);
        assert_ne!(aac_decoder_names[0], mp3_decoder_names[0]);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = aac_decoder_names;
}

#[test]
fn the_ffmpeg_audio_converter_converts_blocks_to_its_output_specification() {
    load_bundled_ffmpeg().unwrap();

    let mut converter = FFmpegAudioConverter::default();
    let output_specification = SampleSpecification::new(24000, ChannelMap::mono());
    converter.set_output_sample_specification(output_specification).unwrap();

    let input_specification = SampleSpecification::new(48000, ChannelMap::stereo());
    let mut input = Box::<AudioBlock>::default();
    let mut output = Box::<AudioBlock>::default();
    let mut converted_frame_count = 0;
    let mut has_any_sound = false;
    let mut retrieve_blocks = |converter: &mut FFmpegAudioConverter| {
        loop {
            match converter.retrieve_block(&mut output) {
                Ok(()) => {
                    assert_eq!(*output.sample_specification(), output_specification);
                    converted_frame_count += output.frame_count();
                    has_any_sound |= output.channel_data(0).iter().any(|&sample| sample != 0.0);
                }
                Err(error) => return error.category(),
            }
        }
    };

    const INPUT_FRAME_COUNT: usize = 2048;
    for block_index in 0..4 {
        input.initialize_at_frame_index(
            input_specification,
            (block_index * INPUT_FRAME_COUNT) as i64,
            INPUT_FRAME_COUNT,
        );
        for channel in 0..2 {
            for (frame, sample) in input.channel_data_mut(channel).iter_mut().enumerate() {
                *sample = if (frame / 32) % 2 == 0 { 0.5 } else { -0.5 };
            }
        }
        converter.push_block(&input).unwrap();
        assert_eq!(retrieve_blocks(&mut converter), DecoderErrorCategory::NeedsMoreInput);
    }
    converter.signal_end_of_stream();
    assert_eq!(retrieve_blocks(&mut converter), DecoderErrorCategory::EndOfStream);

    assert!(has_any_sound);
    assert_eq!(converted_frame_count, 4 * INPUT_FRAME_COUNT / 2);

    converter.flush();
    assert!(
        converter
            .set_output_sample_specification(SampleSpecification::default())
            .is_err()
    );
}

#[test]
fn resampling_contiguous_packets_preserves_contiguous_output() {
    use libmediadecoders_rust::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;

    load_bundled_ffmpeg().unwrap();
    let mut decoder = FFmpegAudioDecoder::try_create(
        CodecID::S16LE,
        &SampleSpecification::new(44100, ChannelMap::mono()),
        &[],
    )
    .unwrap();
    let mut converter = FFmpegAudioConverter::default();
    converter
        .set_output_sample_specification(SampleSpecification::new(48000, ChannelMap::mono()))
        .unwrap();
    let mut input = Box::<AudioBlock>::default();
    let mut output = Box::<AudioBlock>::default();
    let mut next_frame = 0;
    let mut read_output = |converter: &mut FFmpegAudioConverter| loop {
        if let Err(error) = converter.retrieve_block(&mut output) {
            return error.category();
        }
        assert_eq!(output.first_frame_index(), next_frame);
        next_frame = output.end_frame_index();
    };

    for i in 0..147 {
        let packet = create_audio_frame(CodecID::S16LE, i, 1024, 44100, &[0; 2048]);
        decoder.receive_coded_data(&packet).unwrap();
        decoder.write_next_block(&mut input).unwrap();
        converter.push_block(&input).unwrap();
        assert_eq!(read_output(&mut converter), DecoderErrorCategory::NeedsMoreInput);
    }
    converter.signal_end_of_stream();
    assert_eq!(read_output(&mut converter), DecoderErrorCategory::EndOfStream);
    assert_eq!(next_frame, 160 * 1024);
}

#[test]
fn the_ffmpeg_audio_converter_refuses_sample_rates_outside_the_limits() {
    load_bundled_ffmpeg().unwrap();
    for (sample_rate, is_accepted) in [
        (MIN_AUDIO_SAMPLE_RATE, true),
        (MAX_AUDIO_SAMPLE_RATE, true),
        (1, false),
        (MAX_AUDIO_SAMPLE_RATE + 1, false),
    ] {
        let specification = SampleSpecification::new(sample_rate, ChannelMap::stereo());
        let mut converter = FFmpegAudioConverter::default();
        assert_eq!(
            converter.set_output_sample_specification(specification).is_ok(),
            is_accepted
        );

        let mut converter = FFmpegAudioConverter::default();
        converter
            .set_output_sample_specification(SampleSpecification::new(48000, ChannelMap::stereo()))
            .unwrap();
        let mut block = AudioBlock::default();
        block.initialize_at_frame_index(specification, 0, 1024);
        assert_eq!(converter.push_block(&block).is_ok(), is_accepted);
    }
}

const REMIXED_FRAME_COUNT: usize = 128;

fn level_of_channel(channel: usize) -> f32 {
    0.125 * (channel + 1) as f32
}

// Converts a block whose channels each hold a level of their own, and returns the level of each channel that comes out.
fn remixed_levels(converter: &mut FFmpegAudioConverter, input_map: ChannelMap, output_map: ChannelMap) -> Vec<f32> {
    converter
        .set_output_sample_specification(SampleSpecification::new(48000, output_map))
        .unwrap();
    let mut block = AudioBlock::default();
    block.initialize_at_frame_index(SampleSpecification::new(48000, input_map), 0, REMIXED_FRAME_COUNT);
    for (channel, samples) in block.all_channel_data_mut().enumerate() {
        samples.fill(level_of_channel(channel));
    }
    converter.push_block(&block).unwrap();

    let mut converted = AudioBlock::default();
    converter.retrieve_block(&mut converted).unwrap();
    assert_eq!(*converted.sample_specification().channel_map(), output_map);
    assert_eq!(converted.frame_count(), REMIXED_FRAME_COUNT);
    (0..usize::from(converted.channel_count()))
        .map(|channel| {
            let samples = converted.channel_data(channel);
            assert!(samples.iter().all(|sample| (sample - samples[0]).abs() < 1e-6));
            samples[0]
        })
        .collect()
}

fn assert_same_levels(levels: &[f32], expected: &[f32]) {
    assert_eq!(levels.len(), expected.len());
    for (level, expected) in levels.iter().zip(expected) {
        assert!((level - expected).abs() < 1e-6, "{levels:?} is not {expected:?}");
    }
}

fn channels_in_no_known_position(channel_count: usize) -> ChannelMap {
    ChannelMap::from_slice(&vec![Channel::Unknown; channel_count])
}

#[test]
fn stereo_converts_into_a_layout_with_top_side_speakers() {
    load_bundled_ffmpeg().unwrap();
    let layout_with_top_side_speakers = ChannelMap::new([
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::LowFrequency,
        Channel::BackLeft,
        Channel::BackRight,
        Channel::TopSideLeft,
        Channel::TopSideRight,
    ]);
    let levels = remixed_levels(
        &mut FFmpegAudioConverter::default(),
        ChannelMap::stereo(),
        layout_with_top_side_speakers,
    );
    assert_same_levels(
        &levels,
        &[level_of_channel(0), level_of_channel(1), 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    );
}

#[test]
fn a_layout_libswresample_cant_remix_converts_as_the_default_layout_for_its_channel_count() {
    load_bundled_ffmpeg().unwrap();
    let remix = |input_map, output_map| remixed_levels(&mut FFmpegAudioConverter::default(), input_map, output_map);
    let one_back_speaker = ChannelMap::new([
        Channel::FrontLeft,
        Channel::FrontRight,
        Channel::FrontCenter,
        Channel::LowFrequency,
        Channel::BackLeft,
    ]);
    let partly_known = ChannelMap::new([Channel::FrontLeft, Channel::FrontRight, Channel::Unknown]);
    for input_map in [
        one_back_speaker,
        partly_known,
        ChannelMap::new([Channel::BackLeft, Channel::BackRight]),
        ChannelMap::new([Channel::SideLeft, Channel::SideRight]),
        ChannelMap::new([Channel::FrontLeft, Channel::FrontCenter]),
        channels_in_no_known_position(3),
        channels_in_no_known_position(5),
        channels_in_no_known_position(7),
    ] {
        let default_map = ChannelMap::default_for_channel_count(input_map.channel_count().into()).unwrap();
        for output_map in [ChannelMap::stereo(), ChannelMap::surround_5_1()] {
            assert_same_levels(&remix(input_map, output_map), &remix(default_map, output_map));
        }
    }
    assert_same_levels(
        &remix(ChannelMap::stereo(), partly_known),
        &remix(ChannelMap::stereo(), ChannelMap::surround_3_0()),
    );
}

#[test]
fn channels_in_no_known_position_beyond_eight_convert_by_channel_index() {
    load_bundled_ffmpeg().unwrap();
    for channel_count in [9, ChannelMap::capacity()] {
        let unknown = channels_in_no_known_position(channel_count);
        for (input_map, output_map) in [
            (unknown, ChannelMap::stereo()),
            (unknown, ChannelMap::surround_5_1()),
            (ChannelMap::stereo(), unknown),
        ] {
            let expected: Vec<_> = (0..output_map.channel_count())
                .map(|channel| {
                    if channel < input_map.channel_count() {
                        level_of_channel(channel.into())
                    } else {
                        0.0
                    }
                })
                .collect();
            let mut converter = FFmpegAudioConverter::default();
            assert_same_levels(&remixed_levels(&mut converter, input_map, output_map), &expected);

            // The conversion after it is one by position again.
            let (surround, stereo) = (ChannelMap::surround_5_1(), ChannelMap::stereo());
            assert_same_levels(
                &remixed_levels(&mut converter, surround, stereo),
                &remixed_levels(&mut FFmpegAudioConverter::default(), surround, stereo),
            );
        }
    }
}
