/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::harness::{TestHttpServer, default_options, run_test, start_request};
use crate::ipc_types::RequestServer_SiteBinding;

/// Some servers send their responses uncompressed if the codings are in any other order.
#[test]
fn codings_are_in_the_order_that_servers_know() {
    run_test(default_options(), |mut service| async move {
        let server = TestHttpServer::start("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
        let client = &mut service.connect_client(RequestServer_SiteBinding::Unrestricted).await;
        client.post(start_request(1, &server.url("/")));
        client.wait_for_request_finished(1).await;

        let heads = server.request_heads();
        let accept_encoding = heads[0].lines().find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("accept-encoding: ")
                .map(str::to_owned)
        });
        assert_eq!(accept_encoding.as_deref(), Some("gzip, deflate, br, zstd"));
    });
}
