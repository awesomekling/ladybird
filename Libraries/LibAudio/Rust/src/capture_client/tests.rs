/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::test_support::{
    AudioServerConnection, AudioServerFixture, CaptureAnswer, PUMP_TIMEOUT, pump_until, use_the_process_connection,
};
use ak::time::Duration;
use libcore_rust::core_event_loop::OwnedCoreEventLoop;
use std::sync::{Mutex, MutexGuard};

const SAMPLE_RATE: u32 = AudioServerFixture::SAMPLE_RATE;
const PAGE: PlaybackGroupId = PlaybackGroupId::new(1);

type Opening = Rc<RefCell<Option<Result<RecordStream, RecordStreamFailure>>>>;

// The value of every sample of a delivery, which the tests give each capture of its own, its frames, and their time.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Delivered {
    value: f32,
    frame_count: usize,
    captured_at: MonotonicTime,
}

type Sink = Arc<Mutex<Vec<Delivered>>>;

fn frames_of(sink: &Sink, value: f32) -> usize {
    let deliveries = sink.lock().unwrap();
    let of_value = deliveries.iter().filter(|delivered| delivered.value == value);
    of_value.map(|delivered| delivered.frame_count).sum()
}

fn time_of(sink: &Sink, value: f32) -> MonotonicTime {
    let deliveries = sink.lock().unwrap();
    let mut of_value = deliveries.iter().filter(|delivered| delivered.value == value);
    of_value.next().unwrap().captured_at
}

// A client of a C++ server, whose Browser and devices the tests play.
struct CaptureFixture {
    client: Option<Rc<CaptureClient>>,
    server: AudioServerConnection,
    browser: AudioServerFixture,
    device_lists: Rc<RefCell<Vec<Option<AudioDeviceLists>>>>,
    event_loop: OwnedCoreEventLoop,
    _device_list: MutexGuard<'static, ()>,
}

impl CaptureFixture {
    fn create() -> Self {
        let device_list = use_the_process_connection();
        let event_loop = OwnedCoreEventLoop::create();
        let browser = AudioServerFixture::create(100);
        let device_lists = Rc::new(RefCell::new(Vec::new()));
        let mut server = None;
        let client = CaptureClient::connect(|end| server = Some(browser.connect(end.into(), 1)), {
            let device_lists = Rc::clone(&device_lists);
            move |devices| device_lists.borrow_mut().push(devices)
        });
        Self {
            client: Some(client.unwrap()),
            server: server.unwrap(),
            browser,
            device_lists,
            event_loop,
            _device_list: device_list,
        }
    }

    fn pump_until(&self, condition: impl FnMut() -> bool) -> bool {
        pump_until(&self.event_loop, condition, PUMP_TIMEOUT)
    }

    fn start_opening(&self, device_id: &str, sink: &Sink) -> Opening {
        let opening = Opening::default();
        let sink = Arc::clone(sink);
        let on_captured_audio = move |audio: &CapturedAudio<'_>| {
            assert_eq!(audio.sample_rate, SAMPLE_RATE);
            assert_eq!(usize::from(audio.channel_count), AudioServerFixture::CHANNEL_COUNT);
            // The frames of different captures may come in one piece.
            let frames = audio.interleaved_samples.chunks(AudioServerFixture::CHANNEL_COUNT);
            let mut captured_at = audio.captured_at;
            for frames in frames.collect::<Vec<_>>().chunk_by(|first, second| first == second) {
                let value = frames[0][0];
                assert!(frames.iter().all(|frame| frame.iter().all(|sample| *sample == value)));
                sink.lock().unwrap().push(Delivered {
                    value,
                    frame_count: frames.len(),
                    captured_at,
                });
                captured_at += Duration::from_time_units(frames.len() as i64, 1, SAMPLE_RATE);
            }
        };
        self.client
            .as_ref()
            .unwrap()
            .open_stream(ByteString(device_id.into()), PAGE, Box::new(on_captured_audio), {
                let opening = Rc::clone(&opening);
                move |stream| *opening.borrow_mut() = Some(stream)
            });
        opening
    }

    fn open(&self, device_id: &str, sink: &Sink) -> Result<RecordStream, RecordStreamFailure> {
        let opening = self.start_opening(device_id, sink);
        assert!(self.pump_until(|| opening.borrow().is_some()));
        opening.take().unwrap()
    }

    fn end_of(&self, stream: &RecordStream) -> Rc<Cell<Option<CaptureEnd>>> {
        let end = Rc::new(Cell::new(None));
        stream.set_on_end({
            let end = Rc::clone(&end);
            move |how| end.set(Some(how))
        });
        end
    }
}

