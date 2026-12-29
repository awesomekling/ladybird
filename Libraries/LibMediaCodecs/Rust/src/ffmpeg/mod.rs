/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod ffmpeg_audio_decoder;
#[cfg(feature = "audio-encoder")]
pub mod ffmpeg_audio_encoder;
#[cfg(all(feature = "platform-decoders", windows))]
pub mod ffmpeg_d3d12va_video_decoder;
pub mod ffmpeg_decoder_shim;
#[cfg(all(feature = "platform-decoders", any(windows, target_os = "linux")))]
pub mod ffmpeg_hardware_decoder_shim;
#[cfg(all(feature = "platform-decoders", any(windows, target_os = "linux")))]
pub mod ffmpeg_hardware_video_decoder;
pub mod ffmpeg_helpers;
#[cfg(all(feature = "platform-decoders", target_os = "linux"))]
pub mod ffmpeg_vaapi_video_decoder;
pub mod ffmpeg_video_decoder;
#[cfg(all(feature = "platform-decoders", target_os = "linux"))]
pub mod ffmpeg_vulkan_video_decoder;
#[cfg(target_os = "linux")]
pub mod system_ffmpeg_decoders;
pub mod video_frames_awaiting_output;

use ffmpeg_audio_decoder::FFmpegAudioDecoder;
use ffmpeg_video_decoder::FFmpegVideoDecoder;
use libmedia_rust::codec_parameters::ParsedCodec;

// Whether the FFmpeg that every process of the browser comes with can decode the codec. A MediaServer always hosts these
// decoders, so it can decode what this says yes to. The process must have loaded that FFmpeg.
pub fn bundled_ffmpeg_can_decode(codec: &ParsedCodec) -> bool {
    FFmpegAudioDecoder::capabilities(codec).is_some() || FFmpegVideoDecoder::capabilities(codec).is_some()
}

#[cfg(all(test, cpp_media_libraries))]
mod tests {
    use super::bundled_ffmpeg_can_decode;
    use crate::ffi::load_bundled_ffmpeg;
    use libmedia_rust::codec_id::CodecID;
    use libmedia_rust::codec_parameters::{ParsedCodec, parse_codec_parameters_string};

    #[test]
    fn the_bundled_ffmpeg_decodes_the_open_codecs() {
        load_bundled_ffmpeg().unwrap();
        for codec_string in ["vp8", "vp9", "vp09.00.10.08", "av01.0.04M.08", "opus", "vorbis", "flac"] {
            assert!(
                bundled_ffmpeg_can_decode(&parse_codec_parameters_string(codec_string).unwrap()),
                "{codec_string}"
            );
        }
        assert!(!bundled_ffmpeg_can_decode(&ParsedCodec::new(CodecID::Unknown)));
    }
}
