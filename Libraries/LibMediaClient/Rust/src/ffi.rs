/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The C ABI of the client, for LibWeb.

#![allow(unsafe_code)]
#![allow(clippy::missing_safety_doc)]

use crate::client::Client;
use crate::live_audio_feed::LiveAudioFeed;
use crate::remote_live_audio_source::RemoteLiveAudioSource;
use ak::shared_memory_value::{DurationRepresentation, SharedMemoryCodec};
use ak::time::Duration;
use ak::time::MonotonicTime;
use core::ffi::c_void;
use libaudio_rust::sample_specification::SampleSpecification;
use libipc_rust::wire::Decoder;
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::container_id::{ContainerMimeType, container_mime_type_from_mime_type};
use libmedia_rust::decoder_error::{DecoderError, DecoderErrorCategory};
use libmedia_rust::demuxer_registry::is_supported_file_container;
use libmedia_rust::frame_flags::FrameFlags;
use libmediadecoders_rust::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use libmediadecoders_rust::ffmpeg::ffmpeg_decoder_shim::FFmpegLibrary;
use std::rc::Rc;
use std::sync::Arc;

// A Media::DecoderError, lent for a call.
#[repr(C)]
pub struct FfiDecoderError<'a> {
    pub category: DecoderErrorCategory,
    pub description: ak::Span<'a, u8>,
}

impl<'a> FfiDecoderError<'a> {
    fn lend(error: &'a DecoderError) -> Self {
        Self {
            category: error.category(),
            description: ak::Span::new(error.description().as_bytes()),
        }
    }
}

// What C++ hands a callback that it keeps state for: the state, how to call it, and how to destroy it once Rust lets go
// of the callback.
struct CppCallbackContext {
    context: *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
}

impl CppCallbackContext {
    // A closure that calls this takes the whole context, and so destroys it only when the closure is dropped.
    fn get(&self) -> *mut c_void {
        self.context
    }
}

impl Drop for CppCallbackContext {
    fn drop(&mut self) {
        // SAFETY: C++ handed over the context, which only this destroys.
        unsafe { (self.destroy)(self.context) };
    }
}

unsafe fn adopt_rc<T>(pointer: *const T) -> Rc<T> {
    // SAFETY: The caller hands over one strong reference that Rc::into_raw() made.
    unsafe { Rc::from_raw(pointer) }
}

unsafe fn borrow_rc<T>(pointer: *const T) -> Rc<T> {
    // SAFETY: The caller holds a strong reference that Rc::into_raw() made, of which this makes one more.
    unsafe {
        Rc::increment_strong_count(pointer);
        Rc::from_raw(pointer)
    }
}

