/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of forms and their controls besides what every element has: what the user has typed and chosen.

use core::cell::Cell;

use ak::{Utf16FlyString, Utf16String};
use libsnapshot_rust::flags::refuse_what_files_lack as refuse_flags_that_files_lack;
use libsnapshot_rust::{Refusal, SavedFlags, Snapshot, SnapshotFlags, Writer};

use crate::dom::bindings::{main_thread_and_node, may_run_script_and_node};
use crate::dom::element_core::*;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::reference_to_node::ReferenceToNode;
use crate::dom::page_snapshot::saved_dialog::DialogFlags;
use crate::html::attr_associated::{
    ReflectedElementAttribute, ReflectedTarget, explicitly_set_attr_element, set_explicitly_set_attr_element,
};
use crate::html::constraint_validation::{custom_validity_error_message, set_custom_validity_error_message};
use crate::html::date_time_fields::{self, FieldKind};
use crate::html::form;
use crate::html::form_owner::{
    form_owner_given_by_parser, is_form_associated_element, restore_form_owner_given_by_parser,
};
use crate::html::html_text_area_element;
use crate::html::input_shadow_tree::{create_shadow_tree_if_needed, restore_text_beside_value, text_beside_value};
use crate::html::label::LABEL_CLICK_IN_PROGRESS;
use crate::html::option;
use crate::html::output;
use crate::html::select::*;
use crate::html::select_rendering::{
    anchor_and_focus_index_in_updated_list_box, clone_selected_option_into_select_button,
};
use crate::html::text_control::*;
use crate::stage::{MainThread, OnMainThread};

/// What a form, a form-associated element or an option has.
#[derive(Snapshot)]
pub struct SavedFormControl {
    /// Of an element that the parser has given its form owner, or none. The algorithm finds all others again.
    #[snapshot("form owner given by the parser")]
    pub(crate) form_owner_given_by_parser: Option<Option<ReferenceToNode>>,
    #[snapshot("custom validity error message")]
    pub(crate) custom_validity_error_message: Option<Utf16String>,
    /// Of a button, where script has set it to an element.
    #[snapshot("popoverTargetElement")]
    pub(crate) popover_target_element: Option<ReferenceToNode>,
    /// Of a button, where script has set it to an element.
    #[snapshot("commandForElement")]
    pub(crate) command_for_element: Option<ReferenceToNode>,
    #[snapshot("default value override of an output element")]
    pub(crate) default_value_override_of_output: Option<Utf16String>,
    /// Oldest first.
    #[snapshot("past names map of a form element")]
    pub(crate) past_names_of_form: Vec<(Utf16FlyString, ReferenceToNode)>,
    #[snapshot("input")]
    input: Option<SavedInput>,
    #[snapshot("textarea")]
    text_area: Option<SavedTextArea>,
    #[snapshot("select")]
    select: Option<SavedSelect>,
    #[snapshot("option")]
    option: Option<SavedOption>,
}

#[derive(Snapshot)]
pub(crate) struct SavedTextControl {
    #[snapshot("value")]
    pub(crate) value: Utf16String,
    #[snapshot("selection direction")]
    pub(crate) selection_direction: SelectionDirection,
    #[snapshot("anchor of the selection")]
    pub(crate) selection_start: u32,
    #[snapshot("focus of the selection")]
    pub(crate) selection_end: u32,
    #[snapshot("whether the cursor is at the end of a line that wraps")]
    pub(crate) selection_end_affinity: bool,
    #[snapshot("inline coordinate that moves to other lines keep")]
    pub(crate) line_move_inline_coordinate: i32,
}

#[derive(Clone, Copy, Snapshot)]
pub(crate) enum SelectionDirection {
    #[snapshot("forward")]
    Forward,
    #[snapshot("backward")]
    Backward,
    #[snapshot("none")]
    None,
}

#[derive(Snapshot)]
pub(crate) struct SavedInput {
    #[snapshot("control")]
    control: SavedTextControl,
    #[snapshot("flags")]
    pub(crate) flags: SavedFlags<InputFlags>,
    /// What the user sees and edits where that is not the value, as in an input for numbers with text that is none.
    #[snapshot("text beside the value")]
    text_beside_value: Option<Utf16String>,
    #[snapshot("date and time fields")]
    date_time_fields: Option<SavedDateTimeFields>,
}

