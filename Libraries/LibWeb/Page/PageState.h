/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibIPC/FfiConnection.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Page/Page.h>
#include <LibWebCommon/Fullscreen/FullscreenRequestType.h>
#include <LibWebCommon/HTML/AutoplayPolicy.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

namespace Web {

// What the context menu of a media element shows of it.
struct MediaContextMenuABI {
    bool is_video;
    bool is_playing;
    bool is_muted;
    bool has_user_agent_controls;
    bool is_looping;
    bool is_showing_statistics;
    bool is_fullscreen;
    bool is_picture_in_picture;
    bool can_enter_picture_in_picture;
    bool ignores_playback_rate;
    double playback_rate;
};

extern "C" {
// Defined in Bindings/Rust/src/page/state.rs.
GC::ForeignCell* web_page_state_create(Page&, PageClient&);
void web_page_did_lose_devtools_client(GC::ForeignCell&);
void web_page_did_close(GC::ForeignCell&);

// Defined in Bindings/Rust/src/html/devtools_console.rs.
void web_html_attach_devtools_console(DOM::Document&);

// Defined in Bindings/Rust/src/html/script_registry.rs.
void web_html_destroy_script_sources(HTML::RustScriptSources*);

// Defined in Bindings/Rust/src/page/fullscreen.rs.
void web_page_request_fullscreen_for_webdriver(DOM::Node& element, WebIDL::Promise&);
void web_page_exit_fullscreen(DOM::Document&, HTML::CrossProcessId const& requesting_navigable_id);
bool web_page_fullscreen_container(DOM::Node& container, HTML::CrossProcessId const& requesting_navigable_id, Fullscreen::RequestType);
void web_page_set_viewport_is_fullscreen(GC::ForeignCell&, bool is_fullscreen);

// Defined in Bindings/Rust/src/page/geolocation.rs.

// Defined in Bindings/Rust/src/page/dialogs.rs.
PendingDialog web_page_pending_dialog(GC::ForeignCell&);
FlatPtr web_page_pending_dialog_text(GC::ForeignCell&);
void web_page_close_dialog(GC::ForeignCell&, bool accept, GC::Ref<GC::Function<void()>> on_closed);
void web_page_abandon_dialogs(GC::ForeignCell&);

// Defined in Bindings/Rust/src/page/media_context_menu.rs.
MediaContextMenuABI web_page_open_media_context_menu(DOM::Node&);

// Defined in Bindings/Rust/src/page/media_elements.rs.
void web_page_register_video_sinks(GC::ForeignCell&);
void web_page_unregister_video_sinks(GC::ForeignCell&);

// Defined in Bindings/Rust/src/clipboard/clipboard_actions.rs.
void web_page_copy_png_image(GC::ForeignCell&, ReadonlyBytes png);

// Defined in Bindings/Rust/src/page/accessibility.rs.
bool web_page_accessibility_is_interested(GC::ForeignCell&);
void web_page_stop_accessibility_updates(GC::ForeignCell&);
void web_page_publish_waiting_accessibility_changes(GC::ForeignCell&);

// Defined in Bindings/Rust/src/page/editing_commands.rs.
void web_page_update_input_method_state(GC::ForeignCell&);

// Defined in Bindings/Rust/src/pointer_lock/mod.rs.
bool web_page_pointer_is_locked(GC::ForeignCell&);
DOM::Document* web_page_locked_pointer(GC::ForeignCell&, CSSPixelPoint& visual_viewport_position, CSSPixelPoint& screen_position);

// Defined in Bindings/Rust/src/page/messages_from_browser.rs.
void web_page_handle_message_from_browser(GC::ForeignCell&, IPC::FfiRawMessage);

// Defined in Bindings/Rust/src/browser.rs.
void web_handle_message_from_browser(IPC::FfiRawMessage);
void web_set_connection_to_browser(IPC::FfiConnection);
void web_handle_message_to_worker(IPC::FfiRawMessage);
void web_set_worker_connection_to_browser(IPC::FfiConnection);
void web_forget_worker_connection_to_browser();

// Defined in Bindings/Rust/src/html/autoplay.rs.
void web_html_set_autoplay_policy(HTML::AutoplayPolicy);
void web_html_add_autoplay_policy_of_site(FlatPtr site, HTML::AutoplayPolicy);

// Defined in Bindings/Rust/src/html/favicon.rs.
void web_html_load_fallback_favicon_if_needed(DOM::Document&);
void web_html_update_favicon_for_media_queries(DOM::Document&);

// Defined in Bindings/Rust/src/css/document_media_query_lists.rs.
void web_media_query_lists_evaluate_and_report_changes(DOM::Document&);

// Defined in Bindings/Rust/src/page/pickers.rs.
void web_page_close_picker_of_destroyed_document(DOM::Node&);

// Defined in Page/Page.cpp.
GC::ForeignCell* web_page_state_of_document(DOM::Document&);
GC::ForeignCell* web_page_state_of_navigable(HTML::Navigable&);
HTML::Navigable* web_page_navigable_with_id(Page&, HTML::CrossProcessId const&);
void web_page_for_each_hosted_document(Page&, void* context, void (*append)(void*, DOM::Document*));
void web_page_did_change_translator_of(DOM::Document&);
void web_page_update_documents_with_mutation_listeners(Page&);
bool web_page_hosted_root_of(DOM::Document&, HTML::CrossProcessId*);
FlatPtr web_page_user_style(Page&);
void web_page_take_held_viewport_size(Page&);
}

}
