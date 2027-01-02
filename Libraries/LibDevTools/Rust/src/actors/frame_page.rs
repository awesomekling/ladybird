/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use serde_json::json;

use super::frame::console_resource;
use super::thread::ThreadActor;
use super::watcher::resources_available;
use crate::actor::{Actor, ActorContext};
use crate::host::InspectedTab;
use crate::host::console::{ConsoleOutput, Frame};
use crate::json::Object;
use crate::reply::{IntoObject, Request};

/// The frames of the tab that run together in another process, which the client knows as one target. It tells of their
/// console output, and nothing else so far.
pub struct FramePageActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    /// Keeps the objects that the frames logged.
    thread: Weak<ThreadActor>,
    frames: RefCell<Vec<Frame>>,
}

impl FramePageActor {
    /// `tab` is that of `InspectedTab::for_frame_page()`.
    pub fn register(parent: &Rc<ActorContext>, tab: InspectedTab, frames: Vec<Frame>) -> Rc<Self> {
        let thread = ThreadActor::register(parent, &tab, Weak::new());
        let actor = parent.register_child("framePage", |context| Self {
            context,
            tab,
            thread: Rc::downgrade(&thread),
            frames: RefCell::new(frames),
        });
        actor.context.adopt(thread.context());
        actor
    }

    pub fn set_frames(&self, frames: Vec<Frame>) {
        self.frames.replace(frames);
    }

    /// The form of the target.
    pub fn serialize_target(&self) -> Object {
        let frames = self.frames.borrow();
        json!({
            "actor": self.context.name(),
            "targetType": "frame",
            "title": "",
            "url": frames.first().map_or("", |frame| &frame.url),
            "isTopLevelTarget": false,
        })
        .into_object()
    }

    pub fn on_console_message(&self, output: ConsoleOutput) {
        if !self.tab.is_reachable() {
            return;
        }
        let (id, url) = {
            let frames = self.frames.borrow();
            let frame = frames
                .iter()
                .find(|frame| output.navigable.as_ref() == Some(&frame.navigable));
            frame.map_or_else(Default::default, |frame| (frame.navigable.clone(), frame.url.clone()))
        };
        let thread = self.thread.upgrade();
        if let Some((resource_type, mut resource)) = console_resource(&self.context, thread.as_ref(), output) {
            // NB: These are not of Firefox. They are empty for a frame that has gone since.
            resource.insert("frameId".to_owned(), id.into());
            resource.insert("frameUrl".to_owned(), url.into());
            self.context
                .emit(resources_available(resource_type, vec![resource.into()]));
        }
    }
}

