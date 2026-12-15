/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::rc::Rc;

use libhttp_rust::cache::{CacheMode, TEST_CACHE_ENABLED_HEADER};
use libipc_rust::wire::ByteString;

use super::harness::{
    TemporaryDirectory, TestHttpServer, TestService, create_test_disk_cache, default_options, header,
    network_isolation_key, run_test, start_request,
};
use crate::ipc_types::{
    HTTP_CacheMode, HTTP_Cookie_IncludeCredentials, RequestServer_SiteBinding, request_server, request_server_control,
    request_server_control_client,
};
use crate::server::Options;

const FILTER_ID: u64 = 42;
const BODY: &str = "hello filter";

#[derive(Clone, Copy, PartialEq)]
enum FilterAction {
    /// Writes the body in upper case once all of it arrived, then closes.
    UpperCaseAndClose,
    /// Disconnects as soon as the first bytes arrive, without writing.
    DisconnectAtOnce,
}

#[derive(Default)]
struct FilterLog {
    received: Vec<u8>,
    finished: bool,
    failed: Option<bool>,
}

fn response(status: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nCache-Control: max-age=3600\r\n\
         Connection: close\r\n\r\n{BODY}",
        BODY.len()
    )
}

fn filtered_request(request_id: u64, url: &str) -> request_server::messages::StartRequest {
    request_server::messages::StartRequest {
        request_headers: vec![header(TEST_CACHE_ENABLED_HEADER, "1")],
        network_isolation_key: Some(network_isolation_key("http://localhost", Some("http://localhost"))),
        include_credentials: HTTP_Cookie_IncludeCredentials::No,
        web_request_type: ByteString(b"xmlhttprequest".to_vec()),
        ..start_request(request_id, url)
    }
}

/// Answers what the service asks of the UI process, and filters each response body as `action` says.
fn act_as_filter(
    service: &TestService,
    message: request_server_control_client::Message,
    action: FilterAction,
    log: &RefCell<FilterLog>,
) {
    use request_server_control_client::Message;
    match message {
        Message::WebRequestHeadersReceived(received) => {
            service.post(request_server_control::messages::FilterResponseBody {
                web_request_id: received.web_request_id,
                filter_id: FILTER_ID,
            });
            service.post(request_server_control::messages::DecidedWebRequest {
                web_request_id: received.web_request_id,
                cancel: false,
                redirect_url: None,
                response_body: None,
                response_content_type: Default::default(),
                replaces_headers: false,
                headers: Vec::new(),
                extension_request_id: 0,
            });
        }
        Message::ResponseBodyFilterData(data) => {
            assert_eq!(data.filter_id, FILTER_ID);
            log.borrow_mut().received.extend_from_slice(&data.data);
            if action == FilterAction::DisconnectAtOnce {
                service.post(request_server_control::messages::DisconnectResponseBodyFilter { filter_id: FILTER_ID });
                return;
            }
            service.post(request_server_control::messages::AcknowledgeResponseBodyFilterData {
                filter_id: FILTER_ID,
                byte_count: data.data.len() as u32,
            });
        }
        Message::ResponseBodyFilterFinished(finished) => {
            assert_eq!(finished.filter_id, FILTER_ID);
            log.borrow_mut().finished = true;
            if action == FilterAction::UpperCaseAndClose {
                let data = log.borrow().received.to_ascii_uppercase();
                service.post(request_server_control::messages::WriteFilteredResponseBody {
                    filter_id: FILTER_ID,
                    data,
                });
                service.post(request_server_control::messages::CloseResponseBodyFilter { filter_id: FILTER_ID });
            }
        }
        Message::ResponseBodyFilterFailed(failed) => {
            assert_eq!(failed.filter_id, FILTER_ID);
            log.borrow_mut().failed = Some(failed.redirected);
        }
        _ => {}
    }
}

/// Fetches a response through a filter, and gives the body and the headers that the client got.
async fn fetch_filtered(
    service: &mut TestService,
    url: &str,
    action: FilterAction,
    log: &Rc<RefCell<FilterLog>>,
) -> (Vec<u8>, Vec<String>) {
    service.post(request_server_control::messages::SetWebRequestInterception {
        before_request: false,
        before_send_headers: false,
        headers_received: true,
        finished: false,
    });
    let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
    client.post(filtered_request(1, url));
    let headers = service
        .handle_messages_until(client.wait_for_headers(1), |service, message| {
            act_as_filter(service, message, action, log);
        })
        .await;
    let body = service
        .handle_messages_until(client.read_whole_body(1), |service, message| {
            act_as_filter(service, message, action, log);
        })
        .await;
    let header_names = headers
        .response_headers
        .iter()
        .map(|header| String::from_utf8_lossy(&header.name.0).to_ascii_lowercase())
        .collect();
    (body, header_names)
}

#[test]
fn the_client_gets_what_the_filter_writes() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(response("200 OK")).await;
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, header_names) =
            fetch_filtered(&mut service, &server.url("/"), FilterAction::UpperCaseAndClose, &log).await;
        assert_eq!(body, BODY.to_ascii_uppercase().as_bytes());
        assert_eq!(log.borrow().received, BODY.as_bytes());
        assert!(log.borrow().finished);
        assert!(!header_names.iter().any(|name| name == "content-length"));
    });
}

#[test]
fn a_filter_that_disconnects_before_writing_lets_the_whole_body_through() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(response("200 OK")).await;
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, _) = fetch_filtered(&mut service, &server.url("/"), FilterAction::DisconnectAtOnce, &log).await;
        assert_eq!(body, BODY.as_bytes());
        assert_eq!(log.borrow().failed, None);
    });
}

#[test]
fn a_redirect_is_not_filtered() {
    run_test(default_options(), async |mut service| {
        let server = TestHttpServer::start(response("302 Found")).await;
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, _) = fetch_filtered(&mut service, &server.url("/"), FilterAction::UpperCaseAndClose, &log).await;
        assert_eq!(body, BODY.as_bytes());
        assert_eq!(log.borrow().failed, Some(true));
        assert!(log.borrow().received.is_empty());
    });
}

#[test]
fn a_response_from_the_cache_is_filtered_and_the_cache_keeps_the_original() {
    let cache_directory = TemporaryDirectory::new("response-body-filter");
    let options = Options {
        disk_cache: Some(create_test_disk_cache(&cache_directory)),
        ..default_options()
    };
    run_test(options, async |mut service| {
        let server = TestHttpServer::start(response("200 OK")).await;
        let url = server.url("/");
        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, _) = fetch_filtered(&mut service, &url, FilterAction::UpperCaseAndClose, &log).await;
        assert_eq!(body, BODY.to_ascii_uppercase().as_bytes());

        let log = Rc::new(RefCell::new(FilterLog::default()));
        let (body, _) = fetch_filtered(&mut service, &url, FilterAction::UpperCaseAndClose, &log).await;
        assert_eq!(body, BODY.to_ascii_uppercase().as_bytes());
        assert_eq!(log.borrow().received, BODY.as_bytes());
        server.wait_for_requests(1).await;
        assert_eq!(server.request_heads().len(), 1);

        let mut client = service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(request_server::messages::StartRequest {
            cache_mode: HTTP_CacheMode(CacheMode::OnlyIfCached),
            web_request_type: ByteString(Vec::new()),
            ..filtered_request(2, &url)
        });
        assert_eq!(client.read_whole_body(2).await, BODY.as_bytes());
    });
}
