/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The cookies that documents get and set with document.cookie, which the Browser keeps.

use std::rc::Rc;

use ak::Utf16String;
use ak::time::UnixDateTime;
use libcore_rust::anonymous_buffer::SharedMemoryMapping;
use libhttp_rust::cookie::parse_cookie;
use libhttp_rust::ipc_types::HTTP_Cookie_CookieVersion as CookieVersion;
use libipc_rust::url::Url as WireUrl;
use libjs_rust::api::Vm;
use liburl_rust::Url;

use super::state::PageState;
use crate::dom::document::CppDocument;
use crate::html::window_or_worker_global_scope::global_scope_objects;
use crate::ipc_types::web_content_client::messages::DidRequestCookie;

/// The cookie-string that the document of a Window read last.
pub(crate) struct ReadCookie {
    cookie: Utf16String,
    url: Rc<Url>,
    version: CookieVersion,
    /// When the first of the cookies in the string expires, if any does.
    earliest_expiry: Option<UnixDateTime>,
}

impl ReadCookie {
    fn is_current(&self, url: &Rc<Url>, versions: Option<&SharedMemoryMapping>) -> bool {
        Rc::ptr_eq(&self.url, url)
            && versions.and_then(|versions| current_version(versions, self.version.index)) == Some(self.version.version)
            && self.earliest_expiry.is_none_or(|expiry| UnixDateTime::now() <= expiry)
    }
}

/// The version in the buffer that the Browser counts up whenever a cookie of the domain at the index changes.
fn current_version(versions: &SharedMemoryMapping, index: u32) -> Option<u64> {
    let mut version = [0; size_of::<u64>()];
    let offset = usize::try_from(index).ok()?.checked_mul(version.len())?;
    versions.copy_to(offset, &mut version).ok()?;
    Some(u64::from_ne_bytes(version))
}

/// The cookie-string for the document's URL for a "non-HTTP" API.
pub(crate) fn cookie_string(document: &CppDocument) -> Utf16String {
    let page = PageState::of_document(document);
    let url = document.shared_url();
    let environment = document.relevant_settings_object();
    let objects = global_scope_objects(Vm::of_this_thread(), environment.realm());
    if let Some(read) = &*objects.document_cookie.borrow()
        && read.is_current(&url, page.cookie_versions.borrow().as_ref())
    {
        return read.cookie.clone();
    }

    let response = page.client.ask_browser(DidRequestCookie {
        page_id: page.client.id(),
        environment_id: environment.id().into(),
        url: WireUrl::from_serialization(url.as_str()),
    });
    let answer = response.expect("a document with cookies is in a page of a tab").cookie;
    let cookie = Utf16String::from_wtf8(answer.cookie.as_bytes()).expect("a Utf8String has valid bytes");
    *objects.document_cookie.borrow_mut() = answer.version.map(|version| {
        Box::new(ReadCookie {
            cookie: cookie.clone(),
            url,
            version,
            earliest_expiry: answer.earliest_expiry,
        })
    });
    cookie
}

/// Receives a set-cookie-string for the document's URL via a "non-HTTP" API.
pub(crate) fn receive_set_cookie_string(document: &CppDocument, set_cookie_string: &str) {
    let url = document.shared_url();
    let Some(cookie) = parse_cookie(url.serialize_path(), set_cookie_string) else {
        return;
    };
    let environment = document.relevant_settings_object();
    document
        .page()
        .client()
        .set_cookie_from_script(&environment, &url, cookie);
}