impl Drop for CaptureFixture {
    fn drop(&mut self) {
        self.client = None;
        self.server.close();
        let server_is_gone = self.pump_until(|| self.server.is_destroyed());
        assert!(server_is_gone || std::thread::panicking());
    }
}

#[test]
fn frames_arrive_with_the_time_of_their_capture() {
    let fixture = CaptureFixture::create();
    let sink = Sink::default();
    let _stream = fixture.open("mic", &sink).ok().unwrap();

    // Frames that follow on from the ones before, give or take a little jitter, are one run, which a gap ends.
    let start = MonotonicTime::now();
    let time_of_frame = |index| start + Duration::from_time_units(index, 1, SAMPLE_RATE);
    let after_gap = time_of_frame(960) + Duration::from_milliseconds(100);
    fixture.browser.capture(0, 480, 1., start);
    fixture
        .browser
        .capture(0, 480, 2., time_of_frame(480) + Duration::from_milliseconds(1));
    fixture.browser.capture(0, 480, 3., after_gap);
    assert!(fixture.pump_until(|| frames_of(&sink, 3.) == 480));
    assert_eq!([frames_of(&sink, 1.), frames_of(&sink, 2.)], [480, 480]);
    assert_eq!(time_of(&sink, 1.), start);
    assert_eq!(time_of(&sink, 2.), time_of_frame(480));
    assert_eq!(time_of(&sink, 3.), after_gap);

    // Most of these do not fit, and the frames after them are still timed by when they were captured.
    let much_later = after_gap + Duration::from_seconds(1);
    let after_loss = much_later + Duration::from_seconds(10);
    fixture.browser.capture(0, 10 * SAMPLE_RATE as usize, 4., much_later);
    assert!(fixture.pump_until(|| frames_of(&sink, 4.) > 0));
    fixture.browser.capture(0, 480, 5., after_loss);
    assert!(fixture.pump_until(|| frames_of(&sink, 5.) == 480));
    assert!(frames_of(&sink, 4.) < 10 * SAMPLE_RATE as usize);
    assert_eq!(time_of(&sink, 5.), after_loss);
}

#[test]
fn a_device_stays_open_until_its_last_stream_is_dropped() {
    let fixture = CaptureFixture::create();
    let (first_sink, second_sink) = (Sink::default(), Sink::default());
    let first = fixture.open("mic", &first_sink).ok().unwrap();
    let second = fixture.start_opening("mic", &second_sink).take();
    let second = second.expect("the open stream is shared at once").ok().unwrap();
    assert_eq!(fixture.browser.open_capture_device_count(), 1);
    assert_eq!(fixture.browser.capturing_stream_count(), 1);

    fixture.browser.capture(0, 480, 1., MonotonicTime::now());
    assert!(fixture.pump_until(|| frames_of(&first_sink, 1.) == 480 && frames_of(&second_sink, 1.) == 480));

    drop(first);
    fixture.browser.capture(0, 480, 2., MonotonicTime::now());
    assert!(fixture.pump_until(|| frames_of(&second_sink, 2.) == 480));
    assert_eq!(frames_of(&first_sink, 2.), 0);
    assert_eq!(fixture.browser.open_capture_device_count(), 1);

    let other = fixture.open("line-in", &first_sink).ok().unwrap();
    assert_eq!(fixture.browser.open_capture_device_count(), 2);
    assert_eq!(fixture.browser.capturing_stream_count(), 2);
    drop((second, other));
    assert!(fixture.pump_until(|| fixture.browser.open_capture_device_count() == 0));
    assert_eq!(fixture.browser.capturing_stream_count(), 0);
}

