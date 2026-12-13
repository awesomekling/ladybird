/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The key of the CSS image resource of a document that a url() image names, see the bindings crate's
//! css::image_resources.

use core::ffi::c_void;
use core::ptr::NonNull;

use liburl_rust::{BasicParseOptions, Url, basic_parse};

use crate::css::style_value::{ImagePayload, RetainedString, StyleValueData};

/// Inputs to a resource lookup that does not depend on the document URL or base URL.
pub struct ImageResourceSource {
    url: RetainedString,
    base_url: RetainedString,
}

impl ImageResourceSource {
    /// An unmodified URL with a stylesheet base can reuse a previous resolution of the same pair.
    /// The first lookup must have successfully parsed the stylesheet base.
    ///
    /// # Safety
    ///
    /// `image` must point at a live style value.
    pub unsafe fn matches(&self, image: NonNull<c_void>) -> bool {
        // SAFETY: Guaranteed by the caller.
        let StyleValueData::Image(image) = (unsafe { image.cast::<StyleValueData>().as_ref() }) else {
            return false;
        };
        image.resource_context.has_base_url
            && image.url_modifiers.as_slice().is_empty()
            && self.url == image.url
            && self.base_url == image.resource_context.base_url
    }
}

// The kinds of a request URL modifier, as CSS::RequestURLModifier::Type numbers them.
const CROSS_ORIGIN_MODIFIER: u8 = 0;
const INTEGRITY_MODIFIER: u8 = 1;
const REFERRER_POLICY_MODIFIER: u8 = 2;

/// What tells the CSS image resources of a document apart: the URL a url() image resolves to, and the values of its
/// request modifiers.
pub struct ImageResourceKey {
    /// The serialization of the URL.
    pub url: String,
    pub source: Option<ImageResourceSource>,
    /// The CSS::CrossOriginModifierValue plus one, or 0 for none.
    pub cross_origin: u8,
    pub integrity: Option<Vec<u16>>,
    /// The CSS::ReferrerPolicyModifierValue plus one, or 0 for none.
    pub referrer_policy: u8,
}

/// The key of the resource that the url() image `image` names: its URL resolved against the base URL of its style
/// sheet, or `document_base_url` for a value without one, or against `document_url` where it is a local URL. None for
/// any other value, and for a URL that does not parse.
///
/// # Safety
///
/// `image` must point at a live style value.
pub unsafe fn image_resource_key(
    image: NonNull<c_void>,
    document_url: impl FnOnce() -> Url,
    document_base_url: impl FnOnce() -> Url,
) -> Option<ImageResourceKey> {
    // SAFETY: Guaranteed by the caller.
    let StyleValueData::Image(image) = (unsafe { image.cast::<StyleValueData>().as_ref() }) else {
        return None;
    };
    let ImagePayload {
        url,
        url_modifiers,
        resource_context,
        ..
    } = &**image;
    if url.is_empty() {
        return None;
    }
    // https://drafts.csswg.org/css-values-4/#local-urls
    // NB: A fragment-only image reference follows the document URL rather than a stylesheet or base element.
    let mut source = None;
    let base_url = if url.is_fragment() {
        document_url()
    } else if resource_context.has_base_url
        && let Some(base) = basic_parse(resource_context.base_url.url_input(), BasicParseOptions::new())
    {
        if url_modifiers.as_slice().is_empty() {
            source = Some(ImageResourceSource {
                url: url.clone(),
                base_url: resource_context.base_url.clone(),
            });
        }
        base
    } else {
        document_base_url()
    };
    let url = basic_parse(url.url_input(), BasicParseOptions::new().base_url(&base_url))?;
    // NB: The modifier steps run in sequence, so a later modifier of a kind overrides an earlier one.
    let mut key = ImageResourceKey {
        url: url.into(),
        source,
        cross_origin: 0,
        integrity: None,
        referrer_policy: 0,
    };
    for modifier in url_modifiers.as_slice() {
        match modifier.modifier_type() {
            CROSS_ORIGIN_MODIFIER => key.cross_origin = modifier.enum_value() + 1,
            INTEGRITY_MODIFIER => key.integrity = Some(modifier.string_value().units().to_vec()),
            REFERRER_POLICY_MODIFIER => key.referrer_policy = modifier.enum_value() + 1,
            _ => {}
        }
    }
    Some(key)
}
