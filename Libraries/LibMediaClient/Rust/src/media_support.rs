/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Which media types are supported, for the APIs that must answer on the spot. A MediaServer takes a while to start, so it
// is asked only about what this process does not know by itself.

use crate::client::Client;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::media_support::{MediaSupport, parse_codecs_parameter, requirements_of_file};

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
    let codecs_to_ask_about: Vec<ParsedCodec> = codecs
        .iter()
        .filter(|codec| !bundled_ffmpeg_can_decode(codec))
        .copied()
        .collect();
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
