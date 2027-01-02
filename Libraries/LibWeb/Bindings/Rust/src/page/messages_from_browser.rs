/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Browser tells a page or asks of it, in the messages of WebContentServer that name Rust as their receiver.

use ak::{Span, Utf16FlyString, Utf16String};
use libcore_rust::anonymous_buffer::AnonymousBuffer;
use libipc_rust::cpp_connection::RawMessage;
use libipc_rust::wire::{self, ByteString, Misbehavior, Utf8String};
use libipc_rust::{BufferCopiedOnReceipt, Reply};
use libjs_rust::api::{ConsoleLogLevel, Vm};
use libweb_rust::devtools_layout::owners_of_visual_context_nodes;
use libweb_rust::dom::bindings::{self as dom_bindings, AccessibilityReport, accessibility_report};
use libweb_rust::dom::devtools_tree::inspect_dom_tree;
use libweb_rust::dom::fullscreen::fully_exit_fullscreen_of_document;
use libweb_rust::dom::inspector_overlays::InspectorOverlayKind;
use libweb_rust::editing::document_editing::{EDITING_SERVICE_SPELL_CHECKING, EDITING_SERVICE_WRITING_SUGGESTIONS};
use libweb_rust::editing::history::HistoryAction;
use libweb_rust::html::key_input::ClipboardAction;
use libweb_rust::html::media_controls;
use serde_json::json;

use super::console::{ConsoleMessage, Destination, ObjectScope};
use super::editing_commands::{self, web_page_update_input_method_state};
use super::find_in_page::{self, Query, SearchDirection};
use super::pickers::{self, ColorPickerUpdateState};
use super::state::{PageState, PageStateRef};
use super::{
    accessibility, console, debugger, dictionary_lookup, fullscreen, geolocation, inspector, media_context_menu,
    text_services, translation,
};
use crate::bindings::interface::{with_temporary_execution_context, with_temporary_execution_context_and_callbacks};
use crate::bindings::world::on_main_thread;
use crate::clipboard::clipboard_actions::ContentToPaste;
use crate::cookie_store::cookie_store::CookieStore;
use crate::dom::document::{CppDocument, document_of};
use crate::dom::inspector_edits;
use crate::geolocation::geolocation_position_error_code::GeolocationPositionErrorCode;
use crate::html::console_input_completion::complete_console_input;
use crate::html::devtools_console::devtools_console_of;
use crate::html::running_scripts::run_a_classic_script;
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::scripts::create_a_classic_script;
use crate::html::storage::inspect_storage;
use crate::html::window::{NotifyPageClient, Window};
use crate::indexed_db::devtools::{InspectionRequest, answer_devtools};
use crate::infra::json::{JsonValue, utf16_string_of_utf8};
use crate::ipc_types::web_content_client::messages::DidGetHighlightedSource;
use crate::ipc_types::web_content_server::messages::{self, *};
use crate::ipc_types::{WebView_Attribute as Attribute, web_content_server};
use crate::loader::source_highlighter::highlighted_source_of;
use crate::media_session::active_media_session;
use crate::media_session::media_session::MediaSessionActionDetails;
use crate::notifications_api::notification::Notification;
use crate::picture_in_picture::picture_in_picture_controller;
use crate::pointer_lock;
use crate::ui_events::platform_event::fire_a_click_event;

type Handled = Result<(), Misbehavior>;

fn utf8(string: Utf8String) -> Result<String, Misbehavior> {
    string
        .into_string()
        .map_err(|_| Misbehavior("The Browser sent a string with a lone surrogate"))
}

fn fly_string(string: wire::Utf16String) -> Utf16FlyString {
    Utf16FlyString::from_utf16_string(&string.into())
}

fn attributes(attributes: Vec<Attribute>) -> Vec<(Utf16FlyString, Utf16String)> {
    attributes
        .into_iter()
        .map(|attribute| (fly_string(attribute.name), attribute.value.into()))
        .collect()
}

impl web_content_server::Stub for PageStateRef {
    fn cookies_changed(&mut self, message: CookiesChanged) -> Handled {
        let vm = Vm::of_this_thread();
        // NB: The page can have moved to another process, or another document can have become active, since the Browser
        //     chose the cookies for the document.
        if let Some(document) = self.top_level_document(vm)
            && document.cross_process_id() == message.document_id
            && let Some(window) = document.window()
        {
            CookieStore::process_cookie_changes(CookieStore::of_window(vm, &window), vm, message.cookies);
        }
        Ok(())
    }

    fn did_open_dialog_in_another_process(&mut self, message: DidOpenDialogInAnotherProcess) -> Handled {
        let vm = Vm::of_this_thread();
        PageState::did_open_dialog_in_another_process(self, vm, message.dialog, message.message.into());
        Ok(())
    }

    fn run_javascript(&mut self, message: RunJavascript) -> Handled {
        let vm = Vm::of_this_thread();
        if let Some(document) = self.top_level_document(vm) {
            // This is partially based on "execute a javascript: URL request" https://html.spec.whatwg.org/multipage/browsing-the-web.html#javascript-protocol

            // Let settings be browsingContext's active document's relevant settings object.
            let settings = document.relevant_settings_object();

            // Let baseURL be settings's API base URL.
            let base_url = settings.api_base_url();

            // Let script be the result of creating a classic script given scriptSource, settings, baseURL, and the default classic script fetch options.
            // FIXME: What should the filename be here?
            let script = create_a_classic_script(
                vm,
                Utf16String::from_utf8("(client connection run_javascript)"),
                message.js_source.into(),
                &settings,
                base_url,
                ScriptFetchOptions::default(),
                false,
                1,
                false,
                None,
            );

            // Let evaluationStatus be the result of running the classic script script.
            // NB: Running the script reports an exception that it throws.
            let _ = run_a_classic_script(vm, script.non_null(), false, None);
        }
        Ok(())
    }

