/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The picker that the user interface shows for an input or a select element of a page, one at a time, and what the
//! element does once it closes, https://html.spec.whatwg.org/multipage/input.html#show-the-picker,-if-applicable.

use core::cell::{Cell, RefCell};

use ak::{Utf16FlyString, Utf16String};
use libcompositing_rust::css_pixels::{CssPixelRect, CssPixels};
use libgfx_rust::{Color, FloatRect, IntRect, enclosing_int_rect};
use libipc_rust::wire::{AsyncMessage, Decode, Encode};
use libjs_rust::api::{CellRoot, Trace, Vm};
use libsnapshot_rust::field::AtRest;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_class::NodeClassId;
use libweb_rust::html::pickers as input_pickers;
use libweb_rust::page::{InputPicker, SelectPickerItem, SelectPickerItemKind};

use super::page_client::RequestScope;
use super::state::{PageState, PageStateRef};
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{allocate, interface_object_ref};
use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, WeakCppDocument, document_of};
use crate::file_api::blob::{BlobPropertyBag, EndingType};
use crate::file_api::file::{File, FilePropertyBag};
use crate::file_api::file_list::FileList;
use crate::file_system::entry::type_of_file_name;
use crate::html::navigable::CppNavigable;
use crate::html::selected_file::{AllowMultipleFiles, SelectedFile};
use crate::ipc_types::web_content_client;
use crate::ipc_types::web_content_client::messages::{
    DidRequestColorPicker, DidRequestDatePicker, DidRequestFilePicker, DidRequestSelectDropdown,
    DidUpdateSelectDropdown, DidWithdrawColorPicker,
};
use crate::ipc_types::{
    Web_HTML_DataListSuggestion, Web_HTML_SelectItem, Web_HTML_SelectItemOption, Web_HTML_SelectItemOptionGroup,
    Web_HTML_SelectItemSeparator,
};

enum Picker {
    Color { request_id: u64, value_before: Utf16String },
    Date { input_type: Utf16FlyString },
    File,
    Select,
}

struct ShownPicker {
    picker: Picker,
    target: WeakCppCell,
    /// The document that the target was in when it opened the picker.
    document: WeakCppDocument,
}

impl ShownPicker {
    fn target(&self) -> Option<DomNode> {
        let target = self.target.get()?;
        // SAFETY: The target is an element.
        unsafe { DomNode::from_ptr(target.as_ptr()) }
    }

    /// The document that the target is in, or where the target is gone, the one that it opened the picker in.
    fn document(&self, vm: &Vm) -> Option<CppDocument> {
        self.target()
            .map(|target| document_of(vm, target.cell()))
            .or_else(|| self.document.get())
    }
}

#[derive(Default, Trace)]
pub(super) struct Pickers {
    #[gc(untraced = "the reference to the target is weak")]
    shown: RefCell<Option<ShownPicker>>,
    /// The items of the drop-down box that shows, which tests ask for.
    #[gc(untraced = "it holds no GC cells")]
    select_items: RefCell<Vec<SelectPickerItem>>,
    /// Where the last drop-down box was asked for, in CSS pixels.
    select_anchor: Cell<[f64; 4]>,
    select_request_id: Cell<u64>,
    color_picker_request_id: Cell<u64>,
    /// The request for the date or file picker that shows.
    #[gc(untraced = "it holds no GC cells")]
    input_request: RefCell<Option<RequestScope>>,
    /// The request for the drop-down box that shows.
    #[gc(untraced = "it holds no GC cells")]
    select_request: RefCell<Option<RequestScope>>,
}

/// Sends the request, which ends once `slot` holds another one or none, and hands the page the answer, if one comes.
fn request_picker<Request: AsyncMessage<Endpoint = web_content_client::Endpoint>>(
    page: PageStateRef,
    slot: &RefCell<Option<RequestScope>>,
    request: Request,
    on_answer: impl FnOnce(PageStateRef, Option<Request::Response>) + 'static,
) {
    let scope = RequestScope::new();
    let root = CellRoot::new(page);
    page.client
        .request_in_scope(request, Some(&scope), move |answer| on_answer(root.cell(), answer));
    slot.replace(Some(scope));
}

impl AtRest for Pickers {
    fn is_at_rest(&self) -> bool {
        self.shown.borrow().is_none()
    }
}

impl Pickers {
    /// Whether the picker that shows is for the element.
    fn shows_for(&self, element: DomNode) -> bool {
        self.shown.borrow().as_ref().and_then(ShownPicker::target) == Some(element)
    }