impl Actor for FramePageActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        request.reply.unrecognized(&request.kind);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::{HostCall, HostRequest, HostTopic, PageId};
    use crate::scope::Scope;

    struct Fixture {
        bench: TestBench,
        client: TestClient,
        target: String,
    }

    impl Fixture {
        fn new() -> Self {
            let bench = TestBench::new();
            bench.host.set_answer(HostRequest::RetrieveStyleSheets, Ok(json!([])));
            bench.host.frame_pages.borrow_mut().extend([(TAB, 7), (TAB, 8)]);
            let client = bench.open(Scope::OneTab(TAB));
            let watcher = client.watcher_actor(TAB);
            client.send(&json!({ "to": watcher, "type": "watchTargets", "targetType": "frame" }));
            let target = client.take_packets()[1]["target"]["actor"].as_str().unwrap().to_owned();
            bench.host.take_calls();
            Self { bench, client, target }
        }

        /// What the client hears of, once the tab has these pages with a frame each.
        fn set_pages(&self, pages: &[PageId]) -> Vec<Value> {
            let pages = pages
                .iter()
                .map(|page| json!({ "page": page, "frames": [frame(*page)] }))
                .collect();
            self.bench.event(HostTopic::FramePages, &Value::Array(pages), &[]);
            self.client.take_packets()
        }

        #[track_caller]
        fn add_page(&self, page: PageId) -> String {
            let mut packets = self.set_pages(&[page]);
            assert_eq!(packets.len(), 1, "not one target: {packets:?}");
            assert_eq!(packets[0]["type"], "target-available-form");
            packets.remove(0)["target"]["actor"].as_str().unwrap().to_owned()
        }

        fn log(&self, page: Option<PageId>, navigable: &str, argument: &Value) -> Vec<Value> {
            let output = json!({
                "type": "log",
                "level": "log",
                "arguments": [argument],
                "logType": "consoleAPI",
                "location": null,
                "stacktrace": null,
            });
            let event = json!({ "timestamp": 0, "output": output, "navigable": navigable, "framePage": page });
            self.bench.event(HostTopic::ConsoleMessages, &event, &[]);
            self.client.take_packets()
        }

        /// The actor of the object, which the page logged.
        #[track_caller]
        fn log_object(&self, page: PageId, object_id: u64) -> String {
            let packets = self.log(Some(page), "2:1", &json!({ "objectId": object_id, "class": "Map" }));
            let grip = &packets[0]["array"][0][1][0]["arguments"][0];
            grip["actor"].as_str().unwrap().to_owned()
        }
    }

    fn frame(page: PageId) -> Value {
        json!({ "navigable": format!("2:{page}"), "url": format!("https://frame{page}.example/") })
    }

    fn kinds_and_actors(packets: &[Value]) -> Vec<(&str, &str)> {
        packets
            .iter()
            .filter(|packet| !packet["target"].is_null())
            .map(|packet| {
                (
                    packet["type"].as_str().unwrap(),
                    packet["target"]["actor"].as_str().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn targets_come_and_go_with_their_pages() {
        let fixture = Fixture::new();
        let packets = fixture.set_pages(&[7]);
        let form = &packets[0]["target"];
        assert_eq!(
            *form,
            json!({
                "actor": form["actor"],
                "targetType": "frame",
                "title": "",
                "url": "https://frame7.example/",
                "isTopLevelTarget": false,
            })
        );
        let first = form["actor"].as_str().unwrap();

        // Another frame in the same page does not make another target.
        let pages = json!([{ "page": 7, "frames": [frame(7), frame(9)] }]);
        fixture.bench.event(HostTopic::FramePages, &pages, &[]);
        assert_eq!(fixture.client.take_packets(), Vec::<Value>::new());

        let packets = fixture.set_pages(&[7, 8]);
        let [("target-available-form", second)] = kinds_and_actors(&packets)[..] else {
            panic!("not one new target: {packets:?}");
        };
        assert_eq!(
            kinds_and_actors(&fixture.set_pages(&[8])),
            [("target-destroyed-form", first)]
        );
        assert_eq!(
            kinds_and_actors(&fixture.set_pages(&[])),
            [("target-destroyed-form", second)]
        );
        fixture.bench.pump();
        let context = fixture.client.context();
        assert_eq!(context.actors::<FramePageActor>().len(), 0);
        assert_eq!(context.actors::<ThreadActor>().len(), 1);

        // The same page is another target when it comes back.
        assert_ne!(fixture.add_page(7), first);
        fixture.client.close();
        assert_eq!(fixture.bench.host.subscription_count(), 0);
    }

    #[test]
    fn only_the_tools_of_one_tab_hear_of_them() {
        let bench = TestBench::new();
        let client = bench.open(Scope::AllTabs);
        let watcher = client.watcher_actor(TAB);
        client.send(&json!({ "to": watcher, "type": "watchTargets", "targetType": "frame" }));
        assert!(bench.host.is_subscribed(HostTopic::ConsoleMessages));
        assert!(!bench.host.is_subscribed(HostTopic::FramePages));
    }

    #[test]
    fn targets_of_the_page_before_end_before_the_one_of_the_tab() {
        let fixture = Fixture::new();
        let old_frame = fixture.add_page(7);
        // The new page commits, and gets a frame, before the tab has loaded it.
        let mut packets = fixture.set_pages(&[]);
        packets.extend(fixture.set_pages(&[8]));
        let navigation = json!({ "type": "finished", "url": "https://example.com/2", "title": "Second" });
        fixture.bench.event(HostTopic::NavigationEvents, &navigation, &[]);
        packets.extend(fixture.client.take_packets());
        let [destroyed_frame, new_frame, destroyed_target, new_target] = kinds_and_actors(&packets)[..] else {
            panic!("not four targets: {packets:?}");
        };
        assert_eq!(destroyed_frame, ("target-destroyed-form", &*old_frame));
        assert_eq!(new_frame.0, "target-available-form");
        assert_eq!(destroyed_target, ("target-destroyed-form", &*fixture.target));
        assert_eq!(new_target.0, "target-available-form");

        let packets = fixture.log(Some(8), "2:8", &json!("a"));
        assert_eq!(packets[0]["from"], new_frame.1);
        let packets = fixture.log(None, "1:1", &json!("a"));
        assert_eq!(packets[0]["from"], new_target.1);
    }

    #[test]
    fn output_goes_to_the_target_of_its_page() {
        let fixture = Fixture::new();
        let frame_target = fixture.add_page(7);

        let packets = fixture.log(None, "1:1", &json!("a"));
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0]["from"], *fixture.target);
        assert_eq!(packets[0]["array"][0][1][0].get("frameUrl"), None);

        let packets = fixture.log(Some(7), "2:7", &json!("a"));
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0]["from"], *frame_target);
        assert_eq!(packets[0]["array"][0][0], "console-message");
        assert_eq!(packets[0]["array"][0][1][0]["frameUrl"], "https://frame7.example/");
        assert_eq!(packets[0]["array"][0][1][0]["frameId"], "2:7");

        // A page cannot name a frame that it does not have.
        let packets = fixture.log(Some(7), "2:8", &json!("a"));
        assert_eq!(packets[0]["array"][0][1][0]["frameUrl"], "");
        // There is no target for this one.
        assert_eq!(fixture.log(Some(8), "2:8", &json!("a")), Vec::<Value>::new());

        let error = json!({ "type": "error", "name": "Error", "message": "No", "trace": [], "insidePromise": false });
        let event = json!({ "timestamp": 0, "output": error, "navigable": "2:7", "framePage": 7 });
        fixture.bench.event(HostTopic::ConsoleMessages, &event, &[]);
        let packets = fixture.client.take_packets();
        assert_eq!(packets[0]["from"], *frame_target);
        assert_eq!(packets[0]["array"][0][0], "error-message");
        let resource = &packets[0]["array"][0][1][0];
        assert_eq!(resource["frameUrl"], "https://frame7.example/");
        assert_eq!(resource["pageError"]["exception"]["preview"]["message"], "No");
    }

    #[test]
    fn objects_belong_to_their_page() {
        let fixture = Fixture::new();
        fixture.set_pages(&[7, 8]);
        // Each process counts its objects from the same number.
        let first = fixture.log_object(7, 1);
        let second = fixture.log_object(8, 1);
        assert_ne!(first, second);

        fixture
            .client
            .send(&json!({ "to": second, "type": "enumProperties", "options": {} }));
        fixture.client.send(&json!({ "to": first, "type": "enumEntries" }));
        let requests = fixture.bench.host.take_requests_to_frame_pages();
        let [(properties, 8, _), (entries, 7, request)] = &requests[..] else {
            panic!("not one request for each page: {requests:?}");
        };
        assert_eq!(*properties, HostRequest::RetrieveDebuggerObjectProperties);
        assert_eq!(*entries, HostRequest::AnswerRequest);
        assert_eq!(request["type"], "objectEntries");

        let answer = json!({ "prototype": null, "properties": [] });
        fixture
            .bench
            .complete(HostRequest::RetrieveDebuggerObjectProperties, Ok(answer));
        let packets = fixture.client.take_packets();
        assert_eq!(packets[0]["from"], *second);
        assert!(packets[0]["iterator"]["actor"].is_string(), "{packets:?}");

        // The client cannot find the nodes of a frame, and those of the tab have the same IDs.
        let node = json!({ "objectId": 2, "class": "HTMLDivElement", "contentDomReference": { "id": 5 } });
        let packets = fixture.log(Some(7), "2:7", &node);
        let grip = &packets[0]["array"][0][1][0]["arguments"][0];
        assert!(grip["actor"].is_string());
        assert_eq!(grip.get("contentDomReference"), None);
    }

    #[test]
    fn a_page_is_checked_each_time() {
        let fixture = Fixture::new();
        // One that may not be used is left out, and the session goes on.
        assert_eq!(fixture.set_pages(&[9]), Vec::<Value>::new());
        assert_eq!(fixture.log(Some(9), "2:9", &json!("a")), Vec::<Value>::new());
        assert_eq!(fixture.client.close_reason(), None);

        let frame_target = fixture.add_page(7);
        let object = fixture.log_object(7, 1);
        let ask = || fixture.client.send(&json!({ "to": object, "type": "prototype" }));
        ask();
        assert_eq!(fixture.bench.host.take_requests_to_frame_pages().len(), 1);
        fixture.bench.host.take_requests();
        fixture.bench.host.frame_pages.borrow_mut().clear();

        // The answer that was on its way
        let answer = json!({ "prototype": { "type": "boolean", "value": true }, "properties": [] });
        fixture
            .bench
            .complete(HostRequest::RetrieveDebuggerObjectProperties, Ok(answer));
        let packets = fixture.client.take_packets();
        assert_eq!(packets.len(), 1);
        assert!(packets[0]["error"].is_string(), "{packets:?}");
        // A new request
        ask();
        assert!(fixture.client.take_packets()[0]["error"].is_string());
        assert_eq!(fixture.bench.host.take_requests_to_frame_pages(), []);
        assert_eq!(fixture.bench.host.take_requests(), []);
        // An event
        assert_eq!(fixture.log(Some(7), "2:7", &json!("a")), Vec::<Value>::new());
        assert_eq!(fixture.log(None, "1:1", &json!("a")).len(), 1);
        assert_eq!(fixture.client.close_reason(), None);
        assert_eq!(
            kinds_and_actors(&fixture.set_pages(&[])),
            [("target-destroyed-form", &*frame_target)]
        );
    }

    #[test]
    fn nothing_else_reaches_the_tab_by_way_of_a_frame() {
        let fixture = Fixture::new();
        let frame_target = fixture.add_page(7);
        fixture.bench.host.take_requests();
        let threads = fixture.client.context().actors::<ThreadActor>();
        let thread = threads.iter().find(|thread| thread.tab().is_for_frame_page()).unwrap();
        for (actor, kind) in [
            (thread.context().name(), "attach"),
            (thread.context().name(), "interrupt"),
            (thread.context().name(), "sources"),
            (&*frame_target, "reload"),
            (&*frame_target, "setSavedState"),
        ] {
            let reply = fixture
                .client
                .request(json!({ "to": actor, "type": kind, "when": "onNext" }));
            assert_eq!(reply["error"], "unrecognizedPacketType");
        }
        assert_eq!(fixture.bench.host.take_calls(), Vec::<(HostCall, u64, Value)>::new());
        assert_eq!(fixture.bench.host.take_requests(), []);

        let tab = thread.tab();
        tab.interrupt_debugger();
        tab.retrieve_sources(|sources| assert!(sources.is_err()));
        assert_eq!(fixture.bench.host.take_calls(), Vec::<(HostCall, u64, Value)>::new());
        assert_eq!(fixture.bench.host.take_requests(), []);
        assert_eq!(fixture.bench.host.take_requests_to_frame_pages(), []);
        assert!(!fixture.bench.host.is_subscribed(HostTopic::Debugger));
    }
}
