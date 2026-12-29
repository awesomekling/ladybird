/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::codec_parameters::{
    ParsedCodec, all_audio_support_keys, all_video_support_keys, normalize_parsed_codec_for_support_keying,
};
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};
use std::cell::OnceCell;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Encode, Decode)]
#[repr(C)]
pub struct DecoderCapabilities {
    pub smooth: bool,
    pub power_efficient: bool,
}

impl DecoderCapabilities {
    pub fn intersect_with(&mut self, other: DecoderCapabilities) {
        self.smooth &= other.smooth;
        self.power_efficient &= other.power_efficient;
    }
}

pub type DecoderCapabilitiesFunction = fn(&ParsedCodec) -> Option<DecoderCapabilities>;

#[derive(Debug, PartialEq, Eq, Encode, Decode)]
struct SupportedFormat {
    support_key: ParsedCodec,
    capabilities: DecoderCapabilities,
}

// What the decoders that a process hosts can decode, for another process to know without asking. The Browser
// carries it from one to the other as bytes.
#[derive(Debug, PartialEq, Eq)]
pub struct DecoderCapabilitiesTable {
    supported_formats: Vec<SupportedFormat>,
}

impl DecoderCapabilitiesTable {
    // The table has no answer for formats whose keys are not given here.
    pub fn create(
        support_keys: impl IntoIterator<Item = ParsedCodec>,
        capabilities: impl Fn(&ParsedCodec) -> Option<DecoderCapabilities>,
    ) -> Self {
        Self {
            supported_formats: support_keys
                .into_iter()
                .filter_map(|support_key| {
                    Some(SupportedFormat {
                        capabilities: capabilities(&support_key)?,
                        support_key,
                    })
                })
                .collect(),
        }
    }

    pub fn capabilities(&self, codec: &ParsedCodec) -> Option<DecoderCapabilities> {
        let support_key = normalize_parsed_codec_for_support_keying(codec);
        self.supported_formats
            .iter()
            .find(|format| format.support_key == support_key)
            .map(|format| format.capabilities)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, EncodeError> {
        let mut encoder = Encoder::new();
        encoder.encode(&self.supported_formats)?;
        Ok(encoder.finish().0)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        Ok(Self {
            supported_formats: Decoder::new(bytes, []).decode()?,
        })
    }
}

// The keys of every format, for a table that covers audio and video. A codec whose key is not among them is one that such
// a table says nothing about.
pub fn all_support_keys() -> impl Iterator<Item = ParsedCodec> {
    all_video_support_keys().into_iter().chain(all_audio_support_keys())
}

// A codec that decoder registrations are asked about. It is encoded once for all those that take it encoded.
pub struct CodecQuery<'a> {
    codec: &'a ParsedCodec,
    encoded_codec: OnceCell<Vec<u8>>,
}

impl<'a> CodecQuery<'a> {
    pub fn new(codec: &'a ParsedCodec) -> Self {
        Self {
            codec,
            encoded_codec: OnceCell::new(),
        }
    }

    pub fn codec(&self) -> &'a ParsedCodec {
        self.codec
    }

    pub fn encoded_codec(&self, encode: impl FnOnce(&ParsedCodec) -> Vec<u8>) -> &[u8] {
        self.encoded_codec.get_or_init(|| encode(self.codec))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec_id::{ALL_CODEC_IDS, CodecID};
    use crate::codec_parameters::parse_codec_parameters_string;
    use std::cell::Cell;

    #[test]
    fn a_queried_codec_is_encoded_once() {
        let codec = ParsedCodec::new(CodecID::Opus);
        let query = CodecQuery::new(&codec);
        let encode_count = Cell::new(0u32);
        let encode = |_: &ParsedCodec| {
            encode_count.set(encode_count.get().wrapping_add(1));
            vec![1, 2]
        };
        assert_eq!(query.encoded_codec(encode), [1, 2]);
        assert_eq!(query.encoded_codec(encode), [1, 2]);
        assert_eq!(encode_count.get(), 1);
    }

    #[test]
    fn a_table_answers_as_the_decoders_it_was_made_of() {
        let capabilities = |codec: &ParsedCodec| {
            [CodecID::VP9, CodecID::H265, CodecID::Opus]
                .contains(&codec.codec_id())
                .then_some(DecoderCapabilities {
                    smooth: true,
                    power_efficient: codec.codec_id() == CodecID::H265,
                })
        };
        let table = DecoderCapabilitiesTable::create(all_support_keys(), capabilities);
        let table = DecoderCapabilitiesTable::from_bytes(&table.to_bytes().unwrap()).unwrap();
        for codec_id in ALL_CODEC_IDS {
            let codec = ParsedCodec::new(codec_id);
            assert_eq!(table.capabilities(&codec), capabilities(&codec));
        }

        assert!(DecoderCapabilitiesTable::from_bytes(&[]).is_err());
    }

    #[test]
    fn a_table_tells_the_kinds_of_aac_apart() {
        let codec = |codec_string: &str| parse_codec_parameters_string(codec_string).unwrap();
        let low_complexity = codec("mp4a.40.2");
        let table = DecoderCapabilitiesTable::create(all_support_keys(), |codec| {
            (*codec == low_complexity).then(DecoderCapabilities::default)
        });
        assert!(table.capabilities(&low_complexity).is_some());
        for codec_string in ["mp4a.40", "mp4a.40.5", "mp4a.40.95", "mp4a.67"] {
            assert!(table.capabilities(&codec(codec_string)).is_none());
            assert!(all_support_keys().any(|support_key| support_key == codec(codec_string)));
        }
        assert!(all_support_keys().all(|support_key| support_key != codec("mp4a.40.96")));
    }

    #[test]
    fn capabilities_go_as_two_bools() {
        let capabilities = DecoderCapabilities {
            smooth: true,
            power_efficient: false,
        };
        let mut encoder = Encoder::new();
        encoder.encode(&capabilities).unwrap();
        let (bytes, _) = encoder.finish();
        assert_eq!(bytes, [1u8, 0]);
        assert_eq!(
            Decoder::new(&bytes, []).decode::<DecoderCapabilities>(),
            Ok(capabilities)
        );
    }

    #[test]
    fn capabilities_that_are_not_bools_are_refused() {
        assert_eq!(
            Decoder::new(&[2, 0], []).decode::<DecoderCapabilities>(),
            Err(DecodeError::InvalidBoolean(2))
        );
        assert_eq!(
            Decoder::new(&[0, 2], []).decode::<DecoderCapabilities>(),
            Err(DecodeError::InvalidBoolean(2))
        );
        assert_eq!(
            Decoder::new(&[0], []).decode::<DecoderCapabilities>(),
            Err(DecodeError::UnexpectedEnd)
        );
    }
}
