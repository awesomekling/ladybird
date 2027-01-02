/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};

use serde_json::json;

use super::console::ConsoleActor;
use super::frame::console_resource;
use super::thread::ThreadActor;
use super::watcher::{WatcherActor, resources_available};
use crate::actor::{Actor, ActorContext};
use crate::host::InspectedTab;
use crate::host::console::{ConsoleOutput, Frame};
use crate::host::debugger::DebuggerResumeMode;
use crate::host::sources::{SourceDescription, SourceIdentifier};
use crate::json::Object;
use crate::reply::{IntoObject, Request};

/// The frames of the tab that run together in another process, which the client knows as one target. It tells of their
/// console output and their scripts, and of the pauses in those. Only the target of the tab navigates and resets.
pub struct FramePageActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    thread: Weak<ThreadActor>,
    /// The names of the actors for the parts of the page, as the target has them.
    actor_names: Object,
    frames: RefCell<Vec<Frame>>,
    /// The scripts that the client knows. One can come by itself and also be in the list that the page is asked for.
    sent_sources: RefCell<HashSet<SourceIdentifier>>,
}

impl FramePageActor {
    /// `tab` is that of `InspectedTab::for_frame_page()`.
    pub fn register(
        parent: &Rc<ActorContext>,
        tab: InspectedTab,
        watcher: Weak<WatcherActor>,
        frames: Vec<Frame>,
    ) -> Rc<Self> {
        let thread = ThreadActor::register(parent, &tab, watcher);
        let console = ConsoleActor::register(parent, &tab, Rc::downgrade(&thread));
        let actor_names = json!({
            "consoleActor": console.context().name(),
            "threadActor": thread.context().name(),
        })
        .into_object();
        let actor = parent.register_child("framePage", |context| Self {
            context,
            tab,
            thread: Rc::downgrade(&thread),
            actor_names,
            frames: RefCell::new(frames),
            sent_sources: RefCell::default(),
        });
        actor.context.adopt(console.context());
        actor.context.adopt(thread.context());
        actor
    }

    pub fn set_frames(&self, frames: Vec<Frame>) {
        self.frames.replace(frames);
    }

    /// The form of the target.
    pub fn serialize_target(&self) -> Object {
        let frames = self.frames.borrow();
        let mut target = json!({
            "actor": self.context.name(),
            "targetType": "frame",
            "title": "",
            "url": frames.first().map_or("", |frame| &frame.url),
            "isTopLevelTarget": false,
        })
        .into_object();
        target.extend(self.actor_names.clone());
        target
    }

    /// Whether the session may use the page.
    pub fn is_reachable(&self) -> bool {
        self.tab.is_reachable()
    }

    /// The thread, as long as the session may use the page.
    pub fn reachable_thread(&self) -> Option<Rc<ThreadActor>> {
        self.thread.upgrade().filter(|_| self.is_reachable())
    }

    /// Lets the page go on if it is paused.
    pub fn resume(&self) {
        if let Some(thread) = self.thread.upgrade() {
            thread.resume(DebuggerResumeMode::Continue);
        }
    }

    /// Tells the client that the debugger paused or resumed.
    pub fn send_thread_state(&self, resource: Object) {
        self.context
            .emit(resources_available("thread-state", vec![resource.into()]));
    }

    /// Tells the client of all scripts that the page has and the client does not know.
    pub fn send_sources(self: &Rc<Self>) {
        let target = Rc::downgrade(self);
        self.tab.retrieve_sources(move |sources| {
            if let (Some(target), Ok(sources)) = (target.upgrade(), sources) {
                target.send_new_sources(&sources);
            }
        });
    }

    /// Tells the client of a script that the page got.
    pub fn send_source(&self, source: &SourceDescription) {
        self.send_new_sources(std::slice::from_ref(source));
    }

