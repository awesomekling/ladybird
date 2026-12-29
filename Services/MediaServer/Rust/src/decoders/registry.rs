/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libaudio_rust::sample_specification::SampleSpecification;
use libmedia_rust::audio_decoder_registry::{AudioDecoderRegistration, CreatedAudioDecoder};
use libmedia_rust::codec_id::track_type_from_codec_id;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::decoder_capabilities::{CodecQuery, DecoderCapabilities};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::decoder_selection::{
    AudioDecoderSelection, MAXIMUM_DECODER_COUNT_IN_SET, MAXIMUM_DECODER_SET_COUNT, VideoDecoderSelection,
};
use libmedia_rust::track_type::TrackType;
use libmedia_rust::video_decoder::VideoDecoder;
use libmedia_rust::video_decoder_registry::{
    CreatedVideoDecoder, DecoderSearch, VideoDecoderInSet, VideoDecoderOrder, VideoDecoderPosition, VideoDecoderSet,
    VideoStreamTraits, create_video_decoder_in_set, video_decoder_set_capabilities,
};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};

static INSTALLED_VIDEO_DECODER_SETS: Mutex<Option<Arc<Vec<VideoDecoderSet>>>> = Mutex::new(None);

fn installed_video_decoder_sets() -> Arc<Vec<VideoDecoderSet>> {
    INSTALLED_VIDEO_DECODER_SETS
        .lock()
        .unwrap()
        .get_or_insert_default()
        .clone()
}

// Each process installs the sets of video decoders it uses, in priority order, before it decodes anything.
pub fn install_video_decoders(sets: Vec<VideoDecoderSet>) {
    assert!(sets.len() <= MAXIMUM_DECODER_SET_COUNT as usize);
    for set in &sets {
        if let VideoDecoderSet::Registrations(registrations) = set {
            assert!(registrations.len() <= MAXIMUM_DECODER_COUNT_IN_SET as usize);
        }
    }
    *INSTALLED_VIDEO_DECODER_SETS.lock().unwrap() = Some(Arc::new(sets));
}

pub fn video_decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    let codec_query = CodecQuery::new(codec);
    installed_video_decoder_sets().iter().find_map(|set| match set {
        VideoDecoderSet::Registrations(registrations) => video_decoder_set_capabilities(registrations, &codec_query),
        VideoDecoderSet::Delegated(delegated) => (delegated.capabilities)(codec),
        VideoDecoderSet::Wrapping(_) => None,
    })
}

// Whether a set that may be left for later in VideoDecoderOrder::HostedFirst would hold up a stream that asked it now.
pub fn delegated_video_decoders_are_starting() -> bool {
    installed_video_decoder_sets().iter().any(|set| match set {
        VideoDecoderSet::Delegated(delegated) => {
            !delegated.keeps_its_priority_for_every_stream && !(delegated.is_ready)()
        }
        VideoDecoderSet::Registrations(_) | VideoDecoderSet::Wrapping(_) => false,
    })
}

pub type VideoDecoderReceiver = Receiver<DecoderErrorOr<CreatedVideoDecoder>>;

// Creates a decoder of the delegated sets that come before the given hosted one, without waiting for the processes that
// host them. The receiver gets the first one that can decode the codec, or the error if there is none. Dropping the
// receiver gives the decoder up. Returns nothing if there are no such sets.
pub fn start_creating_delegated_video_decoder_before(
    hosted: VideoDecoderSelection,
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
) -> Option<VideoDecoderReceiver> {
    let mut delegated_sets = Vec::new();
    for (set_index, set) in installed_video_decoder_sets().iter().enumerate() {
        if set_index as i32 >= hosted.set_index() {
            break;
        }
        if let VideoDecoderSet::Delegated(delegated) = set {
            delegated_sets.push((set_index as i32, *delegated));
        }
    }
    if delegated_sets.is_empty() {
        return None;
    }

    let codec = *codec;
    let codec_initialization_data = codec_initialization_data.to_vec();
    let (sender, receiver) = sync_channel(1);
    std::thread::Builder::new()
        .name("Decoder Creation".to_string())
        .spawn(move || {
            let mut result = Err(DecoderError::with_description(
                DecoderErrorCategory::NotImplemented,
                "No other process can decode the stream",
            ));
            for (set_index, delegated) in delegated_sets {
                result = (delegated.create)(&codec, &codec_initialization_data, 0, DecoderSearch::FromIndexOnward).map(
                    |decoder| CreatedVideoDecoder {
                        decoder: decoder.decoder,
                        selection: VideoDecoderSelection::new(set_index, decoder.index),
                    },
                );
                if result.is_ok() {
                    break;
                }
            }
            // If nobody waits anymore, this drops the decoder.
            let _ = sender.send(result);
        })
        .inspect_err(|error| ak::dbgln!("Could not start a thread to create a video decoder: {}", error))
        .ok()?;
    Some(receiver)
}