/// What the user is in the middle of typing into a date and time input, which its value does not say.
#[derive(Snapshot)]
pub(crate) struct SavedDateTimeFields {
    #[snapshot("numbers of the fields")]
    pub(crate) numbers: Vec<(FieldKind, i32)>,
    #[snapshot("active field")]
    pub(crate) active_field: usize,
    #[snapshot("digits typed into the active field")]
    pub(crate) typed_digits: u8,
    /// Fields that the user is editing go on showing seconds while the value has none.
    #[snapshot("whether the fields show seconds")]
    pub(crate) show_seconds: bool,
}

#[derive(Snapshot)]
pub(crate) struct SavedTextArea {
    #[snapshot("control")]
    control: SavedTextControl,
    #[snapshot("flags")]
    flags: SavedFlags<TextAreaFlags>,
    #[snapshot("value before the first user edit that no change event has committed")]
    pub(crate) value_before_first_user_edit: Option<Utf16String>,
}

#[derive(Snapshot)]
pub(crate) struct SavedSelect {
    #[snapshot("flags")]
    pub(crate) flags: SavedFlags<SelectFlags>,
    #[snapshot("where a range of options starts in the list box")]
    pub(crate) list_box_anchor_index: u32,
    #[snapshot("which option was chosen last in the list box")]
    pub(crate) list_box_focus_index: u32,
}

#[derive(Snapshot)]
pub(crate) struct SavedOption {
    #[snapshot("flags")]
    flags: SavedFlags<OptionFlags>,
    /// Of two options, the one with the greater number was selected later. It says nothing else.
    #[snapshot("when it was selected last")]
    pub(crate) selectedness_update_index: u64,
}

#[derive(SnapshotFlags)]
#[repr(u16)]
pub(crate) enum InputFlags {
    #[snapshot("dirty value flag")]
    DirtyValue = TEXT_CONTROL_DIRTY_VALUE,
    #[snapshot("user validity")]
    UserValidity = TEXT_CONTROL_USER_VALIDITY,
    #[snapshot("value was last changed by a user edit")]
    ValueWasLastChangedByUserEdit = TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT,
    #[snapshot("checkedness")]
    Checked = INPUT_CHECKED,
    #[snapshot("dirty checkedness flag")]
    DirtyCheckedness = INPUT_DIRTY_CHECKEDNESS,
    #[snapshot("indeterminate")]
    Indeterminate = INPUT_INDETERMINATE,
    #[snapshot(waits_for = "a picker that is open")]
    PickerIsOpen = INPUT_PICKER_IS_OPEN,
    #[snapshot("has line move inline coordinate")]
    HasLineMoveInlineCoordinate = TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE,
    #[snapshot(waits_for = "an editing command that runs")]
    CursorRevealInNextRenderingUpdate = TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE,
    #[snapshot("has pending cursor reveal")]
    HasPendingCursorReveal = TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL,
    #[snapshot(made_again = "as the next click starts")]
    CheckedBeforeLegacyPreActivationBehavior = INPUT_CHECKED_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR,
    #[snapshot(made_again = "as the next click starts")]
    IndeterminateBeforeLegacyPreActivationBehavior = INPUT_INDETERMINATE_BEFORE_LEGACY_PRE_ACTIVATION_BEHAVIOR,
    #[snapshot("user interacted since focus")]
    UserInteractedSinceFocus = TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS,
    #[snapshot("has uncommitted changes")]
    HasUncommittedChanges = INPUT_HAS_UNCOMMITTED_CHANGES,
    #[snapshot(waits_for = "a parser that runs")]
    ParserIsAppendingAttributes = INPUT_PARSER_IS_APPENDING_ATTRIBUTES,
}