    fn send_new_sources(&self, sources: &[SourceDescription]) {
        let Some(thread) = self.reachable_thread() else {
            return;
        };
        let sources: Vec<_> = sources
            .iter()
            .filter(|source| self.sent_sources.borrow_mut().insert(source.id))
            .map(|source| thread.serialize_source(source).into())
            .collect();
        if !sources.is_empty() {
            self.context.emit(resources_available("source", sources));
        }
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

    use super::super::console::DOCUMENT_IS_GONE;
    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::{HostCall, HostRequest, HostTopic, PageId};
    use crate::scope::Scope;

    struct Fixture {
        bench: TestBench,
        client: TestClient,
        watcher: String,
        target: String,
        subscription_count_at_start: usize,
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
            let subscription_count_at_start = bench.host.subscription_count();
            Self {
                bench,
                client,
                watcher,
                target,
                subscription_count_at_start,
            }
        }

        fn watch(&self, resource_type: &str) {
            self.client
                .send(&json!({ "to": self.watcher, "type": "watchResources", "resourceTypes": [resource_type] }));
            self.client.take_packets();
        }

        fn list_actor(&self, kind: &str, member: &str) -> String {
            let reply = self.client.request(json!({ "to": self.watcher, "type": kind }));
            let form = &reply[member];
            form["actor"].as_str().or(form.as_str()).unwrap().to_owned()
        }

        #[track_caller]
        fn thread(&self, page: PageId) -> Rc<ThreadActor> {
            let threads = self.client.context().actors::<ThreadActor>();
            threads
                .into_iter()
                .find(|thread| thread.tab().frame_page() == Some(page))
                .expect("the page has a target")
        }

        fn console(&self, page: PageId) -> String {
            let targets = self.client.context().actors::<FramePageActor>();
            let target = targets.iter().find(|target| target.tab.frame_page() == Some(page));
            let form = target.expect("the page has a target").serialize_target();
            form["consoleActor"].as_str().unwrap().to_owned()
        }

        fn console_of_tab(&self) -> String {
            let consoles = self.client.context().actors::<ConsoleActor>();
            let mut names = consoles.iter().map(|console| console.context().name().to_owned());
            names.find(|name| *name != self.console(7)).unwrap()
        }

        /// What the client hears of, once the page paused.
        fn pause(&self, page: Option<PageId>) -> Vec<Value> {
            let location = json!({ "source": source("a"), "line": 4, "column": 2 });
            let frame = json!({
                "id": 1,
                "displayName": "run",
                "location": location,
                "thisValue": { "type": "undefined" },
                "arguments": [],
            });
            let pause = json!({
                "reason": "breakpoint",
                "reasonMessage": null,
                "exception": null,
                "frames": [frame],
            });
            let event = json!({ "type": "paused", "pause": pause, "framePage": page });
            self.bench.event(HostTopic::Debugger, &event, &[]);
            self.client.take_packets()
        }

        /// The pages with frames that were told to go on.
        fn resumed_pages(&self) -> Vec<PageId> {
            let calls = self.bench.host.take_calls_to_frame_pages().into_iter();
            calls
                .filter(|(call, ..)| *call == HostCall::ResumeDebugger)
                .map(|(_, page, _)| page)
                .collect()
        }

        /// How often the page that the tab shows was told to go on.
        fn resume_count(&self) -> usize {
            let calls = self.bench.host.take_calls().into_iter();
            calls.filter(|(call, ..)| *call == HostCall::ResumeDebugger).count()
        }

        /// What the client hears of, once the tab has these pages with a frame each.
        fn set_pages(&self, pages: &[PageId]) -> Vec<Value> {
            let pages = pages
                .iter()
                .map(|page| json!({ "page": page, "frames": [frame(*page)] }))
                .collect();
            let mut packets = self.set_frames(&Value::Array(pages));
            assert_eq!(packets.pop().unwrap()["type"], "frames-changed");
            packets
        }

        fn set_frames(&self, pages: &Value) -> Vec<Value> {
            self.bench.event(HostTopic::FramePages, pages, &[]);
            self.client.take_packets()
        }

        /// Gives the event with the result, if there is one already.
        fn evaluate(&self, console: &str, document: &Value) -> Option<Value> {
            self.client
                .send(&json!({ "to": console, "type": "evaluateJSAsync", "text": "x", "document": document }));
            self.client.take_packets().into_iter().nth(1)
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
        json!({ "navigable": format!("2:{page}"), "document": format!("3:{page}"), "url": format!("https://frame{page}.example/") })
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
                "consoleActor": form["consoleActor"],
                "threadActor": form["threadActor"],
            })
        );
        let first = form["actor"].as_str().unwrap();

        // Another frame in the same page does not make another target.
        let pages = json!([{ "page": 7, "frames": [frame(7), frame(9)] }]);
        assert_eq!(kinds_and_actors(&fixture.set_frames(&pages)), []);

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
        for kind in ["reload", "setSavedState", "navigateTo", "listFrames"] {
            let reply = fixture.client.request(json!({ "to": *frame_target, "type": kind }));
            assert_eq!(reply["error"], "unrecognizedPacketType");
        }
        let thread = fixture.thread(7);
        let tab = thread.tab();
        tab.start_sending_console_output(true, true);
        tab.evaluate_javascript("1", |result| assert!(result.is_err()));
        let _subscription = tab.attach_debugger(|_| {});
        assert_eq!(fixture.bench.host.take_calls(), Vec::<(HostCall, u64, Value)>::new());
        assert_eq!(fixture.bench.host.take_calls_to_frame_pages(), []);
        assert_eq!(fixture.bench.host.take_requests(), []);
        assert_eq!(fixture.bench.host.take_requests_to_frame_pages(), []);
        assert_eq!(
            fixture.bench.host.subscription_count(),
            fixture.subscription_count_at_start
        );
    }

    fn source(name: &str) -> Value {
        json!({
            "id": { "documentId": 1, "scriptId": 2 },
            "displayUrl": format!("https://example.com/{name}.js"),
            "introductionType": "scriptElement",
            "contentType": "text/javascript",
            "isInlineSource": false,
            "sourceStartLine": 1,
            "sourceStartColumn": 0,
            "sourceLength": 3,
        })
    }

    fn resources_from<'a>(packets: &'a [Value], target: &str, kind: &str) -> Vec<&'a Value> {
        packets
            .iter()
            .filter(|packet| packet["from"] == *target && packet["array"][0][0] == kind)
            .flat_map(|packet| packet["array"][0][1].as_array().unwrap())
            .collect()
    }

    #[test]
    fn scripts_belong_to_their_page() {
        let fixture = Fixture::new();
        let first_frame = fixture.add_page(7);
        fixture.watch("source");
        fixture
            .bench
            .complete(HostRequest::RetrieveSources, Ok(json!([source("page")])));
        fixture
            .bench
            .complete(HostRequest::RetrieveSources, Ok(json!([source("first")])));
        let packets = fixture.client.take_packets();
        let [of_page] = resources_from(&packets, &fixture.target, "source")[..] else {
            panic!("not one source of the page: {packets:?}");
        };
        let [of_first] = resources_from(&packets, &first_frame, "source")[..] else {
            panic!("not one source of the frame: {packets:?}");
        };

        // A frame that comes later. Its script comes by itself as well as in the answer.
        let packets = fixture.set_pages(&[7, 8]);
        let [("target-available-form", second_frame)] = kinds_and_actors(&packets)[..] else {
            panic!("not one new target: {packets:?}");
        };
        let event = json!({ "source": source("second"), "framePage": 8 });
        fixture.bench.event(HostTopic::Sources, &event, &[]);
        fixture
            .bench
            .complete(HostRequest::RetrieveSources, Ok(json!([source("second")])));
        let packets = fixture.client.take_packets();
        let [of_second] = resources_from(&packets, second_frame, "source")[..] else {
            panic!("not one source of the other frame: {packets:?}");
        };
        // Each process counts its scripts from the same number.
        assert_ne!(of_page["resourceId"], of_first["resourceId"]);
        assert_ne!(of_first["resourceId"], of_second["resourceId"]);

        fixture.bench.host.take_requests();
        fixture.bench.host.take_requests_to_frame_pages();
        fixture
            .client
            .send(&json!({ "to": of_second["actor"], "type": "source" }));
        fixture
            .client
            .send(&json!({ "to": of_first["actor"], "type": "getBreakpointPositionsCompressed", "query": {} }));
        let requests = fixture.bench.host.take_requests_to_frame_pages();
        let kinds: Vec<_> = requests.iter().map(|(kind, page, _)| (*kind, *page)).collect();
        assert_eq!(
            kinds,
            [
                (HostRequest::RetrieveSource, 8),
                (HostRequest::RetrieveDebuggerSourcePositions, 7)
            ]
        );
        assert_eq!(fixture.bench.host.take_requests(), []);

        // There is no target for this one, and the page does not get it instead.
        let event = json!({ "source": source("other"), "framePage": 9 });
        fixture.bench.event(HostTopic::Sources, &event, &[]);
        assert_eq!(fixture.client.take_packets(), Vec::<Value>::new());
    }

    #[test]
    fn a_breakpoint_with_the_id_of_a_script_goes_to_its_page() {
        let fixture = Fixture::new();
        for request in [
            HostRequest::SetDebuggerBreakpoint,
            HostRequest::RemoveDebuggerBreakpoint,
        ] {
            fixture.bench.host.set_answer(request, Ok(Value::Null));
        }
        fixture.set_pages(&[7, 8]);
        let source = serde_json::from_value(source("a")).unwrap();
        let in_first = fixture.thread(7).serialize_source(&source)["actor"].clone();
        let in_second = fixture.thread(8).serialize_source(&source)["actor"].clone();
        let list = fixture.list_actor("getBreakpointListActor", "breakpointList");
        fixture.bench.host.take_requests();
        let send = |kind: &str, location: Value| {
            let reply = fixture
                .client
                .request(json!({ "to": list, "type": kind, "location": location }));
            assert_eq!(reply, json!({ "from": list }));
            let host = &fixture.bench.host;
            let to_tab = host.take_requests().into_iter().map(|(_, _, data)| (0, data));
            let to_frames = host.take_requests_to_frame_pages().into_iter();
            to_tab
                .chain(to_frames.map(|(_, page, data)| (page, data)))
                .map(|(page, mut data)| (page, data["location"]["sourceId"].take()))
                .collect::<Vec<_>>()
        };
        let id = json!({ "documentId": 1, "scriptId": 2 });
        let set = send("setBreakpoint", json!({ "sourceId": in_first, "line": 4 }));
        assert_eq!(set, [(7, id.clone())]);
        // The same ID in another page is another script, and its name is what they share.
        let set = send("setBreakpoint", json!({ "sourceId": in_second, "line": 4 }));
        assert_eq!(set, [(8, id)]);

        // The page that knew the ID is gone, and the others have the breakpoint by name.
        fixture.bench.host.frame_pages.borrow_mut().clear();
        let by_name = json!({ "sourceUrl": "https://example.com/a.js", "line": 4 });
        assert_eq!(send("removeBreakpoint", by_name), [(0, Value::Null)]);
    }

    #[test]
    fn pages_pause_by_themselves() {
        let fixture = Fixture::new();
        fixture.watch("thread-state");
        let frame_target = fixture.add_page(7);
        let of_page = fixture.pause(None);
        let of_frame = fixture.pause(Some(7));
        let [page_state] = resources_from(&of_page, &fixture.target, "thread-state")[..] else {
            panic!("not one pause: {of_page:?}");
        };
        let [frame_state] = resources_from(&of_frame, &frame_target, "thread-state")[..] else {
            panic!("not one pause: {of_frame:?}");
        };
        assert_eq!(frame_state["state"], "paused");
        assert_ne!(page_state["frame"]["actor"], frame_state["frame"]["actor"]);
        fixture.bench.host.take_requests_to_frame_pages();
        fixture.bench.host.take_requests();

        // The scopes of the paused function, and code that runs in it
        fixture
            .client
            .send(&json!({ "to": frame_state["frame"]["actor"], "type": "getEnvironment" }));
        fixture.client.send(&json!({
            "to": fixture.console(7),
            "type": "evaluateJSAsync",
            "text": "a",
            "frameActor": frame_state["frame"]["actor"],
        }));
        let requests = fixture.bench.host.take_requests_to_frame_pages();
        let kinds: Vec<_> = requests.iter().map(|(kind, page, _)| (*kind, *page)).collect();
        assert_eq!(
            kinds,
            [
                (HostRequest::RetrieveDebuggerEnvironments, 7),
                (HostRequest::EvaluateJavaScriptInDebuggerFrame, 7)
            ]
        );
        assert_eq!(fixture.bench.host.take_requests(), []);
        fixture.client.take_packets();

        // A command goes to the page whose thread it is for.
        fixture.client.send(&json!({
            "to": fixture.thread(7).context().name(),
            "type": "resume",
            "resumeLimit": { "type": "next" },
        }));
        assert_eq!(
            fixture.bench.host.take_calls_to_frame_pages(),
            [(HostCall::ResumeDebugger, 7, json!({ "mode": "stepOver" }))]
        );
        assert_eq!(fixture.resume_count(), 0);
        fixture.client.take_packets();
        assert!(!fixture.thread(7).is_paused());

        // The page goes on by itself.
        fixture.pause(Some(7));
        let resumed = json!({ "type": "resumed", "framePage": null });
        fixture.bench.event(HostTopic::Debugger, &resumed, &[]);
        let packets = fixture.client.take_packets();
        assert_eq!(
            resources_from(&packets, &fixture.target, "thread-state")[0]["state"],
            "resumed"
        );
        assert!(fixture.thread(7).is_paused());
    }

    #[test]
    fn no_page_stays_paused_that_the_client_does_not_know() {
        let fixture = Fixture::new();
        fixture.watch("thread-state");
        // It has no target.
        assert_eq!(fixture.pause(Some(8)), Vec::<Value>::new());
        assert_eq!(fixture.resumed_pages(), [8]);

        // Its target ends.
        fixture.add_page(7);
        fixture.pause(Some(7));
        assert!(fixture.thread(7).is_paused());
        fixture.set_pages(&[]);
        assert_eq!(fixture.resumed_pages(), [7]);

        // The tab leaves for another page.
        fixture.set_pages(&[7, 8]);
        fixture.pause(Some(7));
        fixture.pause(Some(8));
        fixture.pause(None);
        let navigation = json!({ "type": "started", "url": "https://example.com/2" });
        fixture.bench.event(HostTopic::NavigationEvents, &navigation, &[]);
        let mut resumed = fixture.resumed_pages();
        resumed.sort_unstable();
        assert_eq!(resumed, [7, 8]);
        assert_eq!(fixture.resume_count(), 1);
    }

    #[test]
    fn console_input_runs_in_the_document_that_is_named() {
        let fixture = Fixture::new();
        let in_page = json!({ "navigable": "2:1", "document": "3:1", "url": "https://example.com/a" });
        let pages = json!([{ "page": null, "frames": [in_page] }, { "page": 7, "frames": [frame(7)] }]);
        let packets = fixture.set_frames(&pages);
        let target = packets[0]["target"]["actor"].as_str().unwrap();
        assert_eq!(
            packets[1]["frames"],
            json!([
                { "target": fixture.target, "document": "3:1", "url": "https://example.com/a" },
                { "target": target, "document": "3:7", "url": "https://frame7.example/" },
            ])
        );
        let (of_tab, of_page) = (&fixture.console_of_tab(), &fixture.console(7));

        let host = &fixture.bench.host;
        let result = json!({ "value": { "type": "number", "value": 3 }, "isThrow": false, "exceptionMessage": null });
        host.set_answer(HostRequest::EvaluateConsoleInput, Ok(result));
        host.take_requests();
        assert_eq!(fixture.evaluate(of_tab, &json!("3:1")).unwrap()["result"], 3);
        assert_eq!(fixture.evaluate(of_tab, &Value::Null).unwrap()["result"], 3);
        let documents: Vec<_> = host
            .take_requests()
            .into_iter()
            .map(|it| it.2["document"].clone())
            .collect();
        assert_eq!(documents, [json!("3:1"), Value::Null]);
        assert_eq!(fixture.evaluate(of_page, &json!("3:7")).unwrap()["result"], 3);
        let requests = host.take_requests_to_frame_pages();
        assert_eq!((requests.len(), requests[0].1), (1, 7));
        assert_eq!(requests[0].2["document"], "3:7");

        // Input without the name of a document that is of use does not run in another one.
        for (console, document) in [(of_tab, json!(3)), (of_page, json!(3)), (of_page, Value::Null)] {
            let event = fixture.evaluate(console, &document).unwrap();
            assert_eq!(event["exceptionMessage"], DOCUMENT_IS_GONE);
            let request = json!({ "to": console, "type": "autocomplete", "text": "x", "document": document });
            assert_eq!(fixture.client.request(request)["message"], DOCUMENT_IS_GONE);
        }
        // Nor does it when the page may not be used any more.
        host.frame_pages.borrow_mut().clear();
        assert_eq!(fixture.evaluate(of_page, &json!("3:7")).unwrap()["hasException"], true);
        assert_eq!(host.take_requests(), []);
        assert_eq!(host.take_requests_to_frame_pages(), []);
    }

    #[test]
    fn console_input_ends_with_its_document() {
        let fixture = Fixture::new();
        let in_page = json!({ "navigable": "2:1", "document": "3:1", "url": "https://example.com/a" });
        fixture.set_frames(&json!([{ "page": null, "frames": [in_page] }, { "page": 7, "frames": [frame(7)] }]));
        let (of_tab, of_page) = (&fixture.console_of_tab(), &fixture.console(7));
        // It waits for a promise.
        assert_eq!(fixture.evaluate(of_page, &json!("3:7")), None);
        assert_eq!(fixture.evaluate(of_tab, &json!("3:1")), None);
        assert_eq!(fixture.evaluate(of_tab, &Value::Null), None);
        let navigated = json!({ "navigable": "2:7", "document": "3:8", "url": "https://frame7.example/b" });
        let packets = fixture.set_frames(&json!([{ "page": 7, "frames": [navigated] }]));
        let [first, second, changed] = &packets[..] else {
            panic!("not two results and the frames: {packets:?}");
        };
        for event in [first, second] {
            assert_eq!(event["exceptionMessage"], DOCUMENT_IS_GONE);
        }
        assert_eq!(changed["frames"][0]["document"], "3:8");
        // The answers that come late change nothing, and the input of the page still gets its own.
        let result = json!({ "value": { "type": "number", "value": 3 }, "isThrow": false, "exceptionMessage": null });
        for _ in 0..3 {
            let answer = Ok(result.clone());
            fixture.bench.complete(HostRequest::EvaluateConsoleInput, answer);
        }
        let packets = fixture.client.take_packets();
        assert_eq!(packets.len(), 1, "{packets:?}");
        assert_eq!(packets[0]["result"], 3);
    }

    fn request_started(page: Option<PageId>, url: &str) -> Value {
        json!({
            "type": "requestStarted",
            "requestId": 7,
            "url": url,
            "method": "GET",
            "startTime": 0,
            "requestHeaders": [],
            "referrerPolicy": "",
            "isNavigationRequest": false,
            "priority": "auto",
            "framePage": page,
        })
    }

    #[test]
    fn requests_of_all_pages_are_in_one_log() {
        let fixture = Fixture::new();
        fixture.set_pages(&[7, 8]);
        // Each process counts its requests from the same number.
        let started: Vec<_> = [None, Some(7), Some(8)]
            .into_iter()
            .map(|page| {
                let url = format!("https://example.com/{page:?}");
                let event = request_started(page, &url);
                fixture.bench.event(HostTopic::NetworkEvents, &event, &[]);
                let packets = fixture.client.take_packets();
                let [event] = resources_from(&packets, &fixture.target, "network-event")[..] else {
                    panic!("not one request: {packets:?}");
                };
                assert_eq!(event["url"], url);
                event.clone()
            })
            .collect();
        assert_ne!(started[0]["resourceId"], started[1]["resourceId"]);
        assert_ne!(started[1]["resourceId"], started[2]["resourceId"]);

        for (page, event) in [(Some(7), &started[1]), (None, &started[0])] {
            let response = json!({
                "type": "responseHeadersReceived",
                "requestId": 7,
                "statusCode": 200,
                "responseHeaders": [{ "name": "X-Page", "value": format!("{page:?}") }],
                "cacheState": "local",
                "framePage": page,
            });
            fixture.bench.event(HostTopic::NetworkEvents, &response, &[]);
            let packets = fixture.client.take_packets();
            assert_eq!(packets.len(), 1);
            assert_eq!(packets[0]["array"][0][1][0]["resourceId"], event["resourceId"]);
            let headers = json!({ "to": event["actor"], "type": "getResponseHeaders" });
            let headers = fixture.client.request(headers);
            assert_eq!(headers["headers"][0]["value"], format!("{page:?}"));
        }

        // A frame that goes away ends its requests, and leaves the log as it is.
        let packets = fixture.set_pages(&[7]);
        let update = &packets[0]["array"][0][1][0];
        assert_eq!(update["resourceId"], started[2]["resourceId"]);
        assert_eq!(update["resourceUpdates"], json!({ "isStopped": true }));
        for event in &started {
            let headers = json!({ "to": event["actor"], "type": "getRequestHeaders" });
            assert_eq!(fixture.client.request(headers)["headers"], json!([]));
        }

        // Pages that the client does not know, or may not use any more
        fixture.bench.host.frame_pages.borrow_mut().clear();
        for page in [7, 8] {
            let event = request_started(Some(page), "https://example.com/");
            fixture.bench.event(HostTopic::NetworkEvents, &event, &[]);
            assert_eq!(fixture.client.take_packets(), Vec::<Value>::new());
        }
    }

    #[test]
    fn a_paused_page_is_checked_each_time() {
        let fixture = Fixture::new();
        fixture.watch("thread-state");
        fixture.add_page(7);
        fixture.pause(Some(7));
        let thread = fixture.thread(7);
        fixture.bench.host.frame_pages.borrow_mut().clear();
        fixture.bench.host.take_requests();
        fixture.bench.host.take_requests_to_frame_pages();
        fixture
            .client
            .request(json!({ "to": thread.context().name(), "type": "sources" }));
        fixture
            .client
            .request(json!({ "to": thread.context().name(), "type": "interrupt", "when": "onNext" }));
        fixture
            .client
            .send(&json!({ "to": thread.context().name(), "type": "resume" }));
        fixture.client.take_packets();
        assert_eq!(fixture.bench.host.take_requests_to_frame_pages(), []);
        assert_eq!(fixture.bench.host.take_requests(), []);
        assert_eq!(fixture.bench.host.take_calls_to_frame_pages(), []);
        assert_eq!(fixture.resume_count(), 0);
        fixture.client.take_packets();
        // An event
        assert_eq!(fixture.pause(Some(7)), Vec::<Value>::new());
        assert_eq!(fixture.resume_count(), 0);
    }
}