// Creates the highest-priority decoder that can decode the codec, or if a selection is given, the first after it.
pub fn create_video_decoder(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    after: VideoDecoderSelection,
    traits: &VideoStreamTraits,
) -> DecoderErrorOr<CreatedVideoDecoder> {
    create_video_decoder_in_order(codec, codec_initialization_data, after, traits, traits.decoder_order())
}

// Likewise, going through the sets in the given order.
pub fn create_video_decoder_in_order(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    after: VideoDecoderSelection,
    traits: &VideoStreamTraits,
    order: VideoDecoderOrder,
) -> DecoderErrorOr<CreatedVideoDecoder> {
    create_video_decoder_from_sets(
        codec,
        codec_initialization_data,
        traits,
        order,
        0,
        after.has_value().then(|| VideoDecoderPosition::after(after)),
    )
}

// The indices of the sets from the given one onward, in the order that they are gone through.
fn set_indices_in_order(sets: &[VideoDecoderSet], order: VideoDecoderOrder, first_set_index: i32) -> Vec<i32> {
    let mut indices: Vec<i32> = (first_set_index..sets.len() as i32).collect();
    if order == VideoDecoderOrder::HostedFirst {
        // NB: The sort is stable, so the hosted sets stay in the order of their priority.
        indices.sort_by_key(|index| match &sets[*index as usize] {
            VideoDecoderSet::Delegated(delegated) => !delegated.keeps_its_priority_for_every_stream,
            VideoDecoderSet::Registrations(_) | VideoDecoderSet::Wrapping(_) => false,
        });
    }
    indices
}

// Creates the first decoder that can decode the codec among the sets from the given one onward, which are gone through in
// the given order. If a position is given, the search goes on from there.
pub fn create_video_decoder_from_sets(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    traits: &VideoStreamTraits,
    order: VideoDecoderOrder,
    first_set_index: i32,
    position: Option<VideoDecoderPosition>,
) -> DecoderErrorOr<CreatedVideoDecoder> {
    if track_type_from_codec_id(codec.codec_id()) != TrackType::Video {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("{} is not a video codec", codec.codec_id()),
        ));
    }

    let sets = installed_video_decoder_sets();
    let codec_query = CodecQuery::new(codec);
    let set_indices = set_indices_in_order(&sets, order, first_set_index);
    let mut first_decoder_index = 0;
    let mut remaining_set_indices = set_indices.as_slice();
    if let Some(position) = position {
        let progress = set_indices.iter().position(|index| *index == position.set_index);
        remaining_set_indices = &set_indices[progress.unwrap()..];
        first_decoder_index = position.first_decoder_index;
    }
    for &set_index in remaining_set_indices {
        let first_decoder_index = std::mem::take(&mut first_decoder_index);
        let decoder_or_error = match &sets[set_index as usize] {
            VideoDecoderSet::Registrations(registrations) => create_video_decoder_in_set(
                registrations,
                &codec_query,
                codec_initialization_data,
                first_decoder_index,
                DecoderSearch::FromIndexOnward,
            ),
            VideoDecoderSet::Delegated(delegated) => (delegated.create)(
                codec,
                codec_initialization_data,
                first_decoder_index,
                DecoderSearch::FromIndexOnward,
            ),
            VideoDecoderSet::Wrapping(wrapping) => (wrapping.create)(
                codec,
                codec_initialization_data,
                traits,
                first_decoder_index,
                set_index.wrapping_add(1),
            ),
        };
        if let Err(error) = &decoder_or_error
            && error.category() == DecoderErrorCategory::NotImplemented
        {
            continue;
        }
        let decoder = decoder_or_error?;
        // A wrapping set's index holds a whole selection.
        assert!(
            decoder.index < MAXIMUM_DECODER_COUNT_IN_SET
                || matches!(sets[set_index as usize], VideoDecoderSet::Wrapping(_))
        );
        return Ok(CreatedVideoDecoder {
            decoder: decoder.decoder,
            selection: VideoDecoderSelection::new(set_index, decoder.index),
        });
    }
    Err(DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!("Could not find a video decoder for codec {}", codec.codec_id()),
    ))
}

// Creates the decoder that a selection names, which must not be a decoder of a wrapping set.
pub fn create_video_decoder_at(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    selection: VideoDecoderSelection,
) -> DecoderErrorOr<Box<dyn VideoDecoder>> {
    let sets = installed_video_decoder_sets();
    assert!(selection.has_value());
    assert!(selection.set_index() < sets.len() as i32);
    let decoder: VideoDecoderInSet = match &sets[selection.set_index() as usize] {
        VideoDecoderSet::Registrations(registrations) => create_video_decoder_in_set(
            registrations,
            &CodecQuery::new(codec),
            codec_initialization_data,
            selection.decoder_index(),
            DecoderSearch::OnlyAtIndex,
        ),
        VideoDecoderSet::Delegated(delegated) => (delegated.create)(
            codec,
            codec_initialization_data,
            selection.decoder_index(),
            DecoderSearch::OnlyAtIndex,
        ),
        VideoDecoderSet::Wrapping(_) => unreachable!(),
    }?;
    assert!(decoder.index == selection.decoder_index());
    Ok(decoder.decoder)
}

