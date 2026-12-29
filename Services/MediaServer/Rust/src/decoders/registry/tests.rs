/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![allow(clippy::unnecessary_wraps)]

use super::*;
use crate::decoders::alpha_video_decoders::alpha_video_decoders;
use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::color::color_metadata::ColorMetadata;
use libmedia_rust::video_decoder::{DecodeCompletedCallback, DecodeIntent, StorageFreedCallback};
use libmedia_rust::video_decoder_registry::{
    DelegatedVideoDecoderSet, VideoDecoderRegistration, WrappingVideoDecoderSet, first_wrapped_decoder_position,
    wrapped_decoder_index,
};
use libmedia_rust::video_frame::VideoFrame;
use std::sync::MutexGuard;

static INSTALLED_DECODERS_TEST_MUTEX: Mutex<()> = Mutex::new(());

// The installed decoders belong to the process, so the tests that install some run one at a time.
pub(crate) fn lock_installed_decoders_for_test() -> MutexGuard<'static, ()> {
    INSTALLED_DECODERS_TEST_MUTEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct TestVideoDecoder;

impl VideoDecoder for TestVideoDecoder {
    fn set_storage_freed_callback(&mut self, _: Option<StorageFreedCallback>) {}
    fn set_decode_completed_callback(&mut self, _: Option<DecodeCompletedCallback>) {}
    fn has_any_decode_in_progress(&self) -> bool {
        false
    }
    fn receive_coded_data(&mut self, _: &CodedFrame, _: DecodeIntent) -> DecoderErrorOr<()> {
        Ok(())
    }
    fn signal_end_of_stream(&mut self) {}
    fn take_next_output(&mut self, _: &ColorMetadata, _: Option<Duration>) -> DecoderErrorOr<Arc<VideoFrame>> {
        Err(DecoderError::with_description(
            DecoderErrorCategory::NeedsMoreInput,
            "No output",
        ))
    }
    fn flush(&mut self) {}
    fn name(&self) -> String {
        "Test decoder".to_string()
    }
}

struct TestAudioDecoder;

impl AudioDecoder for TestAudioDecoder {
    fn receive_coded_data(&mut self, _: &CodedFrame) -> DecoderErrorOr<()> {
        Ok(())
    }
    fn signal_end_of_stream(&mut self) {}
    fn write_next_block(&mut self, _: &mut AudioBlock) -> DecoderErrorOr<()> {
        Err(DecoderError::with_description(
            DecoderErrorCategory::NeedsMoreInput,
            "No output",
        ))
    }
    fn flush(&mut self) {}
    fn name(&self) -> String {
        "Test audio decoder".to_string()
    }
}

fn capable(_: &ParsedCodec) -> Option<DecoderCapabilities> {
    Some(DecoderCapabilities {
        smooth: true,
        power_efficient: false,
    })
}

fn incapable(_: &ParsedCodec) -> Option<DecoderCapabilities> {
    None
}

fn refuse_to_create(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    Err(DecoderError::with_description(
        DecoderErrorCategory::NotImplemented,
        "This decoder is never created",
    ))
}

fn create_test_decoder(_: CodecID, _: &[u8]) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    Ok(Box::new(TestVideoDecoder))
}

fn create_test_audio_decoder(_: CodecID, _: &SampleSpecification, _: &[u8]) -> DecoderErrorOr<Box<dyn AudioDecoder>> {
    Ok(Box::new(TestAudioDecoder))
}

static TEST_VIDEO_DECODERS: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
    capabilities: capable,
    create: create_test_decoder,
}];

static TEST_AUDIO_DECODERS: [AudioDecoderRegistration; 2] = [
    AudioDecoderRegistration::Functions {
        capabilities: incapable,
        create: create_test_audio_decoder,
    },
    AudioDecoderRegistration::Functions {
        capabilities: capable,
        create: create_test_audio_decoder,
    },
];

