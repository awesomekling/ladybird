/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::registry::decoder_capabilities;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use libmedia_rust::media_support::{MediaSupportInfo, requirements_of_file};

// The codecs are decodable only if every one of them is, and they play as well as the weakest does.
pub fn combined_decoder_capabilities(codecs: &[ParsedCodec]) -> Option<DecoderCapabilities> {
    let mut combined_capabilities: Option<DecoderCapabilities> = None;
    for codec in codecs {
        let codec_capabilities = decoder_capabilities(codec)?;
        let Some(combined_capabilities) = &mut combined_capabilities else {
            combined_capabilities = Some(codec_capabilities);
            continue;
        };
        combined_capabilities.intersect_with(codec_capabilities);
    }
    combined_capabilities
}

pub fn file_media_support(r#type: &str, subtype: &str, codecs_parameter: Option<&str>) -> MediaSupportInfo {
    let Some(requirements) = requirements_of_file(r#type, subtype, codecs_parameter) else {
        return MediaSupportInfo::default();
    };
    if requirements.codecs.is_empty() {
        return MediaSupportInfo {
            support: requirements.support,
            ..MediaSupportInfo::default()
        };
    }
    let Some(capabilities) = combined_decoder_capabilities(&requirements.codecs) else {
        return MediaSupportInfo::default();
    };
    MediaSupportInfo {
        support: requirements.support,
        capabilities,
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
