/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What libweb_rust has the page tell the user interface of a document.

use std::borrow::Cow;

use ak::Utf16String;
use libcompositing_rust::css_pixels::CssPixels;
use libgfx_rust::IntPoint;
use libipc_rust::wire::{ByteString, Decode, Encode};
use libjs_rust::api::Vm;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::page::Notice;

use super::state::PageState;
use crate::dom::document::document_of;
use crate::ipc_types::web_content_client::messages::{
    DidChangePictureInPicturePlayerControlsVisibility, DidChangeScreenWakeLockState, DidChangeThemeColor,
    DidChangeTitle, DidCompletelyFinishLoading, DidDispatchDomContentLoaded,
    DidDispatchDomContentLoadedForServiceWorkerJobs, DidEnterTooltipArea, DidFocusWebAuthenticationField,
    DidLeaveTooltipArea, DidRequestFocusingStepsForNavigable, DidRequestSequentialFocusNavigationIntoNavigable,
    DidRequestSequentialFocusNavigationOutOfNavigable, DidSetTextFragmentIndicationVisibility,
    DidShowValidationMessage, DidUpdateChildFrameViewport, DidUpdateEditingHistoryState,
};

/// WebView::MAX_PAGE_TITLE_LENGTH, the most code units of a title that the Browser takes.
const MAX_PAGE_TITLE_LENGTH: usize = 4096;

/// Web::ScreenWakeLockState.
#[repr(i32)]
#[derive(Clone, Copy, PartialEq, Eq, Encode, Decode)]
pub(crate) enum ScreenWakeLockState {
    Released,
    Acquired,
}

/// The title, cut to the length that the Browser takes, and not inside a surrogate pair.
fn truncate_title(title: &Utf16String) -> libipc_rust::wire::Utf16String {
    let mut units: Cow<'_, [u16]> = title.to_utf16();
    if units.len() > MAX_PAGE_TITLE_LENGTH {
        let ends_in_pair = (0xd800..0xdc00).contains(&units[MAX_PAGE_TITLE_LENGTH - 1]);
        units
            .to_mut()
            .truncate(MAX_PAGE_TITLE_LENGTH - usize::from(ends_in_pair));
    }
    libipc_rust::wire::Utf16String(units.into_owned())
}

pub(super) fn tell_user_interface(document: &NodeCell, notice: Notice) {
    let document = document_of(Vm::of_this_thread(), document);
    let page = PageState::of_document(&document);
    let client = &page.client;
    // NB: The page of an SVG image has no Browser to tell, and its document has no ID.
    if client.connection_to_browser().is_none() {
        return;
    }
    let page_id = client.id();
    match notice {
        Notice::Title(title) => client.post_to_browser(DidChangeTitle {
            page_id,
            title: truncate_title(&title),
        }),
        Notice::ThemeColor(color) => client.post_to_browser(DidChangeThemeColor { page_id, color }),
        Notice::EditingHistoryState { can_undo, can_redo } => {
            client.post_to_browser(DidUpdateEditingHistoryState {
                page_id,
                can_undo,
                can_redo,
            });
        }
        Notice::WebAuthenticationFieldFocused => client.post_to_browser(DidFocusWebAuthenticationField {
            page_id,
            document_id: document.cross_process_id(),
        }),
        Notice::AdvisoryInformation(text) => client.post_to_browser(DidEnterTooltipArea {
            page_id,
            title: ByteString(text.to_utf8().into()),
        }),
        Notice::ValidationMessage { position, message } => {
            if let Some(navigable) = document.navigable() {
                let scale = client.device_pixels_per_css_pixel();
                let in_device_pixels = |length: CssPixels| (length.to_double() * scale) as i32;
                client.post_to_browser(DidShowValidationMessage {
                    page_id,
                    local_root_id: navigable.local_root().id(),
                    position: IntPoint {
                        x: in_device_pixels(position.x),
                        y: in_device_pixels(position.y),
                    },
                    message: (&message).into(),
                });
            }
        }
        Notice::NoAdvisoryInformation => client.post_to_browser(DidLeaveTooltipArea { page_id }),
        Notice::TextFragmentIndicationVisibility(visible) => {
            client.post_to_browser(DidSetTextFragmentIndicationVisibility { page_id, visible });
        }
        Notice::DomContentLoaded => {
            if let Some(navigable) = document.navigable() {
                client.post_to_browser(DidDispatchDomContentLoaded {
                    page_id,
                    navigable_id: navigable.id(),
                    document_id: document.cross_process_id(),
                });
            }
        }
        Notice::CompletelyFinishedLoading => {
            if let Some(navigable) = document.navigable() {
                client.post_to_browser(DidCompletelyFinishLoading {
                    page_id,
                    navigable_id: navigable.id(),
                    document_id: document.cross_process_id(),
                });
            }
        }
        Notice::ReleasesServiceWorkerJobs => {
            client.post_to_browser(DidDispatchDomContentLoadedForServiceWorkerJobs {
                page_id,
                environment_id: document.relevant_settings_object().id().into(),
            });
        }
        Notice::PictureInPicturePlayerControlsVisibility(shown) => {
            client.post_to_browser(DidChangePictureInPicturePlayerControlsVisibility { page_id, shown });
        }
        Notice::ContentNavigableViewport {
            navigable_id,
            viewport,
            device_pixel_ratio,
        } => client.post_to_browser(DidUpdateChildFrameViewport {
            page_id,
            frame_id: navigable_id,
            viewport_rect: viewport.rect,
            viewport_intersection: viewport.intersection,
            device_pixel_ratio,
            zoom: viewport.zoom,
        }),
        Notice::RequestsFocusingSteps {
            navigable_id,
            focus_trigger,
        } => client.post_to_browser(DidRequestFocusingStepsForNavigable {
            page_id,
            navigable_id,
            focus_trigger,
        }),
        Notice::RequestsSequentialFocusNavigationInto { navigable_id, forward } => {
            client.post_to_browser(DidRequestSequentialFocusNavigationIntoNavigable {
                page_id,
                navigable_id,
                forward,
            });
        }
        Notice::RequestsSequentialFocusNavigationOutOf { navigable_id, forward } => {
            client.post_to_browser(DidRequestSequentialFocusNavigationOutOfNavigable {
                page_id,
                navigable_id,
                forward,
            });
        }
        Notice::HoldsScreenWakeLock(holds) => {
            let old_count = page.screen_wake_lock_count.get();
            let count = if holds {
                old_count + 1
            } else {
                old_count.checked_sub(1).expect("only a held lock is released")
            };
            page.screen_wake_lock_count.set(count);
            let wake_lock_state = match (old_count, count) {
                (0, _) => ScreenWakeLockState::Acquired,
                (_, 0) => ScreenWakeLockState::Released,
                _ => return,
            };
            client.post_to_browser(DidChangeScreenWakeLockState {
                page_id,
                wake_lock_state,
            });
        }
    }
}