    fn js_console_input(&mut self, message: JsConsoleInput, reply: Reply<JsConsoleInputResponse>) -> Handled {
        let vm = Vm::of_this_thread();
        let source = message.js_source.into();
        let document = self.top_level_document(vm);
        if let Some(console) = document.and_then(|document| devtools_console_of(&document))
            && let Some(result) = console.run_input(vm, source)
        {
            reply.send(JsConsoleInputResponse { result });
        }
        Ok(())
    }

    fn complete_js_console_input(
        &mut self,
        message: CompleteJsConsoleInput,
        reply: Reply<CompleteJsConsoleInputResponse>,
    ) -> Handled {
        let vm = Vm::of_this_thread();
        let completion = self.top_level_document(vm).and_then(|document| {
            let realm = document.relevant_settings_object().realm();
            with_temporary_execution_context(realm, || complete_console_input(vm, realm, message.input.as_bytes()))
        });
        let text = |text: &Vec<u8>| Utf8String::from(&utf16_string_of_utf8(Span::new(text)));
        reply.send(CompleteJsConsoleInputResponse {
            match_prop: completion
                .as_ref()
                .map(|completion| text(&completion.match_prop))
                .unwrap_or_default(),
            matches: completion.map(|completion| completion.matches.iter().map(text).collect()),
        });
        Ok(())
    }

    fn start_sending_console_output(&mut self, message: StartSendingConsoleOutput) -> Handled {
        PageState::start_sending_console_output(self, message.messages, message.errors);
        Ok(())
    }

    fn log_console_warning(&mut self, message: LogConsoleWarning) -> Handled {
        let text = JsonValue(utf8(message.message)?.into());
        let document = self.top_level_document(Vm::of_this_thread());
        if document.is_some_and(|document| document.cross_process_id() == message.document_id) {
            let warning = ConsoleMessage::log(ConsoleLogLevel::Warn, vec![text], None);
            self.put_out_console_message(warning, Destination::BufferAndClient);
        }
        Ok(())
    }

    fn list_devtools_sources(&mut self, _: ListDevtoolsSources, reply: Reply<ListDevtoolsSourcesResponse>) -> Handled {
        let sources = debugger::sources(self);
        reply.send(ListDevtoolsSourcesResponse { sources });
        Ok(())
    }

    fn request_devtools_source(
        &mut self,
        message: RequestDevtoolsSource,
        reply: Reply<RequestDevtoolsSourceResponse>,
    ) -> Handled {
        let source = debugger::content_of_source(*self, &message.source_id);
        reply.send(RequestDevtoolsSourceResponse { source });
        Ok(())
    }

    fn get_debugger_source_positions(
        &mut self,
        message: GetDebuggerSourcePositions,
        reply: Reply<GetDebuggerSourcePositionsResponse>,
    ) -> Handled {
        let positions = debugger::breakpoint_positions_of_source(*self, &message.source_id);
        reply.send(GetDebuggerSourcePositionsResponse { positions });
        Ok(())
    }

    fn attach_debugger(&mut self, _: AttachDebugger) -> Handled {
        debugger::attach(self);
        Ok(())
    }

    fn configure_debugger(&mut self, message: ConfigureDebugger) -> Handled {
        debugger::configure(self, message.configuration);
        Ok(())
    }

    fn detach_debugger(&mut self, _: DetachDebugger) -> Handled {
        debugger::detach(self);
        Ok(())
    }

    fn interrupt_debugger(&mut self, _: InterruptDebugger) -> Handled {
        debugger::interrupt(self);
        Ok(())
    }

    fn resume_debugger(&mut self, message: ResumeDebugger) -> Handled {
        debugger::resume(self, message.mode);
        Ok(())
    }

    fn update_debugger_blackboxing(&mut self, message: UpdateDebuggerBlackboxing) -> Handled {
        debugger::update_blackboxing(self, message.url, message.ranges, message.operation);
        Ok(())
    }

    fn set_debugger_breakpoint(
        &mut self,
        message: SetDebuggerBreakpoint,
        reply: Reply<SetDebuggerBreakpointResponse>,
    ) -> Handled {
        let success = debugger::set_breakpoint(*self, message.location, message.options).is_ok();
        reply.send(SetDebuggerBreakpointResponse { success });
        Ok(())
    }

    fn remove_debugger_breakpoint(
        &mut self,
        message: RemoveDebuggerBreakpoint,
        reply: Reply<RemoveDebuggerBreakpointResponse>,
    ) -> Handled {
        let success = debugger::remove_breakpoint(self, &message.location).is_ok();
        reply.send(RemoveDebuggerBreakpointResponse { success });
        Ok(())
    }

    fn get_debugger_environments(
        &mut self,
        message: GetDebuggerEnvironments,
        reply: Reply<GetDebuggerEnvironmentsResponse>,
    ) -> Handled {
        reply.send(GetDebuggerEnvironmentsResponse {
            error: None,
            environments: debugger::environments_of_frame(self, message.frame_id),
        });
        Ok(())
    }

