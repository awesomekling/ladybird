/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <LibIPC/ReplyScope.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

class ResponsivenessWatch;

// Has the page of a tab written to a file, and keeps it while the tab has no process, until the tab goes back to it.
class WEBVIEW_API PageKeeper {
    AK_ALLOC_WITH_KMALLOC;
    AK_MAKE_NONCOPYABLE(PageKeeper);
    AK_MAKE_NONMOVABLE(PageKeeper);

public:
    explicit PageKeeper(ViewImplementation&);
    ~PageKeeper();

    // The callback gets why the page was not saved, if so, and else has to unload the tab or let the page go on, which
    // stands still until then. It is not called if the process of the page ends before, or after let_page_go_on().
    void save(Function<void(Optional<String> why_not_saved)> on_done);
    void let_page_go_on();

    bool is_saving() const { return m_is_saving; }
    // Whether the page is being saved, or stands still since it was.
    bool may_hold_page_still() const { return m_is_saving || m_page; }

    // The page goes on afterwards.
    void add_page_to_snapshot_list(Function<void(Optional<String> why_not_added)> on_done);
    // The page comes to the tab once that navigates to its URL.
    void load_snapshot(NonnullRefPtr<SavedPage>);

    RefPtr<SavedPage> const& saved_page() const { return m_page; }
    RefPtr<SavedPage> page_to_load_for(Web::HTML::PendingSessionHistoryEntryDescriptor const&);
    // A tab can have another view once it is loaded again.
    RefPtr<SavedPage> take_page();
    void keep_page(RefPtr<SavedPage>);
    void forget_page();
    void did_change_active_document();

    // From when a renderer gets the file until it has loaded the page, the tab has nothing else to show. So if the
    // renderer ends before, or stops responding, the page is loaded anew.
    void did_give_page_to_renderer(NonnullRefPtr<SavedPage>, WebContentPage& host);
    void did_finish_loading(WebContentPage const& host);
    void could_not_load_page(URL::URL const&, StringView why);
    void did_lose_process(WebContentClient&);

private:
    Optional<String> why_page_cannot_be_saved() const;
    Optional<String> why_saved_page_cannot_be_unloaded(ReadonlySpan<Web::HTML::CrossProcessId> saved_document_ids) const;

    struct PageComingBack {
        NonnullRefPtr<SavedPage> page;
        NonnullRefPtr<WebContentPage> host;
        NonnullRefPtr<ResponsivenessWatch> watch;
    };

    ViewImplementation& m_view;
    RefPtr<SavedPage> m_page;
    Optional<PageComingBack> m_page_coming_back;
    bool m_page_is_from_snapshot_list { false };
    bool m_is_saving { false };
    u64 m_abandoned_save_count { 0 };
    IPC::ReplyScope m_requests;
};

}