static INSTALLED_AUDIO_DECODER_SETS: Mutex<Option<Arc<Vec<&'static [AudioDecoderRegistration]>>>> = Mutex::new(None);

fn installed_audio_decoder_sets() -> Arc<Vec<&'static [AudioDecoderRegistration]>> {
    INSTALLED_AUDIO_DECODER_SETS
        .lock()
        .unwrap()
        .get_or_insert_default()
        .clone()
}

// Each process installs the sets of audio decoders it hosts, in priority order, before it decodes anything.
pub fn install_audio_decoders(sets: Vec<&'static [AudioDecoderRegistration]>) {
    assert!(sets.len() <= MAXIMUM_DECODER_SET_COUNT as usize);
    for set in &sets {
        assert!(set.len() <= MAXIMUM_DECODER_COUNT_IN_SET as usize);
    }
    *INSTALLED_AUDIO_DECODER_SETS.lock().unwrap() = Some(Arc::new(sets));
}

pub fn audio_decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    let codec_query = CodecQuery::new(codec);
    installed_audio_decoder_sets()
        .iter()
        .flat_map(|set| set.iter())
        .find_map(|registration| registration.capabilities(&codec_query))
}

// Creates the highest-priority decoder that can decode the codec, or if a selection is given, the first after it.
pub fn create_audio_decoder(
    codec: &ParsedCodec,
    sample_specification: &SampleSpecification,
    codec_initialization_data: &[u8],
    after: AudioDecoderSelection,
) -> DecoderErrorOr<CreatedAudioDecoder> {
    if track_type_from_codec_id(codec.codec_id()) != TrackType::Audio {
        return Err(DecoderError::format(
            DecoderErrorCategory::NotImplemented,
            format_args!("{} is not an audio codec", codec.codec_id()),
        ));
    }

    let sets = installed_audio_decoder_sets();
    let codec_query = CodecQuery::new(codec);
    let mut set_index: i32 = 0;
    let mut first_decoder_index: u32 = 0;
    if after.has_value() {
        set_index = after.set_index();
        first_decoder_index = after.decoder_index().wrapping_add(1);
    }

    while set_index < sets.len() as i32 {
        let set = sets[set_index as usize];
        let mut decoder_index = first_decoder_index;
        while (decoder_index as usize) < set.len() {
            let registration = &set[decoder_index as usize];
            if registration.capabilities(&codec_query).is_none() {
                decoder_index = decoder_index.wrapping_add(1);
                continue;
            }
            let decoder_or_error =
                registration.create(codec.codec_id(), sample_specification, codec_initialization_data);
            if let Err(error) = &decoder_or_error
                && error.category() == DecoderErrorCategory::NotImplemented
            {
                decoder_index = decoder_index.wrapping_add(1);
                continue;
            }
            return Ok(CreatedAudioDecoder {
                decoder: decoder_or_error?,
                selection: AudioDecoderSelection::new(set_index, decoder_index),
            });
        }
        set_index = set_index.wrapping_add(1);
        first_decoder_index = 0;
    }
    Err(DecoderError::format(
        DecoderErrorCategory::NotImplemented,
        format_args!("Could not find an audio decoder for codec {}", codec.codec_id()),
    ))
}

// Asks the installed decoders for the codec's track type.
pub fn decoder_capabilities(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    match track_type_from_codec_id(codec.codec_id()) {
        TrackType::Audio => audio_decoder_capabilities(codec),
        TrackType::Video => video_decoder_capabilities(codec),
        TrackType::Subtitles | TrackType::Unknown => None,
    }
}

// As decoder_capabilities(), but without the decoders that another process hosts.
pub fn capabilities_of_hosted_decoders(codec: &ParsedCodec) -> Option<DecoderCapabilities> {
    if track_type_from_codec_id(codec.codec_id()) != TrackType::Video {
        return decoder_capabilities(codec);
    }
    let codec_query = CodecQuery::new(codec);
    installed_video_decoder_sets().iter().find_map(|set| match set {
        VideoDecoderSet::Registrations(registrations) => video_decoder_set_capabilities(registrations, &codec_query),
        VideoDecoderSet::Delegated(_) | VideoDecoderSet::Wrapping(_) => None,
    })
}

// Whether any decoder can decode the codec. What another process hosts matters only if this one has no decoder for it, and
// it can take a graphics driver's startup to find out.
pub fn can_decode(codec: &ParsedCodec) -> bool {
    capabilities_of_hosted_decoders(codec).is_some() || decoder_capabilities(codec).is_some()
}

#[cfg(test)]
pub(crate) mod tests;
