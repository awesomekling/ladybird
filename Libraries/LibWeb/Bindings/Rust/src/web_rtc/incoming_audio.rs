/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The audio that RTCRtpReceivers receive, on its way from the WebRTC helper to their tracks.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, mpsc};

use ak::thread_qos::{ThreadQoS, set_current_thread_qos};
use ak::time::{Duration, MonotonicTime};
use libaudio_rust::channel_map::ChannelMap;
use libaudio_rust::sample_specification::SampleSpecification;
use libipc_rust::wire::Misbehavior;
use libipc_rust::{ChannelEnd, DispatchStatus, DispatcherSlot};
use libmedia_rust::audio_block::AudioBlock;
use libmedia_rust::audio_decoder::AudioDecoder;
use libmedia_rust::codec_id::CodecID;
use libmedia_rust::coded_frame::CodedFrame;
use libmedia_rust::frame_flags::FrameFlags;
use libmediadecoders_rust::ffmpeg::ffmpeg_audio_decoder::FFmpegAudioDecoder;
use libwebrtcclient_rust::received_audio_reader::{self, messages::PacketReceived};
use libwebrtcclient_rust::received_audio_writer;

use super::frame_source_log::{FrameSourceLog, FrameSources};
use super::received_media_timing::ReceivedMediaTiming;
use super::rtc_encoded_audio_frame::RTCEncodedAudioFramePacket;
use super::transformed_audio::{AudioDestination, Route, TransformedAudioSink};
use crate::media_capture::track_audio::{AudioFrameFanout, AudioFrames};

/// Takes the audio of a receiver to its track.
pub(super) type IncomingAudio = TransformedAudioSink<DecodeForTrack>;

pub(super) struct DecodeForTrack {
    track: Arc<AudioFrameFanout>,
    source_log: Arc<FrameSourceLog>,
    /// The sources of the receiver, by the ID that the helper knows each by.
    sources: HashMap<u64, Source>,
    block: Box<AudioBlock>,
    interleaved_samples: Vec<f32>,
}

#[derive(Default)]
struct Source {
    ssrc: u32,
    decoder: Option<Decoder>,
}

struct Decoder {
    codec: CodecID,
    decoder: Box<dyn AudioDecoder>,
    timing: ReceivedMediaTiming,
}

impl IncomingAudio {
    pub(super) fn create(track: Arc<AudioFrameFanout>, source_log: Arc<FrameSourceLog>) -> Arc<Self> {
        let destination = DecodeForTrack {
            track,
            source_log,
            sources: HashMap::new(),
            block: Box::default(),
            interleaved_samples: Vec::new(),
        };
        Self::new(Route::Direct, destination)
    }

    fn receive_packet(&self, message: PacketReceived) {
        let routed = &mut *self.lock();
        let incoming = &mut routed.destination;
        let Some(source) = incoming.sources.get_mut(&message.receiver_id) else {
            return;
        };
        if matches!(routed.route, Route::Nowhere) {
            return;
        }
        source.ssrc = message.ssrc;
        incoming.source_log.received_frame(FrameSources {
            ssrc: message.ssrc,
            rtp_timestamp: message.rtp_timestamp,
            csrcs: message.csrcs,
            audio_level: message.audio_level,
            csrc_levels: message.csrc_levels,
        });
        let packet = RTCEncodedAudioFramePacket {
            ssrc: message.ssrc,
            payload_type: message.payload_type,
            rtp_timestamp: message.rtp_timestamp,
            sequence_number: message.sequence_number,
        };
        routed.pass_on(&packet, &message.payload);
    }
}

