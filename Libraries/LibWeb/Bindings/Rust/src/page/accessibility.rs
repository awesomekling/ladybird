/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Sends the accessibility tree of a tab to the Browser, for its platform accessibility bridges, and then what changes
//! in it.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;

use ak::time::{Duration, MonotonicTime};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::dom::node_directory::unique_id_of;
use libweb_rust::html::accessibility_tree::{EncodedTreeChange, take_tree_change, update_layout_for_tree};

use super::state::PageStateRef;
use crate::bindings::promise::{TaskSource, WaitingSteps, queue_a_task};
use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::ipc_types::web_content_client::messages::{
    DidAccessibilityFocusChange, DidChangeAccessibilityTree, DidGetAccessibilityTree,
};
use crate::platform::timer::CppTimer;

const MINIMUM_UPDATE_INTERVAL: Duration = Duration::from_milliseconds(200);

unsafe extern "C" {
    /// Has each document of the page look again whether anything hears of every mutation in it.
    fn web_page_update_documents_with_mutation_listeners(page: *mut c_void);
}

/// The timers of a page that an assistive technology reads.
#[derive(Clone, Trace)]
struct Timers {
    update: CppTimer,
    focus: CppTimer,
}

struct LastPublish {
    /// The unique ID of the document whose tree the Browser was sent.
    document_id: i64,
    duration: Duration,
}

#[derive(Default, Trace)]
pub(super) struct AccessibilityUpdates {
    /// Whether an assistive technology has asked for the accessibility tree. Gates whether focus changes and DOM
    /// changes reach the Browser, so that only the users of assistive technologies pay for them.
    #[gc(untraced)]
    is_interested: Cell<bool>,
    timers: GcRefCell<Option<Timers>>,
    /// The interval of the update timer while it runs.
    #[gc(untraced)]
    wait: Cell<Option<Duration>>,
    #[gc(untraced)]
    publish_is_queued: Cell<bool>,
    #[gc(untraced)]
    last_publish: RefCell<Option<LastPublish>>,
    /// Set while the Browser waits for a tree that could not be sent, as it ignores changes until it has one.
    #[gc(untraced)]
    must_publish_whole_tree: Cell<bool>,
    /// The number of the last tree sent. Each change names the number of the tree it applies to, so the Browser can tell
    /// when it does not hold that tree.
    #[gc(untraced)]
    sequence: Cell<u64>,
    #[gc(untraced)]
    pending_focus: Cell<Option<i64>>,
}

#[derive(Clone, Trace)]
struct QueuePublish {
    page: PageStateRef,
}

impl WaitingSteps for QueuePublish {
    fn run(self, vm: &Vm) {
        let updates = &self.page.accessibility;
        updates.wait.set(None);
        if !updates.is_interested.get() || updates.publish_is_queued.replace(true) {
            return;
        }
        // The clock lanes only record frames beside a task, so the tree is built in one: the page keeps painting where
        // the compositor scrolls to while a large tree is built.
        queue_a_task(vm, TaskSource::Unspecified, self.page, |_, page| {
            if page.accessibility.publish_is_queued.replace(false) && page.accessibility.is_interested.get() {
                publish(page, false);
            }
        });
    }
}

#[derive(Clone, Trace)]
struct ReportFocus {
    page: PageStateRef,
}

impl WaitingSteps for ReportFocus {
    fn run(self, _: &Vm) {
        if let Some(focused_node_id) = self.page.accessibility.pending_focus.take()
            && self.page.accessibility.is_interested.get()
        {
            self.page.client.post_to_browser(DidAccessibilityFocusChange {
                page_id: self.page.client.id(),
                focused_node_id,
            });
        }
    }
}

impl AccessibilityUpdates {
    fn restart_update_timer(&self, interval: Duration) {
        let timers = self
            .timers
            .borrow()
            .clone()
            .expect("an assistive technology reads the page");
        timers.update.restart(interval);
        self.wait.set(Some(interval));
    }