    fn shows_select(&self) -> bool {
        matches!(&*self.shown.borrow(), Some(shown) if matches!(shown.picker, Picker::Select))
    }

    fn set_shown(&self, vm: &Vm, picker: Picker, target: DomNode) {
        let document = document_of(vm, target.cell()).downgrade(vm);
        // SAFETY: The element is live.
        let target = WeakCppCell::new(vm, &unsafe { CppCell::from_raw(target.as_ptr()) });
        self.shown.replace(Some(ShownPicker {
            picker,
            target,
            document,
        }));
    }

    /// Notes that the drop-down box closed, and answers its element, if that is still there.
    fn take_select(&self) -> Option<DomNode> {
        self.select_items.take();
        self.shown.take()?.target()
    }
}

/// Where a drop-down box goes for an element that the page shows at the rect.
fn device_rect_below(rect: CssPixelRect, scale: f64, is_input: bool) -> IntRect {
    if is_input {
        let to_device = |length: CssPixels| length.to_float() * scale as f32;
        return enclosing_int_rect(FloatRect {
            x: to_device(rect.x),
            y: to_device(rect.y),
            width: to_device(rect.width),
            height: to_device(rect.height),
        });
    }
    let to_device = |length: CssPixels| (length.to_double() * scale) as i32;
    let y = to_device(rect.y);
    IntRect::new(
        to_device(rect.x),
        y,
        to_device(rect.width),
        to_device(rect.bottom()) - y,
    )
}

/// The items with the options of each group inside it, as the Browser takes them.
fn nest_items(items: &[SelectPickerItem]) -> Vec<Web_HTML_SelectItem> {
    let mut nested = Vec::new();
    let mut group: Option<Web_HTML_SelectItemOptionGroup> = None;
    for item in items {
        let id = item.id;
        let (label, value) = ((&item.label).into(), (&item.value).into());
        match item.kind {
            SelectPickerItemKind::Option => {
                let option = Web_HTML_SelectItemOption {
                    id,
                    selected: item.selected,
                    disabled: item.disabled,
                    label,
                    value,
                };
                match &mut group {
                    Some(group) => group.items.push(option),
                    None => nested.push(Web_HTML_SelectItem::Option(option)),
                }
            }
            SelectPickerItemKind::GroupStart => {
                let items = Vec::new();
                group = Some(Web_HTML_SelectItemOptionGroup { label, items });
            }
            SelectPickerItemKind::GroupEnd => nested.extend(group.take().map(Web_HTML_SelectItem::OptionGroup)),
            SelectPickerItemKind::Separator => {
                nested.push(Web_HTML_SelectItem::Separator(Web_HTML_SelectItemSeparator {}));
            }
            SelectPickerItemKind::DataListSuggestion => {
                nested.push(Web_HTML_SelectItem::DataListSuggestion(Web_HTML_DataListSuggestion {
                    id,
                    value,
                    label,
                    highlighted: item.selected,
                }));
            }
        }
    }
    nested
}

impl PageState {
    /// Closes the color, date, or file picker that shows, without an answer.
    fn withdraw_picker(&self, vm: &Vm) {
        // The client's answer then finds no picker, and runs no script.
        if let Some(input) = self.pickers.shown.take().and_then(|shown| shown.target()) {
            input_pickers::picker_withdrawn(on_main_thread(vm), input.cell());
        }
        self.client.post_to_browser(DidWithdrawColorPicker {
            page_id: self.client.id(),
        });
        self.pickers.input_request.take();
    }

    /// Closes the picker that shows, whichever it is, without an answer.
    fn close_shown_picker(&self, vm: &Vm) {
        if self.pickers.shows_select() {
            // NB: The script that runs as the drop-down box closes can open another one, whose request must go on.
            self.pickers.select_request.take();
            self.select_dropdown_closed(vm, self.select_dropdown_request_id(), None);
        } else {
            self.withdraw_picker(vm);
        }
    }

    /// The page closes, and the Browser with it the picker that shows.
    pub(super) fn cancel_picker_requests(&self) {
        self.pickers.input_request.take();
        self.pickers.select_request.take();
    }

    /// Closes the picker that shows, if its document is no longer fully active. That document may be destroyed only some
    /// time after its frame was removed, and until then, its picker must not block another one.
    fn close_picker_of_inactive_document(&self, vm: &Vm) {
        let is_inactive = self.pickers.shown.borrow().as_ref().is_some_and(|shown| {
            // The options in a drop-down box are of no use without its element.
            if matches!(shown.picker, Picker::Select) && shown.target().is_none() {
                return true;
            }
            shown
                .document(vm)
                .is_none_or(|document_of_picker| !document_of_picker.is_fully_active())
        });
        if is_inactive {
            self.close_shown_picker(vm);
        }
    }

