/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use ak::time::Duration;
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libjs_rust::api::{Trace, Utf16View};
use libmedia_rust::audio_block::AudioBlock;
use libmediadecoders_rust::ffmpeg::ffmpeg_audio_converter::{AudioConverter, FFmpegAudioConverter};
use libweb_webaudio::rendering::audio_frame_ring::AudioFrameRing;
use libweb_webaudio::rendering::media_stream_source_render_node::create_media_stream_source_render_node;

use super::audio_context::AudioContext;
use super::audio_node::{AnyAudioNode, AudioNode, AudioNodeDefaultOptions, AudioNodeOptions};
use super::base_audio_context::{AnyBaseAudioContext, BaseAudioContext};
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::media_capture::media_stream::MediaStream;
use crate::media_capture::media_stream_track::{AnyMediaStreamTrack, MediaStreamTrackKind};
use crate::media_capture::track_audio::{AudioFrameSink, AudioFrames};

// https://webaudio.github.io/web-audio-api/#MediaStreamAudioSourceNode
#[derive(Trace)]
#[repr(C)]
pub(crate) struct MediaStreamAudioSourceNode {
    node: AudioNode,

    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiosourcenode-mediastream
    media_stream: Ref<MediaStream>,

    // [[input track]]: the first audio track of the input stream, ordered by track id.
    input_track: libjs_rust::api::GcRefCell<Option<AnyMediaStreamTrack>>,

    // Carries the track's audio from the producing thread to the ring of the render node. It is registered on the input
    // track, and never references this GC node. None once this is detached, or if the audio can't be converted.
    #[gc(untraced)]
    sink: Cell<Option<Arc<AudioFrameSink>>>,
}

inherits!(MediaStreamAudioSourceNode, AudioNode, node);

impl Wrappable for MediaStreamAudioSourceNode {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.node.cpp_parent()
    }

    const FINALIZES: bool = true;

    fn finalize(node: Ref<Self>) {
        node.node.finalize_node();

        // NB: Finalizers run before any dead cell is destroyed, so detaching from the input track
        //     is safe even when the track is collected in the same garbage collection cycle.
        if let Some(track) = &*node.input_track.borrow()
            && let Some(sink) = node.sink.take()
        {
            track.audio_fanout().remove_sink(&sink);
        }
    }
}

pub(crate) struct MediaStreamAudioSourceOptions {
    pub media_stream: Ref<MediaStream>,
}

/// Brings the frames of a track to the format of the render node, and puts them in its ring.
// NB: This never references the GC-managed source node.
struct RingFeeder {
    ring: Arc<AudioFrameRing>,
    channel_map: ChannelMap,
    converter: FFmpegAudioConverter,
    frames_received: u64,
    input: Box<AudioBlock>,
    converted: Box<AudioBlock>,
    interleaved_samples: Vec<f32>,
}

impl RingFeeder {
    /// Returns None if the audio can't be converted.
    fn new(ring: Arc<AudioFrameRing>, sample_rate: u32) -> Option<Self> {
        let channel_map = if ring.channel_count() == 1 {
            ChannelMap::mono()
        } else {
            ChannelMap::stereo()
        };
        let mut converter = FFmpegAudioConverter::try_create().ok()?;
        converter
            .set_output_sample_specification(SampleSpecification::new(sample_rate, channel_map))
            .ok()?;
        Some(Self {
            ring,
            channel_map,
            converter,
            frames_received: 0,
            input: Box::default(),
            converted: Box::default(),
            interleaved_samples: Vec::new(),
        })
    }

    fn take(&mut self, frames: &AudioFrames<'_>) {
        if frames.sample_rate == 0 {
            return;
        }
        let Ok(first_frame_index) = i64::try_from(self.frames_received) else {
            return;
        };
        self.frames_received += frames.frame_count() as u64;
        self.input.initialize_at_media_time(
            SampleSpecification::new(frames.sample_rate, self.channel_map),
            Duration::from_time_units(first_frame_index, 1, frames.sample_rate),
            frames.frame_count(),
        );
        let input_channels = usize::from(frames.channel_count);
        for (channel, output) in self.input.all_channel_data_mut().enumerate() {
            let input_channel = if channel < input_channels { channel } else { 0 };
            for (output, frame) in output
                .iter_mut()
                .zip(frames.interleaved_samples.chunks_exact(input_channels))
            {
                *output = frame[input_channel];
            }
        }
        if self.converter.push_block(&self.input).is_err() {
            return;
        }
        while self.converter.retrieve_block(&mut self.converted).is_ok() && !self.converted.is_empty() {
            self.interleaved_samples.resize(self.converted.sample_count(), 0.);
            self.converted.copy_to_interleaved(&mut self.interleaved_samples, 0);
            // NB: A block that does not fit is dropped as a whole.
            if self.converted.frame_count() <= self.ring.frames_free() {
                self.ring.try_push(&self.interleaved_samples);
            }
        }
    }
}

