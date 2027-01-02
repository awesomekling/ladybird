/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

use libwebcommon_rust::json::{Members, integer};

use super::source::SourceActor;
use crate::actor::{Actor, ActorContext};
use crate::host::InspectedTab;
use crate::host::debugger::{DebuggerBreakpointLocation, DebuggerBreakpointOptions};
use crate::json::Object;
use crate::reply::{Reply, Request, missing_parameter_packet, unknown_actor_packet};

/// The breakpoints of the tab, which stay for all pages that it navigates to.
pub struct BreakpointListActor {
    context: Rc<ActorContext>,
    tab: InspectedTab,
    breakpoints: RefCell<Vec<Breakpoint>>,
}

struct Breakpoint {
    place: Place,
    options: DebuggerBreakpointOptions,
}

#[derive(Clone)]
struct Place {
    /// What the ID of the source is of: the tab, or a page with frames of it.
    tab: InspectedTab,
    location: DebuggerBreakpointLocation,
}

impl Place {
    fn represents_same_breakpoint_as(&self, other: &Self) -> bool {
        if self.tab.frame_page() == other.tab.frame_page() {
            return self.location.represents_same_breakpoint_as(&other.location);
        }
        // NB: Each process counts its sources from the same number.
        self.location
            .represents_same_breakpoint_as(&by_name(other.location.clone()))
    }
}

/// The location in a page that has the same source under another ID.
fn by_name(location: DebuggerBreakpointLocation) -> DebuggerBreakpointLocation {
    DebuggerBreakpointLocation {
        source_id: None,
        ..location
    }
}

impl BreakpointListActor {
    pub fn register(parent: &Rc<ActorContext>, tab: &InspectedTab) -> Rc<Self> {
        parent.register_child("breakpoint-list", |context| Self {
            context,
            tab: tab.clone(),
            breakpoints: RefCell::default(),
        })
    }

    /// Sets the breakpoints in a page that the tab navigated to.
    pub fn reapply_breakpoints(self: &Rc<Self>) {
        let places: Vec<_> = self.breakpoints.borrow().iter().map(|it| it.place.clone()).collect();
        for place in places {
            let actor = self.clone();
            let tab = place.tab.clone();
            tab.remove_debugger_breakpoint(&place.location.clone(), move |_| actor.reapply_breakpoint(&place));
        }
    }

    /// Sets the breakpoint again once the page forgot about it, unless the client removed it in the meantime.
    fn reapply_breakpoint(&self, place: &Place) {
        let (location, options) = {
            let mut breakpoints = self.breakpoints.borrow_mut();
            let breakpoint = breakpoints
                .iter_mut()
                .find(|it| it.place.tab.frame_page() == place.tab.frame_page() && it.place.location == place.location);
            let Some(breakpoint) = breakpoint else {
                return;
            };
            // The same source has another ID in the new page.
            breakpoint.place = Place {
                tab: self.tab.clone(),
                location: by_name(place.location.clone()),
            };
            (breakpoint.place.location.clone(), breakpoint.options.clone())
        };
        self.tab.set_debugger_breakpoint(&location, &options, |_| {});
    }

    /// The place that the request is about, or the error to reply with.
    fn requested_place(&self, data: &Object) -> Result<Place, Object> {
        let location = data
            .object("location")
            .ok_or_else(|| missing_parameter_packet("location"))?;
        let line = location
            .integer("line")
            .ok_or_else(|| missing_parameter_packet("location.line"))?;
        let column = match location.member("column").filter(|column| !column.is_null()) {
            Some(column) => Some(integer(column).ok_or_else(|| missing_parameter_packet("location.column"))?),
            None => None,
        };

        let source_actor = location.string("sourceId");
        let source = source_actor.and_then(|name| self.context.actor::<SourceActor>(name));
        let (tab, source_id, filename) = match (source, location.string("sourceUrl"), source_actor) {
            (Some(source), _, _) => {
                let description = source.source();
                (
                    source.tab().clone(),
                    Some(description.id),
                    description.display_url.clone(),
                )
            }
            (None, Some(url), _) => (self.tab.clone(), None, url.to_owned()),
            (None, None, Some(source_actor)) => return Err(unknown_actor_packet(source_actor)),
            (None, None, None) => return Err(missing_parameter_packet("location.sourceUrl")),
        };
        let location = DebuggerBreakpointLocation {
            source_id,
            filename,
            line,
            column,
        };
        Ok(Place { tab, location })
    }