// Installs test decoders in place of FFmpeg's.
pub(crate) fn install_test_decoders() -> MutexGuard<'static, ()> {
    let guard = lock_installed_decoders_for_test();
    install_video_decoders(vec![VideoDecoderSet::Registrations(&TEST_VIDEO_DECODERS)]);
    install_audio_decoders(vec![&TEST_AUDIO_DECODERS]);
    guard
}

fn create_video_decoder_after(
    codec: &ParsedCodec,
    after: VideoDecoderSelection,
) -> DecoderErrorOr<CreatedVideoDecoder> {
    create_video_decoder(codec, &[], after, &VideoStreamTraits::default())
}

#[test]
fn an_unknown_codec_has_no_capabilities() {
    let _guard = install_test_decoders();
    assert!(decoder_capabilities(&ParsedCodec::new(CodecID::Unknown)).is_none());
}

#[test]
fn capabilities_come_from_the_decoders_of_the_codecs_track_type() {
    let _guard = install_test_decoders();
    install_audio_decoders(vec![&TEST_AUDIO_DECODERS[..1]]);
    assert!(decoder_capabilities(&ParsedCodec::new(CodecID::VP9)).is_some());
    assert!(decoder_capabilities(&ParsedCodec::new(CodecID::Vorbis)).is_none());
}

fn never_asked(_: &ParsedCodec) -> Option<DecoderCapabilities> {
    panic!("The decoders of the other process are asked about a codec that needs none of them");
}

fn create_no_delegated_decoder(
    _: &ParsedCodec,
    _: &[u8],
    _: u32,
    _: DecoderSearch,
) -> DecoderErrorOr<VideoDecoderInSet> {
    unreachable!()
}

#[test]
fn decoders_of_another_process_are_asked_only_about_what_this_one_cannot_decode() {
    let _guard = install_test_decoders();
    let vp9 = ParsedCodec::new(CodecID::VP9);
    let delegated = |capabilities: fn(&ParsedCodec) -> Option<DecoderCapabilities>| {
        VideoDecoderSet::Delegated(DelegatedVideoDecoderSet {
            capabilities,
            create: create_no_delegated_decoder,
            is_ready: || true,
            keeps_its_priority_for_every_stream: false,
        })
    };

    install_video_decoders(vec![
        delegated(never_asked),
        VideoDecoderSet::Registrations(&TEST_VIDEO_DECODERS),
    ]);
    assert!(can_decode(&vp9));
    assert!(can_decode(&ParsedCodec::new(CodecID::Vorbis)));

    install_video_decoders(vec![delegated(capable)]);
    assert!(can_decode(&vp9));
    assert!(capabilities_of_hosted_decoders(&vp9).is_none());

    install_video_decoders(vec![delegated(incapable)]);
    assert!(!can_decode(&vp9));
}

#[test]
fn decoder_creation() {
    let _guard = install_test_decoders();
    let audio_decoder = create_audio_decoder(
        &ParsedCodec::new(CodecID::S16LE),
        &SampleSpecification::new(8_000, ChannelMap::mono()),
        &[],
        AudioDecoderSelection::default(),
    );
    assert!(audio_decoder.is_ok());
    let video_decoder = create_video_decoder_after(&ParsedCodec::new(CodecID::VP9), VideoDecoderSelection::default());
    assert!(video_decoder.is_ok());
}

#[test]
fn creating_past_the_last_decoder_finds_nothing() {
    let _guard = install_test_decoders();
    let codec = ParsedCodec::new(CodecID::VP9);
    let mut created = create_video_decoder_after(&codec, VideoDecoderSelection::default());
    assert!(created.is_ok());
    // Every decoder below the last one that was created for the stream has been exhausted.
    while let Ok(decoder) = &created {
        created = create_video_decoder_after(&codec, decoder.selection);
    }
    assert_eq!(created.err().unwrap().category(), DecoderErrorCategory::NotImplemented);
}

#[test]
fn an_audio_codec_creates_no_video_decoder() {
    let _guard = install_test_decoders();
    let created = create_video_decoder_after(&ParsedCodec::new(CodecID::Vorbis), VideoDecoderSelection::default());
    assert!(created.is_err());
}