    fn show_picker(page: PageStateRef, vm: &Vm, input: DomNode, picker: InputPicker) -> bool {
        page.close_picker_of_inactive_document(vm);
        let pickers = &page.pickers;
        // NB: Where another picker is showing, no picker opens for this input.
        if pickers.shown.borrow().is_some() {
            return pickers.shows_for(input);
        }
        let page_id = page.client.id();
        let cx = on_main_thread(vm);
        match picker {
            InputPicker::File => {
                pickers.set_shown(vm, Picker::File, input);
                let multiple = dom_bindings::has_attribute(cx, input.cell(), &Utf16String::from_utf8("multiple"));
                let request = DidRequestFilePicker {
                    page_id,
                    accepted_file_types: input_pickers::accepted_file_types(cx, input.cell()),
                    allow_multiple_files: if multiple {
                        AllowMultipleFiles::Yes
                    } else {
                        AllowMultipleFiles::No
                    },
                };
                request_picker(page, &pickers.input_request, request, |page, answer| {
                    file_picker_closed(page, answer.map_or_else(Vec::new, |answer| answer.selected_files));
                });
            }
            InputPicker::Color => {
                let value_before = dom_bindings::input_value(cx, input.cell());
                // A color picked in a picker that has since closed must not reach the next input.
                let request_id = pickers.color_picker_request_id.get() + 1;
                pickers.color_picker_request_id.set(request_id);
                pickers.set_shown(
                    vm,
                    Picker::Color {
                        request_id,
                        value_before,
                    },
                    input,
                );
                page.client.post_to_browser(DidRequestColorPicker {
                    page_id,
                    request_id,
                    current_color: Color(input_pickers::color(cx, input.cell())),
                });
            }
            InputPicker::Date => {
                let input_type = input_pickers::type_keyword(cx, input.cell());
                let value = dom_bindings::input_value(cx, input.cell());
                let [minimum, maximum] = input_pickers::min_and_max(cx, input.cell());
                let request = DidRequestDatePicker {
                    page_id,
                    input_type: (&Utf16String::from(&input_type)).into(),
                    value: (&value).into(),
                    minimum: (&minimum).into(),
                    maximum: (&maximum).into(),
                };
                pickers.set_shown(vm, Picker::Date { input_type }, input);
                request_picker(page, &pickers.input_request, request, |page, answer| {
                    date_picker_closed(page, answer.and_then(|answer| answer.picked_value).map(Into::into));
                });
            }
        }
        true
    }

    /// Has the Browser show the items below the element, which is in the navigable.
    fn request_select_dropdown(
        page: PageStateRef,
        vm: &Vm,
        element: DomNode,
        navigable: &CppNavigable,
        items: Vec<SelectPickerItem>,
    ) -> bool {
        page.close_picker_of_inactive_document(vm);
        let pickers = &page.pickers;
        // The select whose picker shows sends its options again when they change.
        let updates_the_picker = pickers.shows_select() && pickers.shows_for(element);
        if !updates_the_picker && pickers.shown.borrow().is_some() {
            return false;
        }
        pickers.set_shown(vm, Picker::Select, element);

        let cx = on_main_thread(vm);
        let rect = input_pickers::rect_on_page(cx, element.cell());
        let font_size = input_pickers::font_size(cx, element.cell());
        let scale = page.client.device_pixels_per_css_pixel();
        let select_rect = device_rect_below(rect, scale, element.class_id() == NodeClassId::HTMLInputElement);
        let to_css = |device_pixels: i32| f64::from(device_pixels) / scale;
        let anchor = [
            CssPixels::nearest_value_for(to_css(select_rect.x)).to_double(),
            CssPixels::nearest_value_for(to_css(select_rect.y)).to_double(),
            CssPixels::truncated_value_for(to_css(select_rect.width)).to_double(),
            CssPixels::truncated_value_for(to_css(select_rect.height)).to_double(),
        ];

        let page_id = page.client.id();
        let local_root_id = navigable.local_root().id();
        let item_font_size = (font_size.to_double() * scale) as f32;
        let nested_items = nest_items(&items);
        if updates_the_picker {
            page.client.post_to_browser(DidUpdateSelectDropdown {
                page_id,
                local_root_id,
                select_rect,
                item_font_size,
                items: nested_items,
            });
        } else {
            // A choice in a picker that has since closed must not reach the next select.
            let request_id = pickers.select_request_id.get() + 1;
            pickers.select_request_id.set(request_id);
            let request = DidRequestSelectDropdown {
                page_id,
                local_root_id,
                select_rect,
                item_font_size,
                items: nested_items,
            };
            request_picker(page, &pickers.select_request, request, move |page, answer| {
                let chosen_id = answer.and_then(|answer| answer.selected_item_id);
                page.select_dropdown_closed(Vm::of_this_thread(), request_id, chosen_id);
            });
        }
        pickers.select_items.replace(items);
        pickers.select_anchor.set(anchor);
        true
    }