    fn set_breakpoint(self: Rc<Self>, place: Place, data: &Object, reply: Reply) {
        let options = data.object("options").map(parse_options).unwrap_or_default();
        let tab = place.tab.clone();
        tab.set_debugger_breakpoint(&place.location.clone(), &options.clone(), move |result| {
            if let Err(message) = result {
                fail(reply, &message);
                return;
            }
            self.remember(place, options);
            reply.done();
        });
    }

    fn remember(&self, place: Place, options: DebuggerBreakpointOptions) {
        let mut breakpoints = self.breakpoints.borrow_mut();
        match breakpoints
            .iter_mut()
            .find(|it| it.place.represents_same_breakpoint_as(&place))
        {
            Some(breakpoint) => breakpoint.options = options,
            None => breakpoints.push(Breakpoint { place, options }),
        }
    }

    fn remove_breakpoint(self: Rc<Self>, place: Place, reply: Reply) {
        // The page may know the breakpoint by the ID of its source, which the client need not give.
        let mut place = self
            .breakpoints
            .borrow()
            .iter()
            .find(|it| it.place.represents_same_breakpoint_as(&place))
            .map_or(place, |breakpoint| breakpoint.place.clone());
        if !place.tab.is_reachable() {
            // The frame has gone, and the other pages know the breakpoint by the name of the source.
            place = Place {
                tab: self.tab.clone(),
                location: by_name(place.location),
            };
        }
        let tab = place.tab.clone();
        tab.remove_debugger_breakpoint(&place.location.clone(), move |result| {
            if let Err(message) = result {
                fail(reply, &message);
                return;
            }
            let mut breakpoints = self.breakpoints.borrow_mut();
            if let Some(index) = breakpoints
                .iter()
                .position(|it| it.place.represents_same_breakpoint_as(&place))
            {
                breakpoints.remove(index);
            }
            reply.done();
        });
    }
}

fn parse_options(options: &Object) -> DebuggerBreakpointOptions {
    let expression = |name| options.string(name).filter(|it| !it.is_empty()).map(str::to_owned);
    DebuggerBreakpointOptions {
        condition: expression("condition"),
        log_value: expression("logValue"),
        show_stacktrace: options.bool("showStacktrace").unwrap_or(false),
    }
}

fn fail(reply: Reply, message: &str) {
    reply.fail("breakpointFailed", message);
}

impl Actor for BreakpointListActor {
    fn context(&self) -> &Rc<ActorContext> {
        &self.context
    }