impl MediaStreamAudioSourceNode {
    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiosourcenode-mediastreamaudiosourcenode
    pub(crate) fn create(
        cx: &BrandedCallContext<'_>,
        context: Ref<AudioContext>,
        options: &MediaStreamAudioSourceOptions,
    ) -> WebIdlResult<Ref<Self>> {
        // 1. If the mediaStream member of options does not reference a MediaStream that has at least one MediaStreamTrack
        //    whose kind attribute has the value "audio", throw an InvalidStateError and abort these steps. Else, let this
        //    stream be inputStream.
        let input_stream = options.media_stream;
        let audio_tracks = input_stream.tracks_of_kind(cx.vm(), Some(MediaStreamTrackKind::Audio));
        if audio_tracks.is_empty() {
            return Err(Exception::dom("InvalidStateError", "MediaStream has no audio tracks"));
        }

        // 2. Let tracks be the list of all MediaStreamTracks of inputStream that have a kind of "audio".
        // 3. Sort the elements in tracks based on their id attribute using an ordering on sequences of code unit values.
        audio_tracks.values_mut().sort_unstable_by(|a, b| {
            Utf16View::of_string(a.id_value())
                .code_units()
                .cmp(Utf16View::of_string(b.id_value()).code_units())
        });

        // 4. Initialize the AudioNode this, with context and options as arguments.
        let node = allocate(cx.vm(), |defer_gc| Self {
            node: AudioNode::new(defer_gc, AnyBaseAudioContext::AudioContext(context), 2),
            media_stream: input_stream,
            input_track: libjs_rust::api::GcRefCell::new(None),
            sink: Cell::new(None),
        });
        node.node.set_this(AnyAudioNode::MediaStreamAudioSourceNode(node));

        // https://webaudio.github.io/web-audio-api/#MediaStreamAudioSourceNode
        node.node.initialize_audio_node_options(
            cx,
            &AudioNodeOptions::default(),
            &AudioNodeDefaultOptions::default(),
        )?;

        // 5. Set an internal slot [[input track]] on this MediaStreamAudioSourceNode to be the first element of tracks.
        //    This is the track used as the input audio for this MediaStreamAudioSourceNode.
        *node.input_track.borrow_mut(cx.vm()) = audio_tracks.get(0);
        let track = audio_tracks.get(0).expect("there is an audio track");
        let channel_count = if track.channel_count() == Some(1) { 1 } else { 2 };
        const RING_CAPACITY_IN_FRAMES: usize = 3 * 960;
        let ring = Arc::new(AudioFrameRing::new(RING_CAPACITY_IN_FRAMES, channel_count as usize));
        node.node
            .queue_render_node_creation(create_media_stream_source_render_node(
                node.node.node_id(),
                BaseAudioContext::RENDER_QUANTUM_SIZE as usize,
                Arc::clone(&ring),
            ));
        if let Some(mut feeder) = RingFeeder::new(ring, context.sample_rate_value() as u32) {
            let sink = track.audio_fanout().add_sink(move |frames| feeder.take(frames));
            node.sink.set(Some(sink));
        }
        context.add_media_stream_source(cx.vm(), node);
        Ok(node)
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        context: Ref<AudioContext>,
        options: MediaStreamAudioSourceOptions,
    ) -> WebIdlResult<Ref<Self>> {
        Self::create(cx, context, &options)
    }

    pub(crate) fn has_live_input_track(&self) -> bool {
        self.input_track.borrow().as_ref().is_some_and(|track| track.is_live())
    }

    // https://webaudio.github.io/web-audio-api/#dom-mediastreamaudiosourcenode-mediastream
    pub(crate) fn media_stream(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<MediaStream>> {
        Ok(self.media_stream)
    }
}