#[test]
fn creating_past_the_last_audio_decoder_finds_nothing() {
    let _guard = install_test_decoders();
    let codec = ParsedCodec::new(CodecID::S16LE);
    let sample_specification = SampleSpecification::new(8_000, ChannelMap::mono());
    let mut created = create_audio_decoder(&codec, &sample_specification, &[], AudioDecoderSelection::default());
    assert!(created.is_ok());
    assert!(created.as_ref().ok().unwrap().selection == AudioDecoderSelection::new(0, 1));
    while let Ok(decoder) = &created {
        created = create_audio_decoder(&codec, &sample_specification, &[], decoder.selection);
    }
    assert_eq!(created.err().unwrap().category(), DecoderErrorCategory::NotImplemented);
}

#[test]
fn a_video_codec_creates_no_audio_decoder() {
    let _guard = install_test_decoders();
    let created = create_audio_decoder(
        &ParsedCodec::new(CodecID::VP9),
        &SampleSpecification::new(48_000, ChannelMap::stereo()),
        &[],
        AudioDecoderSelection::default(),
    );
    assert!(created.is_err());
}

#[test]
fn creation_passes_over_decoders_that_cannot_decode_the_codec_and_continues_into_later_sets() {
    static FIRST_SET: [VideoDecoderRegistration; 3] = [
        VideoDecoderRegistration::Functions {
            capabilities: capable,
            create: refuse_to_create,
        },
        VideoDecoderRegistration::Functions {
            capabilities: incapable,
            create: create_test_decoder,
        },
        VideoDecoderRegistration::Functions {
            capabilities: capable,
            create: create_test_decoder,
        },
    ];
    static SECOND_SET: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
        capabilities: capable,
        create: create_test_decoder,
    }];
    let _guard = lock_installed_decoders_for_test();
    install_video_decoders(vec![
        VideoDecoderSet::Registrations(&FIRST_SET),
        VideoDecoderSet::Registrations(&SECOND_SET),
    ]);

    let codec = ParsedCodec::new(CodecID::VP9);
    let first = create_video_decoder_after(&codec, VideoDecoderSelection::default()).unwrap();
    assert_eq!(first.selection, VideoDecoderSelection::new(0, 2));
    let second = create_video_decoder_after(&codec, first.selection).unwrap();
    assert_eq!(second.selection, VideoDecoderSelection::new(1, 0));
    let past_the_last = create_video_decoder_after(&codec, second.selection);
    assert!(past_the_last.is_err());
}

// Hands back the first decoder of the sets after it, as a wrapper that found nothing to add to it would.
fn create_wrapped_decoder(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    _: &VideoStreamTraits,
    first_decoder_index: u32,
    first_wrapped_set_index: i32,
) -> DecoderErrorOr<VideoDecoderInSet> {
    let position = first_wrapped_decoder_position(first_decoder_index, first_wrapped_set_index);
    let wrapped = create_video_decoder_from_sets(
        codec,
        codec_initialization_data,
        &VideoStreamTraits::default(),
        VideoDecoderOrder::ByPriority,
        first_wrapped_set_index,
        position,
    )?;
    Ok(VideoDecoderInSet {
        decoder: wrapped.decoder,
        index: wrapped_decoder_index(wrapped.selection),
    })
}

static FIRST_WRAPPED_SET: [VideoDecoderRegistration; 2] = [
    VideoDecoderRegistration::Functions {
        capabilities: capable,
        create: refuse_to_create,
    },
    VideoDecoderRegistration::Functions {
        capabilities: capable,
        create: create_test_decoder,
    },
];
static SECOND_WRAPPED_SET: [VideoDecoderRegistration; 1] = [VideoDecoderRegistration::Functions {
    capabilities: capable,
    create: create_test_decoder,
}];

