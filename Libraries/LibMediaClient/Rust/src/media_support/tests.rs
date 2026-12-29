/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::{answer_next_request, connections_made, have_no_way_to_reach_the_browser};
use crate::ipc_types::media_server::messages;
use libmedia_rust::codec_parameters::parse_codec_parameters_string;

#[test]
fn what_no_decoder_decides_is_answered_without_a_server() {
    for (r#type, subtype, codecs_parameter, support) in [
        ("video", "unknown", None, MediaSupport::NotSupported),
        ("video", "mp4", None, MediaSupport::Maybe),
        ("video", "webm", None, MediaSupport::Maybe),
        ("video", "mp4", Some("unknown"), MediaSupport::NotSupported),
        ("video", "mp4", Some("avc1.640028, unknown"), MediaSupport::NotSupported),
        ("video", "webm", Some("avc1.640028"), MediaSupport::NotSupported),
        ("video", "webm", Some(""), MediaSupport::NotSupported),
    ] {
        assert_eq!(file_media_support(r#type, subtype, codecs_parameter), support);
    }
    assert!(!can_decode_codecs_parameter(""));
    assert!(!can_decode_codecs_parameter("avc1.640028, unknown"));
    assert_eq!(connections_made(), 0);
}

#[test]
fn what_the_bundled_ffmpeg_decodes_is_answered_without_a_server() {
    assert_eq!(
        file_media_support("video", "webm", Some("vp9, opus")),
        MediaSupport::Probably
    );
    assert_eq!(file_media_support("audio", "wav", Some("1")), MediaSupport::Probably);
    assert!(can_decode_codecs_parameter("vp09.00.10.08, opus"));
    assert_eq!(connections_made(), 0);
}

#[test]
fn a_server_is_asked_about_the_other_codecs() {
    for (codecs_parameter, can_decode, support) in [
        ("avc1.640028, opus", true, MediaSupport::Probably),
        ("avc1, opus", true, MediaSupport::Maybe),
        ("avc1.640028, opus", false, MediaSupport::NotSupported),
    ] {
        Client::acquire().unwrap();
        let query = answer_next_request::<messages::CanDecode>(messages::CanDecodeResponse { can_decode });
        assert_eq!(file_media_support("video", "mp4", Some(codecs_parameter)), support);
        let video_codec = codecs_parameter.split(',').next().unwrap();
        assert_eq!(
            query.join().unwrap().codecs,
            [parse_codec_parameters_string(video_codec).unwrap()]
        );
    }

    let query = answer_next_request::<messages::CanDecode>(messages::CanDecodeResponse { can_decode: true });
    assert!(can_decode_codecs_parameter("avc1.640028, mp4a.40.2"));
    assert_eq!(query.join().unwrap().codecs.len(), 2);
    assert_eq!(connections_made(), 1);
}

#[test]
fn a_codec_that_nobody_can_be_asked_about_is_not_supported() {
    have_no_way_to_reach_the_browser();
    assert_eq!(
        file_media_support("video", "mp4", Some("avc1.640028")),
        MediaSupport::NotSupported
    );
    assert!(!can_decode_codecs_parameter("avc1.640028"));
}