    /// The client closed the drop-down box of the request, where the user chose the item with the ID, if any. Runs
    /// script.
    pub(crate) fn select_dropdown_closed(&self, vm: &Vm, request_id: u64, chosen_id: Option<u32>) {
        if !self.pickers.shows_select() || request_id != self.pickers.select_request_id.get() {
            return;
        }
        if let Some(target) = self.pickers.take_select() {
            input_pickers::select_dropdown_closed(on_main_thread(vm), target.cell(), chosen_id);
        }
    }

    // What tests ask of the drop-down box that shows.

    pub(crate) fn select_dropdown_request_id(&self) -> u64 {
        self.pickers.select_request_id.get()
    }

    pub(crate) fn select_dropdown_anchor(&self) -> [f64; 4] {
        self.pickers.select_anchor.get()
    }

    /// The suggestions of an input element, with the highlighted one starred.
    pub(crate) fn data_list_suggestions(&self) -> Utf16String {
        self.describe_items(SelectPickerItemKind::DataListSuggestion, ", ", |item, text| {
            text.extend_from_slice(&item.value.to_utf16());
            if !item.label.is_empty() {
                text.extend(" (".encode_utf16());
                text.extend_from_slice(&item.label.to_utf16());
                text.push(u16::from(b')'));
            }
        })
    }

    fn describe_items(
        &self,
        kind: SelectPickerItemKind,
        separator: &str,
        describe: impl Fn(&SelectPickerItem, &mut Vec<u16>),
    ) -> Utf16String {
        let mut text = Vec::new();
        let items = self.pickers.select_items.borrow();
        for (index, item) in items.iter().filter(|item| item.kind == kind).enumerate() {
            if index > 0 {
                text.extend(separator.encode_utf16());
            }
            if item.selected {
                text.push(u16::from(b'*'));
            }
            describe(item, &mut text);
        }
        Utf16String::from_utf16(&text)
    }

    pub(crate) fn data_list_suggestion_id(&self, index: usize) -> Option<u32> {
        let items = self.pickers.select_items.borrow();
        let item = items.get(index)?;
        (item.kind == SelectPickerItemKind::DataListSuggestion).then_some(item.id)
    }

    /// The options of a select element, with the selected ones starred.
    pub(crate) fn select_dropdown_options(&self) -> Utf16String {
        self.describe_items(SelectPickerItemKind::Option, " | ", |item, text| {
            text.extend_from_slice(&item.label.to_utf16());
        })
    }

    pub(crate) fn select_dropdown_option_id(&self, label: &Utf16String, only_enabled: bool) -> Option<u32> {
        let items = self.pickers.select_items.borrow();
        let mut options = items.iter().filter(|item| item.kind == SelectPickerItemKind::Option);
        let option = options.find(|item| item.label == *label && !(only_enabled && item.disabled))?;
        Some(option.id)
    }
}

pub(super) fn show_picker(input: &NodeCell, picker: InputPicker) -> bool {
    let vm = Vm::of_this_thread();
    let page = PageState::of_document(&document_of(vm, input));
    PageState::show_picker(page, vm, input.into(), picker)
}

pub(super) fn close_input_picker(input: &NodeCell, even_a_file_picker: bool) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, input);
    let page = PageState::of_document(&document);
    let closes = page
        .pickers
        .shown
        .borrow()
        .as_ref()
        .is_some_and(|shown| match shown.picker {
            Picker::Color { .. } | Picker::Date { .. } => true,
            Picker::File => even_a_file_picker,
            Picker::Select => false,
        });
    if closes && page.pickers.shows_for(input.into()) {
        page.withdraw_picker(vm);
    }
}