    fn evaluate_javascript_in_debugger_frame(
        &mut self,
        message: EvaluateJavascriptInDebuggerFrame,
        reply: Reply<EvaluateJavascriptInDebuggerFrameResponse>,
    ) -> Handled {
        let result = debugger::evaluate_in_frame(self, message.frame_id, &message.source_text.into());
        reply.send(EvaluateJavascriptInDebuggerFrameResponse {
            error: result.as_ref().err().copied().map(Into::into),
            result: result.unwrap_or_default(),
        });
        Ok(())
    }

    fn get_debugger_object_properties(
        &mut self,
        message: GetDebuggerObjectProperties,
        reply: Reply<GetDebuggerObjectPropertiesResponse>,
    ) -> Handled {
        let properties = match message.scope {
            ObjectScope::Pause => debugger::properties_of_object(self, message.object_id),
            ObjectScope::Console => console::properties_of_object(self, message.object_id),
        };
        reply.send(GetDebuggerObjectPropertiesResponse {
            error: properties.as_ref().err().copied().map(Into::into),
            properties: properties.unwrap_or_default(),
        });
        Ok(())
    }

    fn inspect_dom_tree(&mut self, _: InspectDomTree, reply: Reply<InspectDomTreeResponse>) -> Handled {
        let vm = Vm::of_this_thread();
        if let Some(document) = self.top_level_document(vm) {
            let dom_tree = inspect_dom_tree(on_main_thread(vm), document.cell()).into();
            reply.send(InspectDomTreeResponse { dom_tree });
        }
        Ok(())
    }

    fn inspect_accessibility_tree(
        &mut self,
        _: InspectAccessibilityTree,
        reply: Reply<InspectAccessibilityTreeResponse>,
    ) -> Handled {
        let vm = Vm::of_this_thread();
        if let Some(document) = self.top_level_document(vm) {
            let tree = accessibility_report(on_main_thread(vm), document.cell(), AccessibilityReport::Tree);
            reply.send(InspectAccessibilityTreeResponse {
                accessibility_tree: (&tree).into(),
            });
        }
        Ok(())
    }