impl AudioDestination for DecodeForTrack {
    fn deliver(&mut self, packet: &RTCEncodedAudioFramePacket, payload: &[u8]) {
        // RFC 3551, 6: PCMU and PCMA have the static payload types 0 and 8, and are sampled at 8000 Hz in one channel.
        //     Opus, the only other codec that is negotiated for audio, has a dynamic payload type, and always runs at
        //     48 kHz; the channel count comes from the stream.
        const PCMU_PAYLOAD_TYPE: u8 = 0;
        const PCMA_PAYLOAD_TYPE: u8 = 8;
        let (codec, sample_specification) = match packet.payload_type {
            PCMU_PAYLOAD_TYPE => (CodecID::MuLaw, SampleSpecification::new(8000, ChannelMap::mono())),
            PCMA_PAYLOAD_TYPE => (CodecID::ALaw, SampleSpecification::new(8000, ChannelMap::mono())),
            _ => (CodecID::Opus, SampleSpecification::new(48000, ChannelMap::stereo())),
        };

        let Some(source) = self.sources.values_mut().find(|source| source.ssrc == packet.ssrc) else {
            return;
        };
        if source.decoder.as_ref().is_none_or(|decoder| decoder.codec != codec) {
            source.decoder = match FFmpegAudioDecoder::try_create(codec, &sample_specification, &[]) {
                Ok(decoder) => Some(Decoder {
                    codec,
                    decoder,
                    timing: ReceivedMediaTiming::default(),
                }),
                Err(error) => {
                    ak::dbgln!(
                        "IncomingAudio: {codec:?} decoder init failed for ssrc={}: {error}",
                        packet.ssrc
                    );
                    return;
                }
            };
        }
        let Decoder { decoder, timing, .. } = source.decoder.as_mut().expect("the source has a decoder now");
        let clock_rate = sample_specification.sample_rate();
        let captured_at = timing.capture_time_of(packet.rtp_timestamp, clock_rate, MonotonicTime::now());

        let timestamp = Duration::from_time_units(i64::from(packet.rtp_timestamp), 1, clock_rate);
        let frame = CodedFrame::new(
            codec,
            timestamp,
            timestamp,
            Duration::zero(),
            FrameFlags::Keyframe,
            Box::from(payload),
            None,
        );
        let block = &mut *self.block;
        let decoded = decoder
            .receive_coded_data(&frame)
            .and_then(|()| decoder.write_next_block(block));
        if decoded.is_err() || block.is_empty() {
            return;
        }

        self.interleaved_samples.resize(block.sample_count(), 0.);
        block.copy_to_interleaved(&mut self.interleaved_samples, 0);
        self.source_log.delivered_frame(packet.ssrc, packet.rtp_timestamp);
        self.track.deliver(AudioFrames {
            interleaved_samples: &self.interleaved_samples,
            channel_count: block.channel_count(),
            sample_rate: block.sample_rate(),
            captured_at,
        });
    }
}

/// What takes the packets of each source of a peer connection, by the IDs of the connection and of the source.
static RECEIVERS: Mutex<BTreeMap<(u64, u64), Arc<IncomingAudio>>> = Mutex::new(BTreeMap::new());

/// Has the packets of a source of a peer connection go to a receiver, until they are stopped.
pub(super) fn route_incoming_audio(pc_id: u64, source_id: u64, receiver: &Arc<IncomingAudio>) {
    receiver.lock().destination.sources.entry(source_id).or_default();
    RECEIVERS
        .lock()
        .unwrap()
        .insert((pc_id, source_id), Arc::clone(receiver));
}

/// Has the packets of a source of a peer connection go nowhere, if they went to a receiver.
pub(super) fn stop_routing_incoming_audio(pc_id: u64, source_id: u64) {
    let receiver = RECEIVERS.lock().unwrap().remove(&(pc_id, source_id));
    // The thread may have a packet for the receiver already, which the receiver then turns away.
    if let Some(receiver) = receiver {
        receiver.lock().destination.sources.remove(&source_id);
    }
}

struct PacketsFromHelper;

impl received_audio_reader::Handler for PacketsFromHelper {
    fn packet_received(&mut self, message: PacketReceived) -> Result<(), Misbehavior> {
        let receiver = RECEIVERS
            .lock()
            .unwrap()
            .get(&(message.pc_id, message.receiver_id))
            .cloned();
        // The main thread may not have heard of the source yet, and then nothing can be playing it either.
        if let Some(receiver) = receiver {
            receiver.receive_packet(message);
        }
        Ok(())
    }
}

/// Starts the thread that receives audio from a helper, until the helper goes away. Returns the end of the connection
/// that the helper sends through.
pub(super) fn start_incoming_audio_thread() -> std::io::Result<ChannelEnd<{ received_audio_writer::ENDPOINT_MAGIC }>> {
    let (transport, writer) = ChannelEnd::with_transport_of_peer()?;
    let (has_arrivals, arrivals) = mpsc::channel();
    let (_, dispatcher) = DispatcherSlot::<received_audio_reader::Endpoint, received_audio_writer::Endpoint>::connect(
        transport,
        move || {
            let _ = has_arrivals.send(());
        },
    );
    std::thread::Builder::new()
        .name("Incoming Audio".into())
        .spawn(move || {
            // NB: The thread still works at a lower class.
            let _ = set_current_thread_qos(ThreadQoS::UserInteractive, 0);
            for () in arrivals {
                // NB: The main thread learns that the helper went away on its own connection.
                if dispatcher.dispatch_arrived(&mut PacketsFromHelper) == DispatchStatus::Closed {
                    break;
                }
            }
        })?;
    Ok(writer)
}
