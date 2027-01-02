/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of where a document and its elements are scrolled to, and of the events that tell of it.

use core::cell::Cell;

use libsnapshot_rust::flags::SavedFlags;
use libsnapshot_rust::{Refusal, Snapshot, SnapshotFlags, Writer};

use crate::css::css_pixels::{CssPixelPoint, CssPixels};
use crate::css::parser::query_parser::{
    SCROLL_STATE_EDGE_BOTTOM, SCROLL_STATE_EDGE_LEFT, SCROLL_STATE_EDGE_RIGHT, SCROLL_STATE_EDGE_TOP,
};
use crate::css::scroll_state::{
    SnappedScrollContainer, last_scroll_direction_of, restore_snapped_scroll_container, set_last_scroll_direction_of,
    snapped_scroll_containers,
};
use crate::dom::bindings::{main_thread_and_node, may_run_script_and_node};
use crate::dom::cssom_view::{
    PendingScrollEventType, append_pending_scroll_event_at, element_scroll_offset, pending_scroll_events,
    store_element_scroll_offset, viewport_scroll_offset,
};
use crate::dom::event_target::EventTargetRef;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::is_in_shadow_tree_of_user_agent;
use crate::dom::page_snapshot::reference_to_node::ReferenceToNode;
use crate::dom::visual_viewport::DocumentVisualViewport;
use crate::html::input_shadow_tree::{create_shadow_tree_if_needed, inner_text_element};
use crate::html::navigable_container::node_navigable;
use crate::html::window::WindowCore;
use crate::stage::{MainThread, OnMainThread};

/// In units of 1/64 CSS pixel.
type SavedOffset = (i32, i32);

fn saved_offset(offset: CssPixelPoint) -> SavedOffset {
    (offset.x.raw_value(), offset.y.raw_value())
}

fn offset_of((x, y): SavedOffset) -> CssPixelPoint {
    CssPixelPoint::new(CssPixels::from_raw(x), CssPixels::from_raw(y))
}

/// The edges that the last relative scrolls of a box went toward.
/// https://drafts.csswg.org/css-conditional-5/#scrolled
#[derive(SnapshotFlags)]
#[repr(u8)]
pub enum LastScrollDirection {
    #[snapshot("top")]
    Top = SCROLL_STATE_EDGE_TOP,
    #[snapshot("right")]
    Right = SCROLL_STATE_EDGE_RIGHT,
    #[snapshot("bottom")]
    Bottom = SCROLL_STATE_EDGE_BOTTOM,
    #[snapshot("left")]
    Left = SCROLL_STATE_EDGE_LEFT,
}

/// Where an element is scrolled to. For an input it is the box in its shadow tree that the text is in, as the file has
/// no such tree.
#[derive(Snapshot)]
pub struct SavedScrollPosition {
    #[snapshot("offset")]
    pub(crate) offset: SavedOffset,
    #[snapshot("last direction")]
    pub(crate) last_direction: SavedFlags<LastScrollDirection>,
}

fn box_that_scrolls_for(element: NodeRef) -> NodeRef {
    let is_input = element.class_id() == NodeClassId::HTMLInputElement;
    is_input
        .then(|| inner_text_element(element))
        .flatten()
        .unwrap_or(element)
}

impl SavedScrollPosition {
    /// None for an element that is where a new one is.
    pub(super) fn of(element: NodeRef) -> Option<Self> {
        let scrolled = box_that_scrolls_for(element);
        let offset = saved_offset(element_scroll_offset(scrolled));
        let last_direction = last_scroll_direction_of(scrolled.document(), Some(scrolled));
        (offset != (0, 0) || last_direction != 0).then(|| Self {
            offset,
            last_direction: SavedFlags::new(last_direction),
        })
    }

    /// Scrolls the element before the page has any layout. Nobody hears of it.
    pub fn restore(&self, cx: impl OnMainThread, element: &NodeCell) {
        let (mut main_thread, element) = may_run_script_and_node(cx, element);
        // NB: The first style of an input makes its shadow tree, and a loaded page has no style yet.
        if element.class_id() == NodeClassId::HTMLInputElement {
            create_shadow_tree_if_needed(&mut main_thread, element);
        }
        let scrolled = box_that_scrolls_for(element);
        store_element_scroll_offset(&mut main_thread, scrolled, offset_of(self.offset));
        self.restore_last_direction(&mut main_thread, scrolled.document(), Some(scrolled));
    }

    /// Without an element, for the viewport.
    fn restore_last_direction(&self, main_thread: &mut MainThread<'_>, document: NodeRef, element: Option<NodeRef>) {
        let direction = Cell::new(0);
        self.last_direction.put_into(&direction);
        set_last_scroll_direction_of(main_thread, document, element, direction.get());
    }
}