    fn request_internal_page_info(
        &mut self,
        message: RequestInternalPageInfo,
        reply: Reply<RequestInternalPageInfoResponse>,
    ) -> Handled {
        let info =
            AnonymousBuffer::create_with_bytes(&self.dump(message.r#type)).expect("there is memory for the dump");
        reply.send(RequestInternalPageInfoResponse {
            info: BufferCopiedOnReceipt::ToSend(info),
        });
        Ok(())
    }

    fn describe_owners_of_visual_context_nodes(
        &mut self,
        message: DescribeOwnersOfVisualContextNodes,
        reply: Reply<DescribeOwnersOfVisualContextNodesResponse>,
    ) -> Handled {
        let vm = Vm::of_this_thread();
        let (spatial, effect) = (&message.spatial_node_indices, &message.effect_node_indices);
        let owners = self
            .top_level_document(vm)
            .and_then(|document| owners_of_visual_context_nodes(on_main_thread(vm), document.cell(), spatial, effect));
        // NB: Zero is the epoch of no tree.
        let (structural_epoch, owners) =
            owners.unwrap_or_else(|| (0, vec![String::new(); spatial.len() + effect.len()]));
        reply.send(DescribeOwnersOfVisualContextNodesResponse {
            structural_epoch,
            owners: owners.into_iter().map(Utf8String::from).collect(),
        });
        Ok(())
    }

    fn inspect_storage(&mut self, message: InspectStorage, reply: Reply<InspectStorageResponse>) -> Handled {
        let document = self.top_level_document(Vm::of_this_thread());
        let items = document.map_or(json!([]), |document| {
            inspect_storage(&document, message.storage_endpoint)
        });
        reply.send(InspectStorageResponse {
            storage_items: JsonValue(items),
        });
        Ok(())
    }

    fn inspect_indexed_databases(
        &mut self,
        message: InspectIndexedDatabases,
        reply: Reply<InspectIndexedDatabasesResponse>,
    ) -> Handled {
        let InspectIndexedDatabases {
            request,
            host,
            names,
            options,
            ..
        } = message;
        let answer = match self.top_level_document(Vm::of_this_thread()) {
            Some(document) => answer_devtools(&document, request, &utf8(host)?, &names.0, &options.0),
            None => matches!(
                request,
                InspectionRequest::InspectStorage | InspectionRequest::InspectObjects
            )
            .then(|| json!({})),
        };
        if let Some(answer) = answer {
            reply.send(InspectIndexedDatabasesResponse {
                result: JsonValue(answer),
            });
        }
        Ok(())
    }

    fn inspect_dom_node(&mut self, message: InspectDomNode, reply: Reply<InspectDomNodeResponse>) -> Handled {
        let properties = JsonValue(inspector::inspect_node(*self, &message));
        reply.send(InspectDomNodeResponse { properties });
        Ok(())
    }

    fn clear_inspected_dom_node(&mut self, _: ClearInspectedDomNode) -> Handled {
        self.inspected_node.replace(None);
        Ok(())
    }

    fn inspect_grid_layouts(
        &mut self,
        message: InspectGridLayouts,
        reply: Reply<InspectGridLayoutsResponse>,
    ) -> Handled {
        let grid_layouts = JsonValue(inspector::grid_layouts(message.root_node_id));
        reply.send(InspectGridLayoutsResponse { grid_layouts });
        Ok(())
    }

    fn inspect_current_grid(
        &mut self,
        message: InspectCurrentGrid,
        reply: Reply<InspectCurrentGridResponse>,
    ) -> Handled {
        let grid_layout = JsonValue(inspector::current_grid(message.node_id));
        reply.send(InspectCurrentGridResponse { grid_layout });
        Ok(())
    }

    fn inspect_current_flexbox(
        &mut self,
        message: InspectCurrentFlexbox,
        reply: Reply<InspectCurrentFlexboxResponse>,
    ) -> Handled {
        let flexbox_layout = JsonValue(inspector::current_flexbox(
            message.node_id,
            message.only_look_at_parents,
        ));
        reply.send(InspectCurrentFlexboxResponse { flexbox_layout });
        Ok(())
    }

    fn list_style_sheets(&mut self, _: ListStyleSheets, reply: Reply<ListStyleSheetsResponse>) -> Handled {
        let style_sheets = inspector::style_sheets(*self);
        reply.send(ListStyleSheetsResponse { style_sheets });
        Ok(())
    }

    fn request_style_sheet_source(
        &mut self,
        message: RequestStyleSheetSource,
        reply: Reply<RequestStyleSheetSourceResponse>,
    ) -> Handled {
        if let Some(source) = inspector::text_of_style_sheet(*self, &message.identifier) {
            reply.send(RequestStyleSheetSourceResponse {
                source: (&source).into(),
            });
        }
        Ok(())
    }

    fn get_source(&mut self, _: GetSource) -> Handled {
        if let Some(document) = self.top_level_document(Vm::of_this_thread()) {
            let page_id = self.client.id();
            let html = (&highlighted_source_of(&document).into_utf16_string()).into();
            self.client.post_to_browser(DidGetHighlightedSource { page_id, html });
        }
        Ok(())
    }

    fn highlight_dom_node(&mut self, message: HighlightDomNode) -> Handled {
        inspector::highlight_node(*self, message.node_id, message.pseudo_element);
        Ok(())
    }

    fn highlight_flexbox(&mut self, message: HighlightFlexbox) -> Handled {
        inspector::highlight_flexbox(message.node_id, &message.options.0);
        Ok(())
    }

    fn clear_flexbox_highlight(&mut self, message: ClearFlexboxHighlight) -> Handled {
        inspector::remove_overlays(*self, InspectorOverlayKind::Flexbox, message.node_id);
        Ok(())
    }

    fn highlight_grid(&mut self, message: HighlightGrid) -> Handled {
        inspector::highlight_grid(message.node_id, &message.options.0);
        Ok(())
    }

    fn clear_grid_highlight(&mut self, message: ClearGridHighlight) -> Handled {
        inspector::remove_overlays(*self, InspectorOverlayKind::Grid, message.node_id);
        Ok(())
    }

    fn run_focusing_steps_for_navigable(&mut self, message: RunFocusingStepsForNavigable) -> Handled {
        if let Some(document) = self.active_document_of_hosted_navigable(message.navigable_id) {
            let cx = on_main_thread(Vm::of_this_thread());
            dom_bindings::run_focusing_steps_with_trigger(cx, document.cell(), message.focus_trigger);
        }
        Ok(())
    }

    fn navigate_focus_sequentially_into_navigable(
        &mut self,
        message: NavigateFocusSequentiallyIntoNavigable,
    ) -> Handled {
        let document = self.active_document_of_hosted_navigable(message.navigable_id);
        if let Some(document) = document.filter(CppDocument::is_fully_active) {
            let cx = on_main_thread(Vm::of_this_thread());
            dom_bindings::navigate_focus_sequentially_into(cx, document.cell(), message.forward);
        }
        Ok(())
    }

    fn navigate_focus_sequentially_from_container_of(
        &mut self,
        message: NavigateFocusSequentiallyFromContainerOf,
    ) -> Handled {
        let vm = Vm::of_this_thread();
        let container = self
            .navigable_with_id(message.navigable_id)
            .and_then(|navigable| navigable.container());
        if let Some(container) = container
            && document_of(vm, container.cell()).is_fully_active()
        {
            dom_bindings::navigate_focus_sequentially_from_container(
                on_main_thread(vm),
                container.cell(),
                message.forward,
            );
        }
        Ok(())
    }

    fn focus_window_of_navigable(&mut self, message: FocusWindowOfNavigable) -> Handled {
        if let Some(document) = self.active_document_of_hosted_navigable(message.navigable_id)
            && let Some(window) = document.window()
        {
            window.state().focus();
        }
        Ok(())
    }

    fn content_navigable_completely_finished_loading(
        &mut self,
        message: ContentNavigableCompletelyFinishedLoading,
    ) -> Handled {
        // NB: The document completely finished loading in the process hosting it. Its container, whose document this page
        //     hosts, runs steps 4 and 5 here.
        let navigable = self
            .navigable_with_id(message.navigable_id)
            .filter(|navigable| !navigable.is_local());
        if let Some(container) = navigable.and_then(|navigable| navigable.container()) {
            let cx = on_main_thread(Vm::of_this_thread());
            dom_bindings::content_navigable_completely_finished_loading(cx, container.cell());
        }
        Ok(())
    }

    fn queue_navigation_api_state_clear_task(&mut self, message: QueueNavigationApiStateClearTask) -> Handled {
        if let Some(navigable) = self.hosted_navigable_with_id(message.navigable_id) {
            navigable.queue_navigation_api_state_clear_task(Vm::of_this_thread());
        }
        Ok(())
    }

    // https://wicg.github.io/scroll-to-text-fragment/#restricting-the-text-fragment
    // NB: Creating navigation params by fetching sets request's text directive user activation to navigable's active
    //     document's, then sets the document's to false. This process holds that document, and the Hub asks it for the
    //     activation once that algorithm creates the request.
    fn take_text_directive_user_activation(
        &mut self,
        message: TakeTextDirectiveUserActivation,
        reply: Reply<TakeTextDirectiveUserActivationResponse>,
    ) -> Handled {
        let document = self.active_document_of_hosted_navigable(message.navigable_id);
        reply.send(TakeTextDirectiveUserActivationResponse {
            text_directive_user_activation: document.is_some_and(|document| {
                dom_bindings::take_text_directive_user_activation(on_main_thread(Vm::of_this_thread()), document.cell())
            }),
        });
        Ok(())
    }

    fn adopt_held_navigation(&mut self, message: AdoptHeldNavigation) -> Handled {
        if let Some(navigable) = self.hosted_navigable_with_id(message.navigable_id) {
            let cx = on_main_thread(Vm::of_this_thread());
            let navigation_id = message.navigation_id.into();
            dom_bindings::adopt_navigation_held_in_hub_process(cx, navigable.as_local_navigable_ref(), navigation_id);
        }
        Ok(())
    }

    fn navigation_ended(&mut self, message: NavigationEnded) -> Handled {
        if let Some(navigable) = self.hosted_navigable_with_id(message.navigable_id) {
            let cx = on_main_thread(Vm::of_this_thread());
            let navigation_id = message.navigation_id.into();
            dom_bindings::navigation_ended(cx, navigable.as_local_navigable_ref(), &navigation_id);
        }
        Ok(())
    }

    fn abort_navigable_document(&mut self, message: AbortNavigableDocument) -> Handled {
        if let Some(navigable) = self.hosted_navigable_with_id(message.navigable_id) {
            let cx = on_main_thread(Vm::of_this_thread());
            dom_bindings::queue_a_task_to_abort_the_active_document(cx, navigable.as_local_navigable_ref());
        }
        Ok(())
    }

    fn unfullscreen_navigable_document(&mut self, message: UnfullscreenNavigableDocument) -> Handled {
        if let Some(navigable) = self.hosted_navigable_with_id(message.navigable_id) {
            self.unfullscreen_inclusive_descendants(&navigable);
        }
        Ok(())
    }

    fn navigation_params_creation_started(&mut self, message: NavigationParamsCreationStarted) -> Handled {
        if let Some(navigable) = self.hosted_navigable_with_id(message.navigable_id) {
            let cx = on_main_thread(Vm::of_this_thread());
            let navigation_id = message.navigation_id.into();
            dom_bindings::navigation_params_creation_started(cx, navigable.as_local_navigable_ref(), &navigation_id);
        }
        Ok(())
    }

    fn clear_pending_resource_timing_start_time_of_container(
        &mut self,
        message: ClearPendingResourceTimingStartTimeOfContainer,
    ) -> Handled {
        let navigable = self.navigable_with_id(message.navigable_id);
        if let Some(container) = navigable.and_then(|navigable| navigable.container()) {
            let cx = on_main_thread(Vm::of_this_thread());
            let navigation_id = message.navigation_id.into();
            dom_bindings::clear_pending_resource_timing_start_time(cx, container.cell(), &navigation_id);
        }
        Ok(())
    }

    fn update_visibility_state(&mut self, message: UpdateVisibilityState) -> Handled {
        if let Some(navigable) = self.hosted_navigable_with_id(message.navigable_id) {
            navigable.queue_visibility_state_update(Vm::of_this_thread(), message.visibility_state);
        }
        Ok(())
    }

    /// NB: Only an assistive technology asks for the tree (the UIs ask on its behalf once one uses the platform
    ///     accessibility API), so from here on, focus changes and DOM changes reach it as well.
    fn request_accessibility_tree(&mut self, _: RequestAccessibilityTree) -> Handled {
        accessibility::start_updates(*self);
        accessibility::publish(*self, true);
        Ok(())
    }

    fn perform_accessibility_press(
        &mut self,
        message: PerformAccessibilityPress,
        reply: Reply<PerformAccessibilityPressResponse>,
    ) -> Handled {
        let vm = Vm::of_this_thread();
        let element = self
            .node_with_id(message.node_id)
            .and_then(|node| dom_bindings::element_for_accessibility_press(on_main_thread(vm), node.cell()));
        if let Some(element) = element {
            let document = document_of(vm, element.cell());
            Window::run_activation_notification_steps(vm, &document, NotifyPageClient::No);
            reply.send(PerformAccessibilityPressResponse {
                document_id: document.cross_process_id(),
            });
            fire_a_click_event(element.cell());
            self.accessibility.did_perform_action();
        }
        Ok(())
    }

    fn perform_accessibility_action(&mut self, message: PerformAccessibilityAction) -> Handled {
        let action = utf8(message.action)?;
        if let Some(node) = self.node_with_id(message.node_id) {
            let cx = on_main_thread(Vm::of_this_thread());
            if dom_bindings::perform_accessibility_action(cx, node.cell(), &action, &message.value) {
                self.accessibility.did_perform_action();
            }
        }
        Ok(())
    }

    fn exit_fullscreen(&mut self, _: ExitFullscreen) -> Handled {
        let vm = Vm::of_this_thread();
        if let Some(document) = self.top_level_document(vm) {
            with_temporary_execution_context_and_callbacks(document.relevant_settings_object().realm(), || {
                fully_exit_fullscreen_of_document(on_main_thread(vm), document.cell());
            });
        }
        Ok(())
    }

    fn take_pointer_lock(&mut self, _: TakePointerLock) -> Handled {
        pointer_lock::lose_pointer_lock(Vm::of_this_thread(), *self);
        Ok(())
    }

    fn set_document_cookie_version_buffer(&mut self, message: SetDocumentCookieVersionBuffer) -> Handled {
        *self.cookie_versions.borrow_mut() = message.document_cookie_version_buffer.map_read_only().ok();
        Ok(())
    }

    fn deny_fullscreen_window(&mut self, _: DenyFullscreenWindow) -> Handled {
        fullscreen::did_deny_fullscreen_window(*self);
        Ok(())
    }

    fn container_fullscreen_complete(&mut self, message: ContainerFullscreenComplete) -> Handled {
        PageState::did_complete_containers(*self, message.navigable_id, true);
        Ok(())
    }

    fn container_unfullscreen_complete(&mut self, message: ContainerUnfullscreenComplete) -> Handled {
        PageState::did_complete_containers(*self, message.navigable_id, false);
        Ok(())
    }

    fn get_dom_node_inner_html(
        &mut self,
        message: GetDomNodeInnerHtml,
        reply: Reply<GetDomNodeInnerHtmlResponse>,
    ) -> Handled {
        if let Some(markup) = inspector_edits::markup(message.node_id, false) {
            reply.send(GetDomNodeInnerHtmlResponse { html: (&markup).into() });
        }
        Ok(())
    }

    fn get_dom_node_outer_html(
        &mut self,
        message: GetDomNodeOuterHtml,
        reply: Reply<GetDomNodeOuterHtmlResponse>,
    ) -> Handled {
        if let Some(markup) = inspector_edits::markup(message.node_id, true) {
            reply.send(GetDomNodeOuterHtmlResponse { html: (&markup).into() });
        }
        Ok(())
    }

    fn set_dom_node_outer_html(
        &mut self,
        message: SetDomNodeOuterHtml,
        reply: Reply<SetDomNodeOuterHtmlResponse>,
    ) -> Handled {
        let node_id = inspector_edits::set_outer_html(message.node_id, &message.html.into());
        reply.send(SetDomNodeOuterHtmlResponse { node_id });
        Ok(())
    }

    fn set_dom_node_text(&mut self, message: SetDomNodeText, reply: Reply<SetDomNodeTextResponse>) -> Handled {
        let node_id = inspector_edits::set_text(message.node_id, &message.text.into());
        reply.send(SetDomNodeTextResponse { node_id });
        Ok(())
    }

    fn set_dom_node_tag(&mut self, message: SetDomNodeTag, reply: Reply<SetDomNodeTagResponse>) -> Handled {
        let node_id = inspector_edits::set_tag(message.node_id, &fly_string(message.name));
        reply.send(SetDomNodeTagResponse { node_id });
        Ok(())
    }

    fn add_dom_node_attributes(
        &mut self,
        message: AddDomNodeAttributes,
        reply: Reply<AddDomNodeAttributesResponse>,
    ) -> Handled {
        let node_id = inspector_edits::set_attributes(message.node_id, attributes(message.attributes), None);
        reply.send(AddDomNodeAttributesResponse { node_id });
        Ok(())
    }

    fn replace_dom_node_attribute(
        &mut self,
        message: ReplaceDomNodeAttribute,
        reply: Reply<ReplaceDomNodeAttributeResponse>,
    ) -> Handled {
        let replacement = attributes(message.replacement_attributes);
        let node_id = inspector_edits::set_attributes(message.node_id, replacement, Some(fly_string(message.name)));
        reply.send(ReplaceDomNodeAttributeResponse { node_id });
        Ok(())
    }

    fn create_child_element(
        &mut self,
        message: CreateChildElement,
        reply: Reply<CreateChildElementResponse>,
    ) -> Handled {
        let node_id = inspector_edits::create_child(message.node_id);
        reply.send(CreateChildElementResponse { node_id });
        Ok(())
    }

    fn insert_dom_node_before(
        &mut self,
        message: InsertDomNodeBefore,
        reply: Reply<InsertDomNodeBeforeResponse>,
    ) -> Handled {
        let node_id = inspector_edits::move_node(message.node_id, message.parent_node_id, message.sibling_node_id);
        reply.send(InsertDomNodeBeforeResponse { node_id });
        Ok(())
    }

    fn clone_dom_node(&mut self, message: CloneDomNode, reply: Reply<CloneDomNodeResponse>) -> Handled {
        let node_id = inspector_edits::duplicate(message.node_id);
        reply.send(CloneDomNodeResponse { node_id });
        Ok(())
    }

    fn remove_dom_node(&mut self, message: RemoveDomNode, reply: Reply<RemoveDomNodeResponse>) -> Handled {
        let node_id = inspector_edits::remove(message.node_id);
        reply.send(RemoveDomNodeResponse { node_id });
        Ok(())
    }

    fn copy_selection(&mut self, message: CopySelection) -> Handled {
        editing_commands::copy_or_cut(*self, message.only_document, ClipboardAction::Copy);
        Ok(())
    }

    fn cut_selection(&mut self, message: CutSelection) -> Handled {
        editing_commands::copy_or_cut(*self, message.only_document, ClipboardAction::Cut);
        Ok(())
    }

    fn get_selected_text(&mut self, _: GetSelectedText, reply: Reply<GetSelectedTextResponse>) -> Handled {
        let selection = ByteString(Utf8String::from(&editing_commands::selected_text(*self)).into_bytes());
        reply.send(GetSelectedTextResponse { selection });
        Ok(())
    }

    fn get_dictionary_lookup(
        &mut self,
        message: GetDictionaryLookup,
        reply: Reply<GetDictionaryLookupResponse>,
    ) -> Handled {
        let lookup = dictionary_lookup::look_up(*self, message.position);
        reply.send(GetDictionaryLookupResponse { lookup });
        Ok(())
    }

    fn select_all(&mut self, message: SelectAll) -> Handled {
        editing_commands::select_all(*self, message.only_document);
        Ok(())
    }

    fn undo(&mut self, message: Undo) -> Handled {
        editing_commands::undo_or_redo(*self, message.only_document, HistoryAction::Undo);
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn redo(&mut self, message: Redo) -> Handled {
        editing_commands::undo_or_redo(*self, message.only_document, HistoryAction::Redo);
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn paste(&mut self, message: Paste) -> Handled {
        editing_commands::paste(*self, None, ContentToPaste::Text(message.text.into()));
        Ok(())
    }

    fn paste_from_clipboard(&mut self, message: PasteFromClipboard) -> Handled {
        // The UI process hands over the system clipboard's contents with its Paste command, keeping every supported
        // clipboard representation — where a bare-text handover would keep only the text.
        let content = ContentToPaste::SystemClipboard(message.system_clipboard_data);
        editing_commands::paste(*self, message.only_document, content);
        Ok(())
    }

    fn set_marked_text_from_input_method(&mut self, message: SetMarkedTextFromInputMethod) -> Handled {
        editing_commands::set_marked_text(*self, &message.text.into());
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn commit_text_from_input_method(&mut self, message: CommitTextFromInputMethod) -> Handled {
        let text = message.text.into();
        editing_commands::commit_text(*self, &text, message.replacement_start, message.replacement_length);
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn unmark_text_from_input_method(&mut self, _: UnmarkTextFromInputMethod) -> Handled {
        editing_commands::unmark_text(*self);
        web_page_update_input_method_state(*self);
        Ok(())
    }

    fn find_in_page(&mut self, message: messages::FindInPage) -> Handled {
        let query = Query {
            string: message.query.into(),
            is_case_sensitive: message.is_case_sensitive,
            highlights_all_matches: false,
            dims_page: true,
        };
        self.client.did_find_in_page(find_in_page::find(*self, query));
        Ok(())
    }

    fn find_in_page_next_match(&mut self, _: FindInPageNextMatch) -> Handled {
        let result = find_in_page::find_again(*self, SearchDirection::Forward);
        self.client.did_find_in_page(result);
        Ok(())
    }

    fn find_in_page_previous_match(&mut self, _: FindInPagePreviousMatch) -> Handled {
        let result = find_in_page::find_again(*self, SearchDirection::Backward);
        self.client.did_find_in_page(result);
        Ok(())
    }

    fn find_in_page_end(&mut self, _: FindInPageEnd) -> Handled {
        find_in_page::end(*self);
        Ok(())
    }

    fn set_spell_checking_available(&mut self, message: SetSpellCheckingAvailable) -> Handled {
        text_services::set_editing_service_available(*self, EDITING_SERVICE_SPELL_CHECKING, message.available);
        Ok(())
    }

    fn set_writing_suggestions_available(&mut self, message: SetWritingSuggestionsAvailable) -> Handled {
        text_services::set_editing_service_available(*self, EDITING_SERVICE_WRITING_SUGGESTIONS, message.available);
        Ok(())
    }

    fn set_geolocation_emulated_position(&mut self, message: SetGeolocationEmulatedPosition) -> Handled {
        let result = geolocation::position_result(message.position, message.error_code);
        geolocation::set_emulated_position_data(*self, result);
        Ok(())
    }

    fn geolocation_position_response(&mut self, message: GeolocationPositionResponse) -> Handled {
        let result = geolocation::position_result(message.position, message.error_code)
            .unwrap_or(Err(GeolocationPositionErrorCode::PositionUnavailable));
        geolocation::receive_geolocation_position(*self, message.request_id, &result);
        Ok(())
    }

    fn consume_user_activation(&mut self, message: ConsumeUserActivation) -> Handled {
        Window::consume_user_activation_of_windows_hosted_by(Vm::of_this_thread(), *self, message.consumption);
        Ok(())
    }

    fn notify_about_user_activation(&mut self, message: NotifyAboutUserActivation) -> Handled {
        Window::notify_document_about_user_activation(Vm::of_this_thread(), *self, message.document_id);
        Ok(())
    }

    fn notification_clicked(&mut self, message: NotificationClicked) -> Handled {
        if let Some(notification) = self.notification_with_id(message.notification_id) {
            Notification::did_click(notification, Vm::of_this_thread());
        }
        Ok(())
    }

    fn notification_closed(&mut self, message: NotificationClosed) -> Handled {
        if let Some(notification) = self.notification_with_id(message.notification_id) {
            Notification::did_close(notification, Vm::of_this_thread());
        }
        Ok(())
    }

    fn color_picker_update(&mut self, message: ColorPickerUpdate) -> Handled {
        let color = message.picked_color.map(|color| {
            Utf16String::from_utf8(&format!(
                "#{:02x}{:02x}{:02x}",
                color.red(),
                color.green(),
                color.blue()
            ))
        });
        let closed = message.state == ColorPickerUpdateState::Closed;
        pickers::color_picker_update(*self, message.request_id, color, closed);
        Ok(())
    }

    fn request_translation_language_sample(
        &mut self,
        _: RequestTranslationLanguageSample,
        reply: Reply<RequestTranslationLanguageSampleResponse>,
    ) -> Handled {
        let sample = translation::language_sample(*self);
        reply.send(RequestTranslationLanguageSampleResponse { sample });
        Ok(())
    }

    fn start_translation(&mut self, message: StartTranslation) -> Handled {
        translation::start_translation(*self, utf8(message.source_language)?, utf8(message.target_language)?);
        Ok(())
    }

    fn stop_translation(&mut self, _: StopTranslation) -> Handled {
        translation::stop_translation(*self);
        Ok(())
    }

    fn replace_context_menu_misspelling(&mut self, message: ReplaceContextMenuMisspelling) -> Handled {
        text_services::replace_context_menu_misspelling(*self, &message.replacement.into());
        Ok(())
    }

    fn accept_spelling_word(&mut self, message: AcceptSpellingWord) -> Handled {
        text_services::accept_spelling_word(*self, message.word.into());
        Ok(())
    }

    fn forget_accepted_spelling_words(&mut self, _: ForgetAcceptedSpellingWords) -> Handled {
        text_services::forget_accepted_spelling_words(*self);
        Ok(())
    }

    fn did_complete_spelling_menu_action_for_testing(
        &mut self,
        message: DidCompleteSpellingMenuActionForTesting,
    ) -> Handled {
        let menu = Utf16String::from_utf8(&utf8(message.menu)?);
        text_services::did_complete_spelling_menu_action_for_testing(*self, menu);
        Ok(())
    }

    fn run_media_context_menu_action(&mut self, message: RunMediaContextMenuAction) -> Handled {
        media_context_menu::run_media_context_menu_action(*self, Vm::of_this_thread(), message.action);
        Ok(())
    }

    fn set_media_context_menu_playback_rate(&mut self, message: SetMediaContextMenuPlaybackRate) -> Handled {
        media_context_menu::set_media_context_menu_playback_rate(*self, Vm::of_this_thread(), message.playback_rate);
        Ok(())
    }

    fn media_session_action(&mut self, message: messages::MediaSessionAction) -> Handled {
        let details = MediaSessionActionDetails {
            action: message.action,
            seek_offset: message.seek_offset,
            seek_time: message.seek_time,
            fast_seek: message.fast_seek,
        };
        active_media_session::queue_action(*self, details);
        Ok(())
    }

    fn set_has_picture_in_picture_support(&mut self, message: SetHasPictureInPictureSupport) -> Handled {
        self.picture_in_picture.is_supported.set(message.has_support);
        Ok(())
    }

    fn did_open_picture_in_picture_window(&mut self, message: DidOpenPictureInPictureWindow) -> Handled {
        picture_in_picture_controller::did_open_window(Vm::of_this_thread(), *self, message.window_size);
        Ok(())
    }

    fn picture_in_picture_window_did_resize(&mut self, message: PictureInPictureWindowDidResize) -> Handled {
        picture_in_picture_controller::window_did_resize(Vm::of_this_thread(), *self, message.window_size);
        Ok(())
    }

    fn picture_in_picture_window_did_close(&mut self, message: PictureInPictureWindowDidClose) -> Handled {
        picture_in_picture_controller::window_did_close(Vm::of_this_thread(), *self, message.pause_video);
        Ok(())
    }

    /// The browser's controls over a Picture-in-Picture window keep the controls of the player that its page shows up
    /// while they are hovered or pressed, as the player's own controls do.
    fn set_picture_in_picture_window_controls_in_use(
        &mut self,
        message: SetPictureInPictureWindowControlsInUse,
    ) -> Handled {
        let vm = Vm::of_this_thread();
        if let Some(document) = self.top_level_document(vm) {
            media_controls::set_picture_in_picture_window_controls_in_use(
                on_main_thread(vm),
                document.cell(),
                message.in_use,
            );
        }
        Ok(())
    }
}

/// Has the page handle a message about it that names Rust as its receiver.
///
/// # Safety
///
/// The message must be one of WebContentServer that `IPC::RawMessage::hand_to_rust()` made for this call. Runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_page_handle_message_from_browser(mut page: PageStateRef, message: RawMessage<'_>) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        message.hand_to(|bytes, attachments, reply_to| {
            web_content_server::dispatch(&mut page, bytes, attachments, reply_to)
        });
    }
}
