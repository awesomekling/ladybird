#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import http.server
import json
import runpy
import subprocess
import sys
import tempfile
import threading
import time

from pathlib import Path

# A site that is visited for the first time gets the RequestServer that was launched ahead of it, which then keeps the
# disk cache of that site. Only Windows lets a sandboxed process reach a directory that it was not launched with.

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/favicon.ico":
            self.send_error(404)
            return
        body = b"<!doctype html><title>Spare RequestServer test</title>"
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "max-age=600")
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):
        pass


def wait_for(get_result, description):
    deadline = time.monotonic() + helpers["EVENT_TIMEOUT_SECONDS"]
    while True:
        result = get_result()
        if result:
            return result
        if time.monotonic() >= deadline:
            raise AssertionError(f"Timed out waiting for {description}")
        time.sleep(0.1)


def request_servers(webdriver_pid):
    output = subprocess.check_output(
        [
            "powershell",
            "-NoProfile",
            "-Command",
            "@(Get-CimInstance Win32_Process -Filter \"Name LIKE 'ladybird%'\""
            " | Select-Object ProcessId, ParentProcessId, Name, CommandLine) | ConvertTo-Json",
        ],
        text=True,
    )
    processes = json.loads(output) if output.strip() else []
    if isinstance(processes, dict):
        processes = [processes]
    family = {webdriver_pid}
    while True:
        children = {process["ProcessId"] for process in processes if process["ParentProcessId"] in family}
        if children <= family:
            break
        family |= children
    return {
        process["ProcessId"]: process["CommandLine"] or ""
        for process in processes
        if process["ProcessId"] in family and process["Name"].startswith("ladybird-net")
    }


def spare_request_server(webdriver_pid, other_than=None):
    servers = request_servers(webdriver_pid)
    spares = [pid for pid, command in servers.items() if "--cache-path" not in command and pid != other_than]
    return spares[0] if spares else None


def site_caches_with_entries(profile):
    return [
        directory
        for directory in Path(profile).rglob("RequestServer/Sites/*/Cache")
        if any(".db" not in entry.name for entry in directory.iterdir())
    ]


with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as profile:
    server = helpers["LocalHTTPServer"](("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    process, port = helpers["launch_webdriver"](sys.argv[1], "--headless", "--profile-path", profile)
    try:
        session = helpers["create_session"](port)

        def navigate(host):
            url = f"http://{host}:{server.server_port}/"
            status, _, raw = helpers["request"](port, "POST", f"/session/{session}/url", {"url": url})
            assert status == 200, raw

        navigate("127.0.0.1")
        spare = wait_for(lambda: spare_request_server(process.pid), "a spare RequestServer")
        wait_for(lambda: len(site_caches_with_entries(profile)) == 1, "the first site's cache")

        navigate("localhost")
        wait_for(lambda: len(site_caches_with_entries(profile)) == 2, "the second site's cache")
        assert spare in request_servers(process.pid), "The spare ended instead of serving the second site"
        wait_for(lambda: spare_request_server(process.pid, other_than=spare), "another spare RequestServer")

        helpers["request"](port, "DELETE", f"/session/{session}")
        wait_for(lambda: not request_servers(process.pid), "every RequestServer to end with the browser")
    finally:
        process.terminate()
        process.wait(timeout=30)
        server.shutdown()

print("PASS: the spare RequestServer serves the next site and keeps its disk cache")