// One reference to the client of this thread, or null with the reason given to write_error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_acquire(
    error_sink: *mut c_void,
    write_error: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
) -> *const Client {
    match Client::acquire() {
        Ok(client) => Rc::into_raw(client),
        Err(error) => {
            // SAFETY: C++ copies the bytes.
            unsafe { write_error(error_sink, ak::Span::new(error.as_bytes())) };
            std::ptr::null()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_release(client: *const Client) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { adopt_rc(client) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_did_server_start(client: &Client) -> bool {
    client.did_server_start()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_shutdown(client: *const Client) {
    // SAFETY: The caller holds a reference to the client.
    let client = unsafe { borrow_rc(client) };
    client.shutdown();
}

fn container_mime_type_of(r#type: ak::Span<'_, u8>, subtype: ak::Span<'_, u8>) -> Option<ContainerMimeType> {
    container_mime_type_from_mime_type(
        std::str::from_utf8(r#type.as_slice()).ok()?,
        std::str::from_utf8(subtype.as_slice()).ok()?,
    )
}

fn codec_id_of(codec_id: u8) -> Option<CodecID> {
    Decoder::new(&[codec_id], []).decode::<CodecID>().ok()
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_is_supported_file_container(
    r#type: ak::Span<'_, u8>,
    subtype: ak::Span<'_, u8>,
) -> bool {
    container_mime_type_of(r#type, subtype).is_some_and(is_supported_file_container)
}

// C++ copies the error during the call.
type ReceiveDecoderError = unsafe extern "C" fn(*mut c_void, FfiDecoderError<'_>);

// Decodes with the bundled FFmpeg. Returns null after calling receive_error() when the decoder cannot be created.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_decoder_create(
    codec_id: u8,
    sample_specification: &SampleSpecification,
    codec_initialization_data: ak::Span<'_, u8>,
    error_sink: *mut c_void,
    receive_error: ReceiveDecoderError,
) -> *mut FFmpegAudioDecoder {
    let codec_id = codec_id_of(codec_id).unwrap();
    match FFmpegAudioDecoder::try_create_with_library(
        FFmpegLibrary::bundled(),
        codec_id,
        sample_specification,
        codec_initialization_data.as_slice(),
    ) {
        Ok(decoder) => Box::into_raw(Box::new(decoder)),
        Err(error) => {
            // SAFETY: C++ passed the sink with the function that receives the error.
            unsafe { receive_error(error_sink, FfiDecoderError::lend(&error)) };
            std::ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_decoder_destroy(decoder: *mut FFmpegAudioDecoder) {
    // SAFETY: The caller gives up the decoder that media_client_audio_decoder_create() made.
    drop(unsafe { Box::from_raw(decoder) });
}

// Decodes a key frame presented and decoded at the timestamp. Returns false after calling receive_error() on failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_decoder_receive_coded_data(
    decoder: &mut FFmpegAudioDecoder,
    timestamp: DurationRepresentation,
    data: ak::Span<'_, u8>,
    error_sink: *mut c_void,
    receive_error: ReceiveDecoderError,
) -> bool {
    let timestamp = Duration::from_shared_memory_representation(timestamp).unwrap_or_default();
    let coded_frame = CodedFrame::new(
        decoder.codec_id(),
        timestamp,
        timestamp,
        Duration::zero(),
        FrameFlags::Keyframe,
        Box::from(data.as_slice()),
        None,
    );
    let Err(error) = decoder.receive_coded_data(&coded_frame) else {
        return true;
    };
    // SAFETY: C++ passed the sink with the function that receives the error.
    unsafe { receive_error(error_sink, FfiDecoderError::lend(&error)) };
    false
}

// Returns false after calling receive_error() on failure. The block must be value-initialized.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_audio_decoder_write_next_block(
    decoder: &mut FFmpegAudioDecoder,
    block: &mut AudioBlock,
    error_sink: *mut c_void,
    receive_error: ReceiveDecoderError,
) -> bool {
    let Err(error) = decoder.write_next_block(block) else {
        return true;
    };
    // SAFETY: C++ passed the sink with the function that receives the error.
    unsafe { receive_error(error_sink, FfiDecoderError::lend(&error)) };
    false
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_forget_client_of_this_thread() {
    Client::forget_client_of_this_thread();
}

// Null if there is no channel for the samples of the source.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_audio_source_create(
    client: *const Client,
    context: *mut c_void,
    on_connection_lost: unsafe extern "C" fn(*mut c_void),
    destroy: unsafe extern "C" fn(*mut c_void),
) -> *const RemoteLiveAudioSource {
    let callback = CppCallbackContext { context, destroy };
    // SAFETY: C++ holds a reference to the client.
    let client = unsafe { borrow_rc(client) };
    let source = RemoteLiveAudioSource::create(
        client,
        Box::new(move || {
            // SAFETY: The callback owns its context.
            unsafe { on_connection_lost(callback.get()) };
        }),
    );
    match source {
        Ok(source) => Rc::into_raw(source),
        Err(error) => {
            ak::warnln!("Unable to create the feed of a live audio source: {error}");
            std::ptr::null()
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_audio_source_destroy(source: *const RemoteLiveAudioSource) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { adopt_rc(source) });
}

// One reference to the feed, which any thread may use and let go of.
#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_audio_source_acquire_feed(source: &RemoteLiveAudioSource) -> *const LiveAudioFeed {
    Arc::into_raw(source.feed.clone())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn media_client_live_audio_feed_release(feed: *const LiveAudioFeed) {
    // SAFETY: The caller gives up its reference.
    drop(unsafe { Arc::from_raw(feed) });
}

#[unsafe(no_mangle)]
pub extern "C" fn media_client_live_audio_feed_add_samples(
    feed: &LiveAudioFeed,
    captured_at_in_nanoseconds: i64,
    start_time_ns: i64,
    sample_rate: u32,
    channel_count: u8,
    interleaved_samples: ak::Span<'_, u8>,
) {
    feed.add_samples(
        MonotonicTime::from_nanoseconds(captured_at_in_nanoseconds),
        start_time_ns,
        sample_rate,
        channel_count,
        interleaved_samples.as_slice(),
    );
}