#[derive(SnapshotFlags)]
#[repr(u16)]
pub(crate) enum TextAreaFlags {
    #[snapshot("dirty value flag")]
    DirtyValue = TEXT_CONTROL_DIRTY_VALUE,
    #[snapshot("user validity")]
    UserValidity = TEXT_CONTROL_USER_VALIDITY,
    #[snapshot("value was last changed by a user edit")]
    ValueWasLastChangedByUserEdit = TEXT_CONTROL_VALUE_WAS_LAST_CHANGED_BY_USER_EDIT,
    #[snapshot(made_again = "from the raw value")]
    ApiValueDiffers = TEXT_AREA_API_VALUE_DIFFERS,
    #[snapshot("has line move inline coordinate")]
    HasLineMoveInlineCoordinate = TEXT_CONTROL_HAS_LINE_MOVE_INLINE_COORDINATE,
    #[snapshot(waits_for = "an editing command that runs")]
    CursorRevealInNextRenderingUpdate = TEXT_CONTROL_CURSOR_REVEAL_IN_NEXT_RENDERING_UPDATE,
    #[snapshot("has pending cursor reveal")]
    HasPendingCursorReveal = TEXT_CONTROL_HAS_PENDING_CURSOR_REVEAL,
    #[snapshot("user interacted since focus")]
    UserInteractedSinceFocus = TEXT_CONTROL_USER_INTERACTED_SINCE_FOCUS,
    #[snapshot(in_part = SavedTextArea::value_before_first_user_edit)]
    HasUncommittedUserEdit = TEXT_AREA_HAS_UNCOMMITTED_USER_EDIT,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(crate) enum SelectFlags {
    #[snapshot("user validity")]
    UserValidity = SELECT_USER_VALIDITY,
    #[snapshot(waits_for = "a picker that is open")]
    IsOpen = SELECT_IS_OPEN,
    #[snapshot(made_again = "as style runs again")]
    ChevronIconHidden = SELECT_CHEVRON_ICON_HIDDEN,
    #[snapshot(made_again = "with the shadow tree of the element")]
    ListBoxUpdateQueued = SELECT_LIST_BOX_UPDATE_QUEUED,
    #[snapshot(waits_for = "a picker that is open")]
    PickerUpdateQueued = SELECT_PICKER_UPDATE_QUEUED,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(crate) enum OptionFlags {
    #[snapshot("selectedness")]
    Selectedness = OPTION_SELECTEDNESS,
    #[snapshot("dirtiness")]
    Dirtiness = OPTION_DIRTINESS,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
enum DataListFlags {
    #[snapshot(waits_for = "a datalist element that tells inputs of its options")]
    InputNotificationQueued = DATA_LIST_INPUT_NOTIFICATION_QUEUED,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
enum FormFlags {
    #[snapshot(waits_for = "a form that is submitted")]
    FiringSubmissionEvents = FORM_FIRING_SUBMISSION_EVENTS,
    #[snapshot(waits_for = "a form that is reset")]
    LockedForReset = FORM_LOCKED_FOR_RESET,
    #[snapshot(waits_for = "a form that is submitted")]
    ConstructingEntryList = FORM_CONSTRUCTING_ENTRY_LIST,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
enum LabelFlags {
    #[snapshot(waits_for = "a click")]
    ClickInProgress = LABEL_CLICK_IN_PROGRESS,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
enum SelectedContentFlags {
    #[snapshot(refused = "a selectedcontent element inside an option or another one")]
    Disabled = SELECTEDCONTENT_DISABLED,
}

/// Refuses the page for what ElementCore::class_state says of `element`, and that no file has.
pub(super) fn refuse_class_state_that_files_lack(element: NodeRef, writer: &mut Writer<'_>) {
    let class_state = element.element_core().map_or(0, ElementCore::class_state);
    match element.class_id() {
        // NB: This is the state of the type attribute.
        NodeClassId::HTMLButtonElement => {}
        NodeClassId::HTMLDataListElement => refuse_flags_that_files_lack::<DataListFlags>(class_state, writer),
        NodeClassId::HTMLDialogElement => refuse_flags_that_files_lack::<DialogFlags>(class_state, writer),
        NodeClassId::HTMLFormElement => refuse_flags_that_files_lack::<FormFlags>(class_state, writer),
        // NB: So is this.
        NodeClassId::HTMLInputElement if class_state == INPUT_TYPE_STATE_IMAGE_BUTTON => {
            writer.refuse("an image button");
        }
        NodeClassId::HTMLInputElement => {}
        NodeClassId::HTMLLabelElement => refuse_flags_that_files_lack::<LabelFlags>(class_state, writer),
        // NB: SavedOption has it.
        NodeClassId::HTMLOptionElement => {}
        NodeClassId::HTMLSelectedContentElement => {
            refuse_flags_that_files_lack::<SelectedContentFlags>(class_state, writer);
        }
        _ if class_state != 0 => writer.refuse("a state that only some classes of elements have"),
        _ => {}
    }
}

impl SavedFormControl {
    pub(super) fn of(main_thread: &MainThread<'_>, element: NodeRef) -> Option<Self> {
        let class = element.class_id();
        let is_form = class == NodeClassId::HTMLFormElement;
        if !is_form && class != NodeClassId::HTMLOptionElement && !is_form_associated_element(element) {
            return None;
        }
        let is = |other: NodeClassId| class == other;
        let set_by_script =
            |attribute| explicitly_set_attr_element(element, ReflectedTarget::Element, attribute).map(ReferenceToNode);
        let past_names = is_form.then(|| form::past_names(element)).into_iter().flatten();
        Some(Self {
            form_owner_given_by_parser: form_owner_given_by_parser(element).map(|form| form.map(ReferenceToNode)),
            custom_validity_error_message: custom_validity_error_message(element),
            popover_target_element: set_by_script(ReflectedElementAttribute::PopoverTarget),
            command_for_element: set_by_script(ReflectedElementAttribute::CommandFor),
            default_value_override_of_output: is(NodeClassId::HTMLOutputElement)
                .then(|| output::default_value_override(element))
                .flatten(),
            past_names_of_form: past_names
                .map(|(name, element)| (name, ReferenceToNode(element)))
                .collect(),
            input: is(NodeClassId::HTMLInputElement).then(|| SavedInput::of(main_thread, element)),
            text_area: is(NodeClassId::HTMLTextAreaElement).then(|| SavedTextArea::of(element)),
            select: is(NodeClassId::HTMLSelectElement).then(|| SavedSelect::of(element)),
            option: is(NodeClassId::HTMLOptionElement).then(|| SavedOption::of(element)),
        })
    }

    /// Gives `element`, which has its attributes and is in no tree yet, its state. What follows from it, such as the
    /// other members of a radio button group and the shadow tree of the element, comes as the element is inserted.
    pub fn restore_before_insertion(&self, cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, element) = main_thread_and_node(cx, element);
        let main_thread = &mut main_thread;
        let class = element.class_id();
        let has_state_of_another_class = self.input.is_some() != (class == NodeClassId::HTMLInputElement)
            || self.text_area.is_some() != (class == NodeClassId::HTMLTextAreaElement)
            || self.select.is_some() != (class == NodeClassId::HTMLSelectElement)
            || self.option.is_some() != (class == NodeClassId::HTMLOptionElement)
            || self.default_value_override_of_output.is_some() && class != NodeClassId::HTMLOutputElement
            || !self.past_names_of_form.is_empty() && class != NodeClassId::HTMLFormElement;
        if has_state_of_another_class {
            return Err(Refusal::damaged("the state of a form control in another element"));
        }
        if let Some(form) = self.form_owner_given_by_parser {
            if form.is_some_and(|ReferenceToNode(form)| form.class_id() != NodeClassId::HTMLFormElement)
                || !is_form_associated_element(element)
            {
                return Err(Refusal::damaged("a form owner that is no form"));
            }
            restore_form_owner_given_by_parser(main_thread, element, form.map(|form| form.0));
        }
        if let Some(message) = &self.custom_validity_error_message {
            set_custom_validity_error_message(main_thread, element, message.clone());
        }
        for (attribute, target) in [
            (ReflectedElementAttribute::PopoverTarget, self.popover_target_element),
            (ReflectedElementAttribute::CommandFor, self.command_for_element),
        ] {
            if let Some(ReferenceToNode(target)) = target {
                let button = ReflectedTarget::Element;
                set_explicitly_set_attr_element(main_thread, element, button, attribute, target);
            }
        }
        if let Some(value) = &self.default_value_override_of_output {
            output::set_default_value_override(element, Some(value.clone()));
        }
        if let Some(input) = &self.input {
            input.control.restore(element);
            input.flags.put_into(&text_control_core(&element).flags);
        }
        if let Some(text_area) = &self.text_area {
            text_area.restore(element);
        }
        if let Some(option) = &self.option {
            let state = Cell::new(0);
            option.flags.put_into(&state);
            option::restore_state(element, state.get(), option.selectedness_update_index);
        }
        if let Some(select) = &self.select {
            select.flags.put_into(&select_core(&element).flags);
        }
        Ok(())
    }

    /// For once all elements are in their trees and have their form owners.
    pub fn restore_after_insertion(self, cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, element) = may_run_script_and_node(cx, element);
        let main_thread = &mut main_thread;
        if let Some(text) = self.input.as_ref().and_then(|input| input.text_beside_value.as_ref()) {
            restore_text_beside_value(main_thread, element, text);
        }
        if let Some(fields) = self.input.and_then(|input| input.date_time_fields) {
            create_shadow_tree_if_needed(main_thread, element);
            date_time_fields::restore_fields(main_thread, element, &fields);
        }
        if let Some(select) = self.select {
            let core = select_core(&element);
            core.list_box_anchor_index.set(select.list_box_anchor_index);
            core.list_box_focus_index.set(select.list_box_focus_index);
            clone_selected_option_into_select_button(main_thread, element);
        }
        let past_names = self.past_names_of_form.into_iter();
        let past_names: Vec<_> = past_names.map(|(name, element)| (name, element.0)).collect();
        if !past_names.is_empty() && !form::restore_past_names(element, past_names) {
            return Err(Refusal::damaged(
                "a past name of a form is that of an element of another form",
            ));
        }
        Ok(())
    }
}

impl SavedTextControl {
    fn of(text_control: NodeRef) -> Self {
        let core = text_control_core(&text_control);
        Self {
            value: core.value(),
            selection_direction: match core.selection_direction.get() {
                SELECTION_DIRECTION_FORWARD => SelectionDirection::Forward,
                SELECTION_DIRECTION_BACKWARD => SelectionDirection::Backward,
                _ => SelectionDirection::None,
            },
            selection_start: core.selection_start.get(),
            selection_end: core.selection_end.get(),
            selection_end_affinity: core.selection_end_affinity.get() != TEXT_AFFINITY_DOWNSTREAM,
            line_move_inline_coordinate: core.line_move_inline_coordinate.get(),
        }
    }

    fn restore(&self, text_control: NodeRef) {
        let core = text_control_core(&text_control);
        match text_control.class_id() {
            NodeClassId::HTMLTextAreaElement => {
                html_text_area_element::restore_raw_value(text_control, self.value.clone());
            }
            _ => drop(core.replace_value(self.value.clone())),
        }
        core.selection_direction.set(match self.selection_direction {
            SelectionDirection::Forward => SELECTION_DIRECTION_FORWARD,
            SelectionDirection::Backward => SELECTION_DIRECTION_BACKWARD,
            SelectionDirection::None => SELECTION_DIRECTION_NONE,
        });
        core.selection_start.set(self.selection_start);
        core.selection_end.set(self.selection_end);
        core.selection_end_affinity.set(match self.selection_end_affinity {
            true => TEXT_AFFINITY_UPSTREAM,
            false => TEXT_AFFINITY_DOWNSTREAM,
        });
        core.line_move_inline_coordinate.set(self.line_move_inline_coordinate);
    }
}

impl SavedInput {
    fn of(main_thread: &MainThread<'_>, input: NodeRef) -> Self {
        Self {
            control: SavedTextControl::of(input),
            flags: SavedFlags::new(text_control_core(&input).flags.get()),
            text_beside_value: text_beside_value(main_thread, input),
            date_time_fields: date_time_fields::saved_fields(main_thread, input),
        }
    }
}

impl SavedTextArea {
    fn of(text_area: NodeRef) -> Self {
        Self {
            control: SavedTextControl::of(text_area),
            flags: SavedFlags::new(text_control_core(&text_area).flags.get()),
            value_before_first_user_edit: html_text_area_element::value_before_first_user_edit(text_area),
        }
    }

    fn restore(&self, text_area: NodeRef) {
        self.control.restore(text_area);
        self.flags.put_into(&text_control_core(&text_area).flags);
        if let Some(value) = &self.value_before_first_user_edit {
            html_text_area_element::record_user_edit(text_area, value);
        }
    }
}

impl SavedSelect {
    fn of(select: NodeRef) -> Self {
        let (list_box_anchor_index, list_box_focus_index) = anchor_and_focus_index_in_updated_list_box(select);
        Self {
            flags: SavedFlags::new(select_core(&select).flags.get()),
            list_box_anchor_index,
            list_box_focus_index,
        }
    }
}

impl SavedOption {
    fn of(option: NodeRef) -> Self {
        Self {
            flags: SavedFlags::new(option.element_core().map_or(0, ElementCore::class_state)),
            selectedness_update_index: option::selectedness_update_index(option),
        }
    }
}