#[test]
fn a_stream_that_does_not_open_says_why() {
    let fixture = CaptureFixture::create();
    let sink = Sink::default();
    let missing = fixture.open("missing", &sink);
    assert_eq!(missing.err(), Some(RecordStreamFailure::DeviceUnavailable));

    fixture.browser.set_capture_answer(CaptureAnswer::Refuse);
    assert_eq!(fixture.open("mic", &sink).err(), Some(RecordStreamFailure::Refused));
    assert!(!fixture.server.has_died());
    assert_eq!(fixture.browser.open_capture_device_count(), 0);
    assert_eq!(fixture.browser.capturing_stream_count(), 0);
}

#[test]
fn losing_the_permission_ends_the_streams() {
    let fixture = CaptureFixture::create();
    let sink = Sink::default();
    let stream = fixture.open("mic", &sink).ok().unwrap();
    let end = fixture.end_of(&stream);
    fixture.server.set_capture_permitted(false);
    assert!(fixture.pump_until(|| end.get().is_some()));
    assert_eq!(end.get(), Some(CaptureEnd::Revoked));
    assert_eq!(fixture.browser.open_capture_device_count(), 0);

    // A stream that waits for the Browser is refused, and an answer that comes late opens nothing.
    fixture.server.set_capture_permitted(true);
    fixture.browser.set_capture_answer(CaptureAnswer::Withhold);
    let opening = fixture.start_opening("mic", &sink);
    assert!(fixture.pump_until(|| fixture.browser.has_withheld_capture_answer()));
    fixture.server.set_capture_permitted(false);
    assert!(fixture.pump_until(|| opening.borrow().is_some()));
    assert_eq!(opening.take().unwrap().err(), Some(RecordStreamFailure::Refused));
    fixture.browser.set_capture_answer(CaptureAnswer::Allow);
    assert_eq!(fixture.browser.open_capture_device_count(), 0);

    fixture.server.set_capture_permitted(true);
    assert!(fixture.open("mic", &sink).is_ok());
}

#[test]
fn losing_the_server_ends_the_streams_and_the_device_list() {
    let fixture = CaptureFixture::create();
    let stream = fixture.open("mic", &Sink::default()).ok().unwrap();
    let end = fixture.end_of(&stream);
    fixture.server.close();
    assert!(fixture.pump_until(|| end.get().is_some()));
    assert_eq!(end.get(), Some(CaptureEnd::Lost));
    assert_eq!(*fixture.device_lists.borrow(), [None]);
    assert!(fixture.client.as_ref().unwrap().is_disconnected());
}

#[test]
fn without_the_permission_a_watcher_learns_only_that_devices_exist() {
    let fixture = CaptureFixture::create();
    let names = |index: usize| {
        let lists = fixture.device_lists.borrow();
        let list = lists[index].as_ref().unwrap();
        let name = |device: &AudioDeviceInfo| (device.label.0.clone(), device.dom_device_id.0.clone());
        let names_of = |devices: &[AudioDeviceInfo]| devices.iter().map(name).collect::<Vec<_>>();
        (names_of(&list.inputs), names_of(&list.outputs))
    };
    let wait_for_lists = |count| assert!(fixture.pump_until(|| fixture.device_lists.borrow().len() == count));
    let named = |name: &str| (name.as_bytes().to_vec(), name.as_bytes().to_vec());

    AudioServerFixture::report_devices("microphone", 1);
    fixture.client.as_ref().unwrap().watch_devices();
    wait_for_lists(1);
    assert_eq!(names(0), (vec![named("microphone")], vec![named("speaker")]));
    AudioServerFixture::report_devices("headset", 2);
    wait_for_lists(2);
    assert_eq!(names(1), (vec![named("headset")], vec![named("speaker"); 2]));

    fixture.server.set_capture_permitted(false);
    wait_for_lists(3);
    assert_eq!(names(2), (vec![named("")], vec![named("")]));
    fixture.server.set_capture_permitted(true);
    wait_for_lists(4);
    assert_eq!(names(3), names(1));
}