#[test]
fn a_wrapping_set_goes_through_the_decoders_of_the_sets_after_it_before_they_are_tried_alone() {
    let _guard = lock_installed_decoders_for_test();
    install_video_decoders(vec![
        VideoDecoderSet::Wrapping(WrappingVideoDecoderSet {
            create: create_wrapped_decoder,
        }),
        VideoDecoderSet::Registrations(&FIRST_WRAPPED_SET),
        VideoDecoderSet::Registrations(&SECOND_WRAPPED_SET),
    ]);

    let codec = ParsedCodec::new(CodecID::VP9);
    // The wrapping set says nothing of what can be decoded.
    assert!(video_decoder_capabilities(&codec).is_some());

    let first = create_video_decoder_after(&codec, VideoDecoderSelection::default()).unwrap();
    assert_eq!(
        first.selection,
        VideoDecoderSelection::new(0, wrapped_decoder_index(VideoDecoderSelection::new(1, 1)))
    );
    let second = create_video_decoder_after(&codec, first.selection).unwrap();
    assert_eq!(
        second.selection,
        VideoDecoderSelection::new(0, wrapped_decoder_index(VideoDecoderSelection::new(2, 0)))
    );
    // Once the wrapping set has nothing left to wrap, the sets after it are gone through by themselves.
    let third = create_video_decoder_after(&codec, second.selection).unwrap();
    assert_eq!(third.selection, VideoDecoderSelection::new(1, 1));
}

#[test]
fn a_stream_with_alpha_coded_beside_its_pictures_is_given_a_pair_of_one_decoder() {
    let _guard = lock_installed_decoders_for_test();
    install_video_decoders(vec![
        VideoDecoderSet::Wrapping(alpha_video_decoders()),
        VideoDecoderSet::Registrations(&FIRST_WRAPPED_SET),
        VideoDecoderSet::Registrations(&SECOND_WRAPPED_SET),
    ]);

    let codec = ParsedCodec::new(CodecID::VP9);
    let with_alpha = VideoStreamTraits {
        has_alpha_coded_beside_pictures: true,
        picture_height: None,
    };
    let first = create_video_decoder(&codec, &[], VideoDecoderSelection::default(), &with_alpha).unwrap();
    assert_eq!(first.decoder.name(), "Test decoder with alpha");
    assert_eq!(
        first.selection,
        VideoDecoderSelection::new(0, wrapped_decoder_index(VideoDecoderSelection::new(1, 1)))
    );
    let second = create_video_decoder(&codec, &[], first.selection, &with_alpha).unwrap();
    assert_eq!(
        second.selection,
        VideoDecoderSelection::new(0, wrapped_decoder_index(VideoDecoderSelection::new(2, 0)))
    );

    // A stream without such alpha is left to the decoders themselves.
    let without_alpha = create_video_decoder_after(&codec, VideoDecoderSelection::default()).unwrap();
    assert_eq!(without_alpha.decoder.name(), "Test decoder");
    assert_eq!(without_alpha.selection, VideoDecoderSelection::new(1, 1));
}

fn create_delegated_test_decoder(
    _: &ParsedCodec,
    _: &[u8],
    decoder_index: u32,
    search: DecoderSearch,
) -> DecoderErrorOr<VideoDecoderInSet> {
    // The other process hosts one decoder.
    if decoder_index > 0 {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "The set has no further decoder",
        ));
    }
    assert!(search == DecoderSearch::FromIndexOnward || decoder_index == 0);
    Ok(VideoDecoderInSet {
        decoder: create_test_decoder(CodecID::VP9, &[])?,
        index: decoder_index,
    })
}

fn delegated_test_decoders(
    create: DelegatedDecoderFactory,
    keeps_its_priority_for_every_stream: bool,
) -> VideoDecoderSet {
    VideoDecoderSet::Delegated(DelegatedVideoDecoderSet {
        capabilities: capable,
        create,
        is_ready: || true,
        keeps_its_priority_for_every_stream,
    })
}

type DelegatedDecoderFactory = fn(&ParsedCodec, &[u8], u32, DecoderSearch) -> DecoderErrorOr<VideoDecoderInSet>;