    fn stop_update_timer(&self) {
        let timers = self.timers.borrow().clone();
        if let Some(timers) = timers {
            timers.update.stop();
        }
        self.wait.set(None);
    }

    /// Stops the updates of a page that closes, whose timers can still fire until the heap has swept it.
    pub(super) fn stop(&self) {
        self.is_interested.set(false);
        self.stop_update_timer();
    }

    /// Updates the tree after the shortest wait, as an assistive technology waits for what its own action changed: even
    /// if a longer wait is under way. What an action moved (the focus, a scroll position) isn't a DOM mutation, so no
    /// other path would send it.
    pub(super) fn did_perform_action(&self) {
        if self.is_interested.get() && self.wait.get().is_none_or(|wait| wait > MINIMUM_UPDATE_INTERVAL) {
            self.restart_update_timer(MINIMUM_UPDATE_INTERVAL);
        }
    }
}

/// Starts the updates, as an assistive technology has asked for the tree, or for tests.
pub(crate) fn start_updates(page: PageStateRef) {
    let updates = &page.accessibility;
    updates
        .timers
        .borrow_mut(Vm::of_this_thread())
        .get_or_insert_with(|| Timers {
            update: CppTimer::create_restartable(QueuePublish { page }),
            focus: CppTimer::create_restartable(ReportFocus { page }),
        });
    updates.is_interested.set(true);
    // SAFETY: The page is live.
    unsafe { web_page_update_documents_with_mutation_listeners(page.page()) };
}

/// Has the tree that the Browser holds follow a change to that of `document` soon.
pub(super) fn tree_changed(page: PageStateRef) {
    let updates = &page.accessibility;
    if !updates.is_interested.get() {
        return;
    }

    // Start the timer only while it isn't running, rather than restarting it: a restart on every mutation would push
    // the update out again each time, and a page that mutates faster than the interval (a clock, a ticker, a progress
    // counter, a live region logging output) would never get its tree rebuilt at all. So a burst of changes reaches
    // the AT 200 ms after the first of them, and a steadily mutating page gets a fresh tree every 200 ms — the way
    // Gecko (NotificationController::ScheduleProcessing), WebKit (AXObjectCache::deferElementAddedOrRemoved starts
    // m_performCacheUpdateTimer only while it's inactive) and Blink (AXObjectCacheImpl::ScheduleAXUpdate) coalesce.
    //
    // OPTIMIZATION: A publish walks the whole tree, so on a huge document it can take longer than the interval, and a
    //               document that keeps changing (one the parser is still streaming in, e.g.) would then spend nearly
    //               all its time publishing. So the wait is at least three times as long as the last publish took,
    //               which keeps publishing to a quarter of the time at most. How long a publish takes depends on its
    //               document, so a newly navigated-to document starts again from the shortest wait.
    if updates.wait.get().is_some_and(|wait| wait <= MINIMUM_UPDATE_INTERVAL) {
        return;
    }
    let vm = Vm::of_this_thread();
    let document = page.top_level_document(vm);
    let last_publish = match (&document, &*updates.last_publish.borrow()) {
        (Some(document), Some(last)) if last.document_id == id_of(vm, document) => last.duration,
        _ => Duration::zero(),
    };
    let interval = MINIMUM_UPDATE_INTERVAL.max(last_publish + last_publish + last_publish);
    // A wait already running is kept, unless it's longer than the document's own: one a slow document armed before the
    // page navigated away from it.
    if updates.wait.get().is_none_or(|wait| wait > interval) {
        updates.restart_update_timer(interval);
    }
}

