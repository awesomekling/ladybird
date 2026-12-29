/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_id::CodecID;
use crate::codec_parameters::{ParsedCodec, parse_codec_parameters_string};
use crate::codecs::aac;
use crate::container_id::{ContainerID, ContainerMimeType, container_mime_type_from_mime_type};
use crate::decoder_capabilities::DecoderCapabilities;
use crate::demuxer_registry::{is_codec_supported_in_file_container, is_supported_file_container};
use ak::character_types::is_ascii_space;
use ak::parse_ascii_digits;
use libipc_rust::wire::{Decode, Encode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Encode, Decode)]
#[repr(u8)]
pub enum MediaSupport {
    NotSupported,
    Maybe,
    Probably,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct MediaSupportInfo {
    pub support: MediaSupport,
    pub capabilities: DecoderCapabilities,
}

impl Default for MediaSupportInfo {
    fn default() -> Self {
        Self {
            support: MediaSupport::NotSupported,
            capabilities: DecoderCapabilities::default(),
        }
    }
}

// A WAVE container's codecs parameter is a format tag in hexadecimal rather than an RFC 6381 string, specifying the
// PCM format.
pub fn wave_codec_from_codec_parameter(codec_parameter: &str) -> Option<CodecID> {
    let format_tag = parse_ascii_digits::<u16>(codec_parameter.as_bytes(), 16)?;

    match format_tag {
        0x0001 => Some(CodecID::S16LE),
        0x0003 => Some(CodecID::F32LE),
        0x0006 => Some(CodecID::ALaw),
        0x0007 => Some(CodecID::MuLaw),
        _ => None,
    }
}

// A container whose MIME type names its only codec needs no codecs parameter to be identified.
pub fn codec_implied_by_file_container(mime_type: ContainerMimeType) -> Option<ParsedCodec> {
    match mime_type.container_id {
        ContainerID::AAC => {
            // The audio/aac registration covers AAC up to the HE-AAC v2 profile.
            Some(ParsedCodec::from_aac(aac::Parameters {
                object_type_indication: aac::MPEG4_AUDIO_OBJECT_TYPE_INDICATION,
                audio_object_type: Some(aac::PARAMETRIC_STEREO_AUDIO_OBJECT_TYPE),
            }))
        }
        ContainerID::FLAC => Some(ParsedCodec::new(CodecID::FLAC)),
        ContainerID::MPEGAudio
        | ContainerID::ISOBMFF
        | ContainerID::Matroska
        | ContainerID::Ogg
        | ContainerID::WAV
        | ContainerID::WebM => None,
    }
}

// The codecs that a codecs parameter lists, or none if any of them is not one we know.
pub fn parse_codecs_parameter(codecs_parameter: &str) -> Option<Vec<ParsedCodec>> {
    codecs_parameter
        .split(',')
        .map(|codec_string| parse_codec_parameters_string(trim_whitespace(codec_string)))
        .collect()
}

fn trim_whitespace(string: &str) -> &str {
    string.trim_matches(|character: char| is_ascii_space(character))
}

// What can be said of a media type without knowing the decoders.
#[derive(Debug, PartialEq, Eq)]
pub struct MediaTypeRequirements {
    // How well the type is supported if each of the codecs can be decoded. It is not supported otherwise.
    pub support: MediaSupport,
    pub codecs: Vec<ParsedCodec>,
}

// None if a file of the type is not supported, whatever can be decoded.
pub fn requirements_of_file(
    r#type: &str,
    subtype: &str,
    codecs_parameter: Option<&str>,
) -> Option<MediaTypeRequirements> {
    let container = container_mime_type_from_mime_type(r#type, subtype)
        .filter(|container| is_supported_file_container(*container))?;

    // https://html.spec.whatwg.org/multipage/media.html#dom-navigator-canplaytype
    // "Generally, a user agent should never return "probably" for a type that allows the codecs parameter if that
    //  parameter is not present."
    let implied_codec = codec_implied_by_file_container(container);
    let Some(codecs_parameter) = codecs_parameter else {
        return Some(match implied_codec {
            Some(implied_codec) => MediaTypeRequirements {
                support: MediaSupport::Probably,
                codecs: vec![implied_codec],
            },
            None => MediaTypeRequirements {
                support: MediaSupport::Maybe,
                codecs: Vec::new(),
            },
        });
    };
    if implied_codec.is_some() {
        return None;
    }

    if container.container_id == ContainerID::WAV {
        // A WAVE file has one codec, so a list of them is no format tag.
        let codec_id = wave_codec_from_codec_parameter(trim_whitespace(codecs_parameter))?;
        return Some(MediaTypeRequirements {
            support: MediaSupport::Probably,
            codecs: vec![ParsedCodec::new(codec_id)],
        });
    }

    let codecs = parse_codecs_parameter(codecs_parameter)?;
    if !codecs
        .iter()
        .all(|codec| is_codec_supported_in_file_container(container, codec.codec_id()))
    {
        return None;
    }
    let support = if codecs.iter().all(ParsedCodec::is_fully_specified) {
        MediaSupport::Probably
    } else {
        MediaSupport::Maybe
    };
    Some(MediaTypeRequirements { support, codecs })
}

#[cfg(test)]
mod tests;