// Every decoder that a stream is given until none is left, each made after the one before it.
fn selections_for(traits: &VideoStreamTraits) -> Vec<VideoDecoderSelection> {
    let mut selections = Vec::new();
    let mut after = VideoDecoderSelection::default();
    while let Ok(created) = create_video_decoder(&ParsedCodec::new(CodecID::VP9), &[], after, traits) {
        after = created.selection;
        selections.push(after);
        assert!(selections.len() < 100, "The search goes around in circles");
    }
    selections
}

const WITH_ALPHA: VideoStreamTraits = VideoStreamTraits {
    has_alpha_coded_beside_pictures: true,
    picture_height: None,
};

#[test]
fn a_stream_that_prefers_the_hosted_decoders_goes_through_them_first() {
    let _guard = lock_installed_decoders_for_test();
    let wrapped = |set_index, decoder_index| {
        VideoDecoderSelection::new(
            0,
            wrapped_decoder_index(VideoDecoderSelection::new(set_index, decoder_index)),
        )
    };
    let install = |keeps_its_priority_for_every_stream| {
        install_video_decoders(vec![
            VideoDecoderSet::Wrapping(alpha_video_decoders()),
            delegated_test_decoders(create_delegated_test_decoder, keeps_its_priority_for_every_stream),
            VideoDecoderSet::Registrations(&FIRST_WRAPPED_SET),
            VideoDecoderSet::Registrations(&SECOND_WRAPPED_SET),
        ]);
    };

    install(false);
    assert_eq!(
        selections_for(&WITH_ALPHA),
        [
            wrapped(2, 1),
            wrapped(3, 0),
            wrapped(1, 0),
            // Without a pair, the stream is decoded opaque, in the same order.
            VideoDecoderSelection::new(2, 1),
            VideoDecoderSelection::new(3, 0),
            VideoDecoderSelection::new(1, 0),
        ]
    );
    let by_priority = [
        VideoDecoderSelection::new(1, 0),
        VideoDecoderSelection::new(2, 1),
        VideoDecoderSelection::new(3, 0),
    ];
    assert_eq!(selections_for(&VideoStreamTraits::default()), by_priority);
    // So does a stream of low pictures, which needs no pair.
    let low_pictures = VideoStreamTraits {
        picture_height: Some(240),
        ..VideoStreamTraits::default()
    };
    assert_eq!(
        selections_for(&low_pictures),
        [
            VideoDecoderSelection::new(2, 1),
            VideoDecoderSelection::new(3, 0),
            VideoDecoderSelection::new(1, 0),
        ]
    );

    install(true);
    assert_eq!(
        selections_for(&WITH_ALPHA),
        [&[wrapped(1, 0), wrapped(2, 1), wrapped(3, 0)], by_priority.as_slice()].concat()
    );
}

#[test]
fn a_stream_with_alpha_needs_no_other_process_unless_no_hosted_decoder_can_decode_it() {
    let _guard = lock_installed_decoders_for_test();
    install_video_decoders(vec![
        VideoDecoderSet::Wrapping(alpha_video_decoders()),
        delegated_test_decoders(create_no_delegated_decoder, false),
        VideoDecoderSet::Registrations(&SECOND_WRAPPED_SET),
    ]);
    let codec = ParsedCodec::new(CodecID::VP9);
    let created = create_video_decoder(&codec, &[], VideoDecoderSelection::default(), &WITH_ALPHA).unwrap();
    assert_eq!(created.decoder.name(), "Test decoder with alpha");

    install_video_decoders(vec![
        VideoDecoderSet::Wrapping(alpha_video_decoders()),
        delegated_test_decoders(create_delegated_test_decoder, false),
    ]);
    let created = create_video_decoder(&codec, &[], VideoDecoderSelection::default(), &WITH_ALPHA).unwrap();
    assert_eq!(
        created.selection,
        VideoDecoderSelection::new(0, wrapped_decoder_index(VideoDecoderSelection::new(1, 0)))
    );
}