    fn handle(self: Rc<Self>, request: Request) {
        let Request { kind, data, reply } = request;
        match kind.as_str() {
            "setBreakpoint" => match self.requested_place(&data) {
                Ok(place) => self.set_breakpoint(place, &data, reply),
                Err(packet) => reply.send(packet),
            },
            "removeBreakpoint" => match self.requested_place(&data) {
                Ok(place) => self.remove_breakpoint(place, reply),
                Err(packet) => reply.send(packet),
            },
            // FIXME: Implement XHR and event breakpoints.
            "setXHRBreakpoint" | "removeXHRBreakpoint" | "setActiveEventBreakpoints" => reply.done(),
            _ => reply.unrecognized(&kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Weak;

    use serde_json::{Value, json};

    use super::*;
    use crate::fake_host::{TAB, TestBench, TestClient};
    use crate::host::HostRequest;
    use crate::host::sources::{SourceDescription, SourceIdentifier};
    use crate::scope::Scope;

    const URL: &str = "https://example.com/a.js";

    fn open(bench: &TestBench) -> (TestClient, Rc<BreakpointListActor>) {
        let client = bench.open(Scope::AllTabs);
        let list = BreakpointListActor::register(&client.context(), &client.inspected_tab(TAB));
        bench
            .host
            .set_answer(HostRequest::SetDebuggerBreakpoint, Ok(Value::Null));
        bench
            .host
            .set_answer(HostRequest::RemoveDebuggerBreakpoint, Ok(Value::Null));
        (client, list)
    }

    fn register_source(client: &TestClient) -> Rc<SourceActor> {
        let source = SourceDescription {
            id: SourceIdentifier {
                document_id: 1,
                script_id: 2,
            },
            url: Some(URL.to_owned()),
            display_url: URL.to_owned(),
            introduction_type: "scriptElement".to_owned(),
            content_type: "text/javascript".to_owned(),
            is_inline_source: false,
            source_start_line: 1,
            source_start_column: 0,
            source_length: 0,
        };
        SourceActor::register(&client.context(), &client.inspected_tab(TAB), Weak::new(), source)
    }

    #[test]
    fn breakpoints_are_set_and_removed() {
        let bench = TestBench::new();
        let (client, list) = open(&bench);
        let source = register_source(&client);
        let name = list.context().name();
        let request = |kind: &str, location: Value, options: Value| {
            client.request(json!({ "to": name, "type": kind, "location": location, "options": options }))
        };
        let done = json!({ "from": name });

        let by_source = json!({ "sourceId": source.context().name(), "sourceUrl": "wrong.js", "line": 4 });
        let options = json!({ "condition": "a", "logValue": "", "showStacktrace": true });
        assert_eq!(request("setBreakpoint", by_source, options), done);
        let by_url = json!({ "sourceId": "gone", "sourceUrl": URL, "line": 4, "column": null });
        assert_eq!(request("removeBreakpoint", by_url.clone(), Value::Null), done);

        let location = json!({
            "sourceId": { "documentId": 1, "scriptId": 2 },
            "filename": URL,
            "line": 4,
            "column": null,
        });
        let options = json!({ "condition": "a", "logValue": null, "showStacktrace": true });
        assert_eq!(
            bench.host.take_requests(),
            [
                (
                    HostRequest::SetDebuggerBreakpoint,
                    TAB,
                    json!({ "location": location, "options": options })
                ),
                (
                    HostRequest::RemoveDebuggerBreakpoint,
                    TAB,
                    json!({ "location": location })
                ),
            ]
        );
        assert!(list.breakpoints.borrow().is_empty());

        bench
            .host
            .set_answer(HostRequest::SetDebuggerBreakpoint, Err("No such line"));
        assert_eq!(
            request("setBreakpoint", by_url, Value::Null),
            json!({ "error": "breakpointFailed", "message": "No such line", "from": name })
        );
        assert!(list.breakpoints.borrow().is_empty());
    }

    #[test]
    fn locations_are_checked() {
        let bench = TestBench::new();
        let (client, list) = open(&bench);
        let name = list.context().name();
        let error = |location: Value| {
            let reply = client.request(json!({ "to": name, "type": "setBreakpoint", "location": location }));
            format!("{}: {}", reply["error"], reply["message"]).replace('"', "")
        };
        let missing = |name| format!("missingParameter: Missing parameter: '{name}'");
        assert_eq!(error(json!(1)), missing("location"));
        assert_eq!(error(json!({ "sourceUrl": URL })), missing("location.line"));
        assert_eq!(
            error(json!({ "sourceUrl": URL, "line": 1_u64 << 32 })),
            missing("location.line")
        );
        assert_eq!(
            error(json!({ "sourceUrl": URL, "line": 1, "column": "2" })),
            missing("location.column")
        );
        assert_eq!(error(json!({ "line": 1 })), missing("location.sourceUrl"));
        assert_eq!(
            error(json!({ "line": 1, "sourceId": name })),
            format!("unknownActor: Unknown actor: '{name}'")
        );
        assert_eq!(bench.host.take_requests(), []);
    }

    #[test]
    fn breakpoints_are_set_again_in_the_next_page() {
        let bench = TestBench::new();
        let (client, list) = open(&bench);
        let source = register_source(&client);
        for line in [4, 5] {
            let location = json!({ "sourceId": source.context().name(), "line": line });
            client.request(json!({ "to": list.context().name(), "type": "setBreakpoint", "location": location }));
        }
        bench.host.take_requests();

        // The page never heard of the breakpoint if it runs in another process.
        bench
            .host
            .set_answer(HostRequest::RemoveDebuggerBreakpoint, Err("No such breakpoint"));
        list.reapply_breakpoints();
        bench.pump();
        let requests = bench.host.take_requests();
        let of_kind = |kind| {
            requests
                .iter()
                .filter(move |request| request.0 == kind)
                .map(|request| (&request.2["location"]["sourceId"], &request.2["location"]["line"]))
                .collect::<Vec<_>>()
        };
        let id = json!({ "documentId": 1, "scriptId": 2 });
        assert_eq!(
            of_kind(HostRequest::RemoveDebuggerBreakpoint),
            [(&id, &json!(4)), (&id, &json!(5))]
        );
        assert_eq!(
            of_kind(HostRequest::SetDebuggerBreakpoint),
            [(&Value::Null, &json!(4)), (&Value::Null, &json!(5))]
        );
    }
}
