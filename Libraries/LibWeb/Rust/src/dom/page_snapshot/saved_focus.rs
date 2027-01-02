/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of the focus of a document, and of the places that the URL and the next press of Tab lead to.

use libsnapshot_rust::Snapshot;

use crate::dom::bindings::may_run_script_and_node;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::reference_to_node::ReferenceToNode;
use crate::dom::text_cursor::cursor_moved_and_blinks_anew;
use crate::editing::document_editing::{editing_of, host_outside_user_agent_shadow_trees};
use crate::html::focus::{
    FocusTrigger, document_focus, ensure_document_focus, focused_area, focused_area_changed, restore_focused_area,
};
use crate::html::fragment_scrolling::set_target_element;
use crate::html::input_shadow_tree::create_shadow_tree_if_needed;
use crate::stage::OnMainThread;

#[derive(Clone, Snapshot)]
pub struct SavedFocus {
    #[snapshot("focused area")]
    pub focused_area: Option<ReferenceToNode>,
    #[snapshot("what moved it last")]
    pub last_trigger: FocusTrigger,
    #[snapshot("the user moved it with a pointer last")]
    pub last_user_focus_was_by_pointer: bool,
    /// The focusVisible option of the focus() call that focused the area, if it had one.
    #[snapshot("focusVisible option")]
    pub requested_focus_visibility: Option<bool>,
    #[snapshot("script selected the text of the control")]
    pub control_selection_set_by_script: bool,
    /// https://html.spec.whatwg.org/multipage/interaction.html#autofocus-processed-flag
    #[snapshot("autofocus processed flag")]
    pub autofocus_processed_flag: bool,
    /// https://html.spec.whatwg.org/multipage/interaction.html#autofocus-candidates
    #[snapshot("autofocus candidates")]
    pub autofocus_candidates: Vec<ReferenceToNode>,
    /// For a node in a shadow tree of the user agent, the element that has the tree.
    /// https://html.spec.whatwg.org/multipage/interaction.html#sequential-focus-navigation-starting-point
    #[snapshot("sequential focus navigation starting point")]
    pub sequential_focus_navigation_starting_point: Option<ReferenceToNode>,
    /// https://html.spec.whatwg.org/multipage/browsing-the-web.html#target-element
    #[snapshot("target element")]
    pub target_element: Option<ReferenceToNode>,
}

impl SavedFocus {
    pub fn of(document: NodeRef) -> Self {
        let core = document.document_core();
        let focus = document_focus(document);
        let focused_area = focused_area(document);
        let starting_point = core.sequential_focus_navigation_starting_point();
        let autofocus_candidates = focus.map(|focus| &focus.autofocus_candidates);
        Self {
            focused_area: focused_area.map(ReferenceToNode),
            last_trigger: focus.map_or(FocusTrigger::Other, |focus| focus.last_focus_trigger.get()),
            last_user_focus_was_by_pointer: focus.is_some_and(|focus| focus.last_user_focus_was_by_pointer.get()),
            requested_focus_visibility: focus
                .filter(|focus| {
                    focused_area.is_some()
                        && focus.focus_visibility_request_target.get() == focused_area.map(NodeRef::pointer)
                })
                .map(|focus| focus.requested_focus_visibility.get()),
            control_selection_set_by_script: editing_of(&document)
                .is_some_and(|editing| editing.focused_control_selection_set_by_script.get()),
            autofocus_processed_flag: focus.is_some_and(|focus| focus.autofocus_processed_flag.get()),
            autofocus_candidates: autofocus_candidates.map_or_else(Vec::new, |candidates| {
                (0..candidates.len())
                    .map(|index| ReferenceToNode(candidates.get(index)))
                    .collect()
            }),
            sequential_focus_navigation_starting_point: starting_point
                .map(host_outside_user_agent_shadow_trees)
                .map(ReferenceToNode),
            target_element: core.target_element().map(ReferenceToNode),
        }
    }

    /// Gives the document the focus that it had, without events. For once the selection and all elements have their state.
    pub fn restore(&self, cx: impl OnMainThread, document: &NodeCell) {
        let (mut main_thread, document) = may_run_script_and_node(cx, document);
        let main_thread = &mut main_thread;
        let focused_area = self.focused_area.map(|area| area.0);
        let focus = ensure_document_focus(main_thread, document);
        focus.last_focus_trigger.set(self.last_trigger);
        focus
            .last_user_focus_was_by_pointer
            .set(self.last_user_focus_was_by_pointer);
        if let Some(is_visible) = self.requested_focus_visibility {
            focus
                .focus_visibility_request_target
                .set(focused_area.map(NodeRef::pointer));
            focus.requested_focus_visibility.set(is_visible);
        }
        focus.autofocus_processed_flag.set(self.autofocus_processed_flag);
        focus.autofocus_candidates.free();
        for candidate in &self.autofocus_candidates {
            focus.autofocus_candidates.push(candidate.0);
        }

        if let Some(focused_area) = focused_area {
            // NB: The first style of an input makes its shadow tree, and a loaded page has no style yet.
            if focused_area.class_id() == NodeClassId::HTMLInputElement {
                create_shadow_tree_if_needed(main_thread, focused_area);
            }
            restore_focused_area(main_thread, document, focused_area);
        }
        if self.control_selection_set_by_script {
            let editing = document.document_core().editing().ensure();
            editing.focused_control_selection_set_by_script.set(true);
        }
        set_target_element(main_thread, document, self.target_element.map(|element| element.0));
        document.document_core().set_sequential_focus_navigation_starting_point(
            self.sequential_focus_navigation_starting_point.map(|node| node.0),
        );
    }

    /// Has what follows the focus hear of it, once the page is back.
    pub fn tell_what_follows_it(cx: impl OnMainThread, document: &NodeCell) {
        let (mut main_thread, document) = may_run_script_and_node(cx, document);
        if focused_area(document).is_some() {
            focused_area_changed(&mut main_thread, document);
        }
        // NB: Once the caret moves, the node that it leaves has to be painted again.
        cursor_moved_and_blinks_anew(&mut main_thread, document);
    }
}