/// Reports the focus once the current task has run to completion, and only where it ended up: the focus update steps
/// blur the old element — which lands the document's focus on its root — before they focus the new one, and reporting
/// each step in turn would flash the AT to the top of the page on every focus move. Blink defers its focus handling the
/// same way (AXObjectCacheImpl::HandleFocusedUIElementChanged queues a tree update, and the browser reads the focus back
/// once it runs), and WebKit reports a move within a document as one change (Document::setFocusedElement hands
/// AXObjectCache::onFocusChange the old and the new element together).
pub(super) fn focus_changed(page: PageStateRef, node_id: i64) {
    let updates = &page.accessibility;
    if updates.is_interested.get() && updates.pending_focus.replace(Some(node_id)).is_none() {
        let timers = updates
            .timers
            .borrow()
            .clone()
            .expect("an assistive technology reads the page");
        timers.focus.restart(Duration::zero());
    }
}

fn id_of(vm: &Vm, document: &CppDocument) -> i64 {
    unique_id_of(on_main_thread(vm), document.cell())
}

/// Sends the Browser what changed in the accessibility tree since the last tree sent, or the whole tree.
pub(super) fn publish(page: PageStateRef, whole_tree_requested: bool) {
    let vm = Vm::of_this_thread();
    let cx = on_main_thread(vm);
    let updates = &page.accessibility;
    // NB: The tab's document can move to another process, which leaves this page none of its own to report.
    let Some(document) = page.top_level_document(vm) else {
        return;
    };
    update_layout_for_tree(cx, document.cell());

    // Only the tree's own cost sets the wait before the next update, not the layout the page would do anyway.
    let start_time = MonotonicTime::now();
    let document_id = id_of(vm, &document);
    // The Browser has the tree of the document it was last sent, which is not this one's when the page shows another.
    let browser_has_tree = !updates.must_publish_whole_tree.get()
        && updates
            .last_publish
            .borrow()
            .as_ref()
            .is_some_and(|last| last.document_id == document_id);
    let sent = send_change(page, &document, whole_tree_requested || !browser_has_tree);
    updates.must_publish_whole_tree.set(sent.is_none());
    updates.last_publish.replace(Some(LastPublish {
        document_id,
        duration: MonotonicTime::now() - start_time,
    }));
}

/// Answers none if the change could not be sent.
fn send_change(page: PageStateRef, document: &CppDocument, whole_tree: bool) -> Option<()> {
    let change = take_tree_change(on_main_thread(Vm::of_this_thread()), document.cell(), whole_tree)
        .inspect_err(|error| ak::dbgln!("Unable to encode the accessibility tree: {error:?}"))
        .ok()?;
    let share = |bytes: &[u8]| {
        AnonymousBuffer::create_with_bytes(bytes)
            .inspect_err(|error| ak::dbgln!("Unable to share the accessibility tree: {error}"))
            .ok()
    };
    let page_id = page.client.id();
    let base_sequence = page.accessibility.sequence.get();
    let sequence = base_sequence + 1;
    match change {
        None => return Some(()),
        Some(EncodedTreeChange::WholeTree(tree)) => page.client.post_to_browser(DidGetAccessibilityTree {
            page_id,
            sequence,
            tree: share(&tree)?,
        }),
        Some(EncodedTreeChange::Delta(delta)) => page.client.post_to_browser(DidChangeAccessibilityTree {
            page_id,
            base_sequence,
            sequence,
            delta: share(&delta)?,
        }),
    }
    page.accessibility.sequence.set(sequence);
    Some(())
}

#[unsafe(no_mangle)]
pub extern "C" fn web_page_accessibility_is_interested(page: PageStateRef) -> bool {
    page.accessibility.is_interested.get()
}

/// For tests, which share a page: No assistive technology reads the page anymore.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_stop_accessibility_updates(page: PageStateRef) {
    page.accessibility.stop();
    // SAFETY: The page is live.
    unsafe { web_page_update_documents_with_mutation_listeners(page.page()) };
}

/// Sends the changes to the accessibility tree that an update waits for, without waiting longer.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_publish_waiting_accessibility_changes(page: PageStateRef) {
    let updates = &page.accessibility;
    if updates.is_interested.get() && (updates.wait.get().is_some() || updates.publish_is_queued.get()) {
        updates.stop_update_timer();
        updates.publish_is_queued.set(false);
        publish(page, false);
    }
}
