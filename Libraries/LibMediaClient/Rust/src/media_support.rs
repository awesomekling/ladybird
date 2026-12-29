/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Which media types are supported, for the APIs that must answer on the spot. A MediaServer takes a while to start, so it
// is asked only about what this process does not know by itself.

use crate::client::Client;
use libmedia_rust::codec_id::track_type_from_codec_id;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::codec_parameters::normalize_parsed_codec_for_support_keying;
use libmedia_rust::decoder_capabilities::{DecoderCapabilitiesTable, all_support_keys};
use libmedia_rust::media_support::{MediaSupport, parse_codecs_parameter, requirements_of_file};
use libmedia_rust::track_type::TrackType;
use std::sync::Mutex;

// What the Browser says that the decoders outside of this process can decode. While there is no table, that is not known,
// which is not to say that they can decode nothing.
struct KnownDecoders {
    // Those that every MediaServer hosts by itself, for audio and video.
    of_media_servers: Option<DecoderCapabilitiesTable>,
    // Those that decode video for the MediaServers.
    of_video_decoder_servers: Option<DecoderCapabilitiesTable>,
}

static KNOWN_DECODERS: Mutex<KnownDecoders> = Mutex::new(KnownDecoders {
    of_media_servers: None,
    of_video_decoder_servers: None,
});

// Replaces what was known before. Each is the bytes of a DecoderCapabilitiesTable, or nothing if that is not known.
pub fn set_decoder_capabilities(of_media_servers: Option<&[u8]>, of_video_decoder_servers: Option<&[u8]>) {
    let read = |table: &[u8]| {
        DecoderCapabilitiesTable::from_bytes(table)
            .inspect_err(|error| ak::dbgln!("Could not read what the decoders can decode: {:?}", error))
            .ok()
    };
    let known_decoders = KnownDecoders {
        of_media_servers: of_media_servers.and_then(read),
        of_video_decoder_servers: of_video_decoder_servers.and_then(read),
    };
    *KNOWN_DECODERS.lock().unwrap() = known_decoders;
}

// Whether a MediaServer could decode the codec, or None if only one can tell.
fn known_to_be_decodable(codec: &ParsedCodec) -> Option<bool> {
    if bundled_ffmpeg_can_decode(codec) {
        return Some(true);
    }

    let known_decoders = KNOWN_DECODERS.lock().unwrap();
    let can_decode = |table: &DecoderCapabilitiesTable| table.capabilities(codec).is_some();
    let by_media_server = known_decoders.of_media_servers.as_ref().map(can_decode);
    let by_video_decoder_server = if track_type_from_codec_id(codec.codec_id()) == TrackType::Video {
        known_decoders.of_video_decoder_servers.as_ref().map(can_decode)
    } else {
        Some(false)
    };
    if by_media_server == Some(true) || by_video_decoder_server == Some(true) {
        return Some(true);
    }

    let support_key = normalize_parsed_codec_for_support_keying(codec);
    (by_media_server.is_some()
        && by_video_decoder_server.is_some()
        && all_support_keys().any(|known_key| known_key == support_key))
    .then_some(false)
}

pub fn file_media_support(r#type: &str, subtype: &str, codecs_parameter: Option<&str>) -> MediaSupport {
    match requirements_of_file(r#type, subtype, codecs_parameter) {
        Some(requirements) if can_decode(&requirements.codecs) => requirements.support,
        _ => MediaSupport::NotSupported,
    }
}

// Whether every codec that a codecs parameter lists can be decoded.
pub fn can_decode_codecs_parameter(codecs_parameter: &str) -> bool {
    parse_codecs_parameter(codecs_parameter).is_some_and(|codecs| can_decode(&codecs))
}

fn can_decode(codecs: &[ParsedCodec]) -> bool {
    let mut codecs_to_ask_about = Vec::new();
    for codec in codecs {
        match known_to_be_decodable(codec) {
            Some(true) => {}
            Some(false) => return false,
            None => codecs_to_ask_about.push(*codec),
        }
    }
    if codecs_to_ask_about.is_empty() {
        return true;
    }
    Client::acquire().is_ok_and(|client| client.query_can_decode(codecs_to_ask_about))
}

// The renderer has the same FFmpeg that every MediaServer decodes with, among others.
#[cfg(not(test))]
fn bundled_ffmpeg_can_decode(codec: &ParsedCodec) -> bool {
    libmediadecoders_rust::ffmpeg::bundled_ffmpeg_can_decode(codec)
}

// The unit tests link no FFmpeg.
#[cfg(test)]
fn bundled_ffmpeg_can_decode(codec: &ParsedCodec) -> bool {
    use libmedia_rust::codec_id::CodecID;
    matches!(codec.codec_id(), CodecID::VP9 | CodecID::Opus | CodecID::S16LE)
}

#[cfg(test)]
mod tests;