pub(super) fn request_select_dropdown(element: &NodeCell, items: Vec<SelectPickerItem>) -> bool {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, element);
    document.navigable().is_some_and(|navigable| {
        let page = PageState::of_document(&document);
        PageState::request_select_dropdown(page, vm, element.into(), &navigable, items)
    })
}

pub(super) fn close_select_dropdown(element: &NodeCell) {
    let document = document_of(Vm::of_this_thread(), element);
    let pickers = &PageState::of_document(&document).pickers;
    if pickers.shows_select() && pickers.shows_for(element.into()) {
        pickers.take_select();
        pickers.select_request.take();
    }
}

/// The document is destroyed, and with it the element that a picker may show for.
#[unsafe(no_mangle)]
pub extern "C" fn web_page_close_picker_of_destroyed_document(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    let page = PageState::of_document(&document);
    let document_of_picker = match &*page.pickers.shown.borrow() {
        Some(shown) => shown.document(vm),
        None => return,
    };
    if document_of_picker.is_some_and(|document| !document.has_been_destroyed()) {
        return;
    }
    page.close_shown_picker(vm);
}

/// Web::HTML::ColorPickerUpdateState.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(crate) enum ColorPickerUpdateState {
    Update,
    Closed,
}

/// The user picked the color, a simple color, if any, and closed the picker if `closed` says so. Runs script.
pub(super) fn color_picker_update(page: PageStateRef, request_id: u64, color: Option<Utf16String>, closed: bool) {
    let shown = &page.pickers.shown;
    let (target, value_before) = match &*shown.borrow() {
        Some(picker) => match &picker.picker {
            Picker::Color {
                request_id: id,
                value_before,
            } if *id == request_id => (picker.target(), value_before.clone()),
            _ => return,
        },
        None => return,
    };
    if closed {
        shown.take();
    }
    let Some(target) = target else {
        return;
    };
    let cx = on_main_thread(Vm::of_this_thread());
    match color {
        Some(color) => input_pickers::did_pick_color(cx, target.cell(), color, closed),
        None if closed => input_pickers::did_dismiss_color_picker(cx, target.cell(), value_before),
        None => {}
    }
}

/// The user closed the date picker, having picked the value, if any. Runs script.
fn date_picker_closed(page: PageStateRef, value: Option<Utf16String>) {
    let closed = page
        .pickers
        .shown
        .borrow_mut()
        .take_if(|shown| matches!(shown.picker, Picker::Date { .. }));
    let Some(closed) = closed else {
        return;
    };
    if let (Some(target), Picker::Date { input_type }) = (closed.target(), closed.picker) {
        let cx = on_main_thread(Vm::of_this_thread());
        // NB: A picker opened for another type of input gives a value that does not apply to this one.
        let value = value.filter(|_| input_pickers::type_keyword(cx, target.cell()) == input_type);
        input_pickers::date_picker_closed(cx, target.cell(), value);
    }
}

/// The user closed the file picker, having picked the files, if any. Runs script.
fn file_picker_closed(page: PageStateRef, selected_files: Vec<SelectedFile>) {
    let closed = page
        .pickers
        .shown
        .borrow_mut()
        .take_if(|shown| matches!(shown.picker, Picker::File));
    let Some(input) = closed.and_then(|closed| closed.target()) else {
        return;
    };
    let vm = Vm::of_this_thread();
    let cx = on_main_thread(vm);
    if selected_files.is_empty() {
        input_pickers::file_picker_closed(cx, input.cell(), None);
        return;
    }

    let files = allocate(vm, |defer_gc| FileList::new(defer_gc, &[]));
    for selected_file in selected_files {
        // FIXME: The FileAPI should use ByteString for file names.
        let name = Utf16String::from(selected_file.name);
        let contents = match selected_file.file_or_contents.read() {
            Ok(contents) => contents,
            Err(error) => {
                ak::warnln!("Unable to read selected file {}: {error}", name.to_utf8());
                input_pickers::picker_withdrawn(cx, input.cell());
                return;
            }
        };
        // INTEROP: Other engines take the type of a selected file from its name, and leave it empty when the name does
        //          not say. Sniffing the contents would type an SVG image as text/plain.
        let options = FilePropertyBag {
            parent: BlobPropertyBag {
                endings: EndingType::Transparent,
                r#type: Utf16String::from_utf8(&type_of_file_name(&name.to_utf8())),
            },
            last_modified: selected_file.last_modified,
        };
        let file = File::create(contents, name, &options);
        files.add_file(vm, allocate(vm, |_| file));
    }
    input_pickers::file_picker_closed(cx, input.cell(), Some(interface_object_ref(files)));
}
