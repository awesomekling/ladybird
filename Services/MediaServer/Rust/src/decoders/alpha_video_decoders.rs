/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::decoders::registry::{create_video_decoder_at, create_video_decoder_from_sets};
use crate::decoders::separate_alpha_video_decoder::SeparateAlphaVideoDecoder;
use libmedia_rust::codec_parameters::ParsedCodec;
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory, DecoderErrorOr};
use libmedia_rust::video_decoder_registry::{
    VideoDecoderInSet, VideoDecoderPosition, VideoStreamTraits, WrappingVideoDecoderSet,
    first_wrapped_decoder_position, wrapped_decoder_index,
};

// Pairs each decoder that can decode the stream with a second one like it for the alpha, until a pair can be made.
fn create_alpha_video_decoder(
    codec: &ParsedCodec,
    codec_initialization_data: &[u8],
    traits: &VideoStreamTraits,
    first_decoder_index: u32,
    first_wrapped_set_index: i32,
) -> DecoderErrorOr<VideoDecoderInSet> {
    if !traits.has_alpha_coded_beside_pictures {
        return Err(DecoderError::with_description(
            DecoderErrorCategory::NotImplemented,
            "The stream carries no alpha that its decoders need help with",
        ));
    }

    let mut position = first_wrapped_decoder_position(first_decoder_index, first_wrapped_set_index);
    loop {
        let color = create_video_decoder_from_sets(
            codec,
            codec_initialization_data,
            &VideoStreamTraits::default(),
            traits.decoder_order(),
            first_wrapped_set_index,
            position,
        )?;
        let selection = color.selection;
        let alpha_decoder = match create_video_decoder_at(codec, codec_initialization_data, selection) {
            Ok(alpha_decoder) => {
                let decoder = Box::new(SeparateAlphaVideoDecoder::new(color.decoder, alpha_decoder));
                return Ok(VideoDecoderInSet {
                    decoder,
                    index: wrapped_decoder_index(selection),
                });
            }
            Err(alpha_decoder) => alpha_decoder,
        };
        if alpha_decoder.category() != DecoderErrorCategory::NotImplemented {
            return Err(alpha_decoder);
        }
        position = Some(VideoDecoderPosition::after(selection));
    }
}

// Decoders for streams that carry alpha in a form that no single decoder decodes. Each is a decoder of a later set
// with a second one like it that decodes the alpha.
pub fn alpha_video_decoders() -> WrappingVideoDecoderSet {
    WrappingVideoDecoderSet {
        create: create_alpha_video_decoder,
    }
}

#[cfg(all(test, cpp_media_libraries))]
mod tests;