/// Refuses the page for a part of an element, made by the browser, that is scrolled, unless the element says so itself.
pub(super) fn refuse_scrolled_part_of_element(part: NodeRef, writer: &mut Writer<'_>) {
    let is_scrolled =
        !element_scroll_offset(part).is_zero() || last_scroll_direction_of(part.document(), Some(part)) != 0;
    let host_says_so = part
        .root()
        .host()
        .is_some_and(|host| box_that_scrolls_for(host) == part);
    if is_scrolled && !host_says_so {
        writer.refuse("a part of an element that is scrolled");
    }
}

/// What a document has of its own scrolling, and of that of its elements besides where they are.
#[derive(Snapshot)]
pub struct SavedScrolling {
    #[snapshot("viewport")]
    pub(crate) viewport: SavedScrollPosition,
    /// The offset in the viewport and the scale of the part of it that shows while the page is zoomed with two fingers.
    /// https://drafts.csswg.org/cssom-view/#visual-viewport
    #[snapshot("offset of the visual viewport")]
    pub(crate) visual_viewport_offset: SavedOffset,
    #[snapshot("scale of the visual viewport")]
    pub(crate) visual_viewport_scale: f64,
    #[snapshot("snapped scroll containers")]
    pub(crate) snapped_scroll_containers: Vec<SnappedScrollContainer>,
    /// https://drafts.csswg.org/cssom-view-1/#document-pending-scroll-events
    #[snapshot("pending scroll events")]
    pub(crate) pending_scroll_events: Vec<SavedScrollEvent>,
    /// https://w3c.github.io/largest-contentful-paint/#has-dispatched-scroll-event
    #[snapshot("has dispatched scroll event")]
    pub(crate) has_dispatched_scroll_event: bool,
}

#[derive(Snapshot)]
pub(crate) struct SavedScrollEvent {
    #[snapshot("target")]
    target: ReferenceToNode,
    #[snapshot("type")]
    event_type: PendingScrollEventType,
}

impl SavedScrolling {
    pub fn of(cx: impl OnMainThread, document: NodeRef, window: &WindowCore) -> Self {
        let visual_viewport = DocumentVisualViewport::of(cx, document.cell());
        // NB: No script hears an event that an element in a shadow tree of the browser gets, and a page whose script has
        //     the VisualViewport is refused.
        let pending_scroll_events = pending_scroll_events(document)
            .into_iter()
            .filter_map(|(target, event_type)| Some((target.as_node()?, event_type)))
            .filter(|(target, _)| !is_in_shadow_tree_of_user_agent(*target))
            .map(|(target, event_type)| SavedScrollEvent {
                target: ReferenceToNode(target),
                event_type,
            });
        Self {
            viewport: SavedScrollPosition {
                offset: saved_offset(viewport_scroll_offset(document)),
                last_direction: SavedFlags::new(last_scroll_direction_of(document, None)),
            },
            visual_viewport_offset: saved_offset(visual_viewport.offset()),
            visual_viewport_scale: visual_viewport.scale(),
            pending_scroll_events: pending_scroll_events.collect(),
            snapped_scroll_containers: snapped_scroll_containers(&mut MainThread::of(cx), document),
            has_dispatched_scroll_event: window.has_dispatched_scroll_event(),
        }
    }

    /// Scrolls the document before it has any layout. Only the events that were due already tell of it.
    pub fn restore(self, cx: impl OnMainThread, document: &NodeCell, window: &WindowCore) -> Result<(), Refusal> {
        if !self.visual_viewport_scale.is_finite() || self.visual_viewport_scale < 1.0 {
            return Err(Refusal::damaged("the scale of a visual viewport"));
        }
        let (mut main_thread, node) = main_thread_and_node(cx, document);
        if let Some(navigable) = node_navigable(node) {
            navigable.set_viewport_scroll_offset(offset_of(self.viewport.offset));
        }
        self.viewport.restore_last_direction(&mut main_thread, node, None);
        DocumentVisualViewport::of(cx, document)
            .restore(offset_of(self.visual_viewport_offset), self.visual_viewport_scale);
        for container in &self.snapped_scroll_containers {
            restore_snapped_scroll_container(&mut main_thread, node, container);
        }
        for event in &self.pending_scroll_events {
            let target = EventTargetRef::from(event.target.0);
            append_pending_scroll_event_at(&mut main_thread, node, target, event.event_type);
        }
        if self.has_dispatched_scroll_event {
            window.set_has_dispatched_scroll_event();
        }
        Ok(())
    }
}
