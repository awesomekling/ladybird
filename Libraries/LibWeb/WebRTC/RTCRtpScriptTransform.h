/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefPtr.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Bindings/RTCRtpScriptTransform.h>

namespace Web::WebRTC {

// https://w3c.github.io/webrtc-encoded-transform/#rtcrtpscripttransform
// RTCRtpScriptTransform is implemented in Bindings/Rust/src/web_rtc/rtc_rtp_script_transform.rs.
class RTCRtpScriptTransform final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(RTCRtpScriptTransform, rtc_rtp_script_transform)

public:
    u64 transform_id() const;
    // Null once the worker is gone, or the transform was replaced.
    RefPtr<HTML::DedicatedWorkerThreadLink> worker_thread_link() const;
};

}
