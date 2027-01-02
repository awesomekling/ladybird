/*
 * Copyright (c) 2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SecurityPolicyViolationEvent, https://w3c.github.io/webappsec-csp/#securitypolicyviolationevent

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

// https://w3c.github.io/webappsec-csp/#enumdef-securitypolicyviolationeventdisposition
#[derive(Clone, Copy, PartialEq, Eq, Snapshot)]
#[repr(u8)]
pub(crate) enum SecurityPolicyViolationEventDisposition {
    #[snapshot("enforce")]
    Enforce,
    #[snapshot("report")]
    Report,
}

/// The dictionary SecurityPolicyViolationEventInit of ContentSecurityPolicy/SecurityPolicyViolationEvent.idl.
pub(crate) struct SecurityPolicyViolationEventInit {
    pub(crate) parent: EventInit,
    pub(crate) document_uri: UsvString,
    pub(crate) referrer: UsvString,
    pub(crate) blocked_uri: UsvString,
    pub(crate) violated_directive: Utf16String,
    pub(crate) effective_directive: Utf16String,
    pub(crate) original_policy: Utf16String,
    pub(crate) source_file: UsvString,
    pub(crate) sample: Utf16String,
    pub(crate) disposition: SecurityPolicyViolationEventDisposition,
    pub(crate) status_code: u16,
    pub(crate) line_number: u32,
    pub(crate) column_number: u32,
}

#[derive(Snapshot)]
struct SecurityPolicyViolationEventAttributes {
    #[snapshot("documentURI")]
    document_uri: UsvString,
    #[snapshot("referrer")]
    referrer: UsvString,
    #[snapshot("blockedURI")]
    blocked_uri: UsvString,
    #[snapshot("violatedDirective")]
    violated_directive: Utf16String,
    #[snapshot("effectiveDirective")]
    effective_directive: Utf16String,
    #[snapshot("originalPolicy")]
    original_policy: Utf16String,
    #[snapshot("sourceFile")]
    source_file: UsvString,
    #[snapshot("sample")]
    sample: Utf16String,
    #[snapshot("disposition")]
    disposition: SecurityPolicyViolationEventDisposition,
    #[snapshot("statusCode")]
    status_code: u16,
    #[snapshot("lineNumber")]
    line_number: u32,
    #[snapshot("columnNumber")]
    column_number: u32,
}

// https://w3c.github.io/webappsec-csp/#securitypolicyviolationevent
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct SecurityPolicyViolationEvent {
    #[snapshot("Event")]
    event: Event,
    #[gc(untraced)]
    #[snapshot("SecurityPolicyViolationEvent")]
    attributes: SecurityPolicyViolationEventAttributes,
}

inherits_event!(SecurityPolicyViolationEvent, Event, event);

impl Wrappable for SecurityPolicyViolationEvent {}

impl SecurityPolicyViolationEvent {
    pub(crate) fn create(
        vm: &Vm,
        event_name: &Utf16String,
        event_init: SecurityPolicyViolationEventInit,
    ) -> Ref<SecurityPolicyViolationEvent> {
        let event = Event::new::<SecurityPolicyViolationEvent>(event_name, &event_init.parent);
        allocate(vm, |_| SecurityPolicyViolationEvent {
            event,
            attributes: SecurityPolicyViolationEventAttributes {
                document_uri: event_init.document_uri,
                referrer: event_init.referrer,
                blocked_uri: event_init.blocked_uri,
                violated_directive: event_init.violated_directive,
                effective_directive: event_init.effective_directive,
                original_policy: event_init.original_policy,
                source_file: event_init.source_file,
                sample: event_init.sample,
                disposition: event_init.disposition,
                status_code: event_init.status_code,
                line_number: event_init.line_number,
                column_number: event_init.column_number,
            },
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: SecurityPolicyViolationEventInit,
    ) -> WebIdlResult<Ref<SecurityPolicyViolationEvent>> {
        Ok(Self::create(cx.vm(), &r#type, event_init_dict))
    }

    pub(crate) fn document_uri(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.attributes.document_uri.clone())
    }

    pub(crate) fn referrer(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.attributes.referrer.clone())
    }

    pub(crate) fn blocked_uri(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.attributes.blocked_uri.clone())
    }

    pub(crate) fn effective_directive(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.attributes.effective_directive.clone())
    }

    pub(crate) fn violated_directive(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.attributes.violated_directive.clone())
    }

    pub(crate) fn original_policy(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.attributes.original_policy.clone())
    }

    pub(crate) fn source_file(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<UsvString> {
        Ok(self.attributes.source_file.clone())
    }

    pub(crate) fn sample(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.attributes.sample.clone())
    }

    pub(crate) fn disposition(
        &self,
        _: &BrandedCallContext<'_>,
    ) -> WebIdlResult<SecurityPolicyViolationEventDisposition> {
        Ok(self.attributes.disposition)
    }

    pub(crate) fn status_code(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        Ok(self.attributes.status_code)
    }

    pub(crate) fn line_number(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.attributes.line_number)
    }

    pub(crate) fn column_number(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        Ok(self.attributes.column_number)
    }
}
