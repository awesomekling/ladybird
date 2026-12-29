/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::connection::scripted_peer::{answer_next_request, connections_made, have_no_way_to_reach_the_browser};
use crate::ipc_types::media_server::messages;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::codec_parameters::{all_video_support_keys, parse_codec_parameters_string};
use libmedia_rust::decoder_capabilities::DecoderCapabilities;
use std::sync::MutexGuard;

static KNOWN_DECODERS_TEST_MUTEX: Mutex<()> = Mutex::new(());

// What is known belongs to the process, so the tests that depend on it run one at a time, and start out knowing nothing.
fn lock_known_decoders_for_test() -> MutexGuard<'static, ()> {
    let guard = KNOWN_DECODERS_TEST_MUTEX
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    set_decoder_capabilities(None, None);
    guard
}

fn table_of_media_servers(codec_ids: &[CodecID]) -> Vec<u8> {
    DecoderCapabilitiesTable::create(all_support_keys(), |codec| {
        codec_ids.contains(&codec.codec_id()).then(DecoderCapabilities::default)
    })
    .to_bytes()
    .unwrap()
}

fn table_of_video_decoder_servers(codec_ids: &[CodecID]) -> Vec<u8> {
    DecoderCapabilitiesTable::create(all_video_support_keys(), |codec| {
        codec_ids.contains(&codec.codec_id()).then(DecoderCapabilities::default)
    })
    .to_bytes()
    .unwrap()
}

fn assert_that_a_server_is_asked(codecs_parameter: &str) {
    Client::acquire().unwrap();
    let query = answer_next_request::<messages::CanDecode>(messages::CanDecodeResponse { can_decode: true });
    assert!(can_decode_codecs_parameter(codecs_parameter));
    query.join().unwrap();
}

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
    let _guard = lock_known_decoders_for_test();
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
    let _guard = lock_known_decoders_for_test();
    have_no_way_to_reach_the_browser();
    assert_eq!(
        file_media_support("video", "mp4", Some("avc1.640028")),
        MediaSupport::NotSupported
    );
    assert!(!can_decode_codecs_parameter("avc1.640028"));
}

#[test]
fn what_the_browser_says_of_the_decoders_is_answered_without_a_server() {
    let _guard = lock_known_decoders_for_test();
    set_decoder_capabilities(
        Some(&table_of_media_servers(&[CodecID::AAC])),
        Some(&table_of_video_decoder_servers(&[CodecID::H264])),
    );
    assert_eq!(
        file_media_support("video", "mp4", Some("avc1.640028, mp4a.40.2")),
        MediaSupport::Probably
    );
    assert!(can_decode_codecs_parameter("avc1.640028, mp4a.40.2"));
    // Neither kind of server can decode these.
    assert!(!can_decode_codecs_parameter("hvc1.1.6.L93.B0"));
    assert!(!can_decode_codecs_parameter("mp3"));
    assert_eq!(connections_made(), 0);
}

#[test]
fn a_no_needs_to_be_known_of_every_decoder() {
    let _guard = lock_known_decoders_for_test();
    let nothing_of_media_servers = table_of_media_servers(&[]);
    let nothing_of_video_decoder_servers = table_of_video_decoder_servers(&[]);

    set_decoder_capabilities(Some(&nothing_of_media_servers), None);
    assert!(!can_decode_codecs_parameter("mp4a.40.2"));
    assert_eq!(connections_made(), 0);
    assert_that_a_server_is_asked("avc1.640028");

    set_decoder_capabilities(None, Some(&nothing_of_video_decoder_servers));
    assert_that_a_server_is_asked("avc1.640028");
    assert_that_a_server_is_asked("mp4a.40.2");

    // A codec that a table has no answer for.
    set_decoder_capabilities(Some(&nothing_of_media_servers), Some(&nothing_of_video_decoder_servers));
    assert!(!can_decode_codecs_parameter("avc1.640028"));
    assert_that_a_server_is_asked("mp4a.40.96");
}

#[test]
fn a_server_is_asked_again_once_the_decoders_are_no_longer_known() {
    let _guard = lock_known_decoders_for_test();
    set_decoder_capabilities(None, Some(&table_of_video_decoder_servers(&[CodecID::H264])));
    assert!(can_decode_codecs_parameter("avc1.640028"));
    assert_eq!(connections_made(), 0);

    set_decoder_capabilities(None, None);
    assert_that_a_server_is_asked("avc1.640028");

    // Bytes that are no table say nothing.
    set_decoder_capabilities(Some(&[1]), Some(&[1]));
    assert_that_a_server_is_asked("avc1.640028");
}
