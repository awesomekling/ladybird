/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AnyOf.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibWebCommon/Page/PageId.h>
#include <LibWebCommon/WebView/Debugger.h>

namespace WebView {

// The pages of a tab that a debugger paused. Each runs in a process of its own, so several can be paused at once. The
// first one is the one that the user goes on with.
class PausedPages {
public:
    struct Page {
        Web::PageId id;
        // The name of the page for DevTools at the time of the pause, which is empty for the page that displays the tab.
        Optional<Web::PageId> frame_page;
    };

    bool is_empty() const { return m_pages.is_empty(); }
    Optional<Page const&> first() const
    {
        if (m_pages.is_empty())
            return {};
        return m_pages.first();
    }
    Vector<Page> const& all() const { return m_pages; }
    bool contains(Web::PageId id) const
    {
        return any_of(m_pages, [&](auto const& page) { return page.id == id; });
    }

    // While the tab waits for a page that was paused, that one has to go on, also past the next breakpoint. Returns
    // whether stop_waiting_for() has to follow.
    bool start_waiting_for(Web::PageId id)
    {
        if (!contains(id) && may_stay_paused(id))
            return false;
        m_awaited_pages.append(id);
        return true;
    }

    void stop_waiting_for(Web::PageId id)
    {
        m_awaited_pages.remove_first_matching([&](auto awaited) { return awaited == id; });
    }

    bool may_stay_paused(Web::PageId id) const { return !m_awaited_pages.contains_slow(id); }

    void add(Page page)
    {
        (void)remove(page.id);
        // NB: A step ends in another pause, and must not hand over to a page that waits meanwhile.
        if (m_stepping_page != page.id) {
            m_pages.append(move(page));
            return;
        }
        m_stepping_page.clear();
        m_pages.prepend(move(page));
    }

    Optional<Page> remove(Web::PageId id)
    {
        auto index = m_pages.find_first_index_if([&](auto const& page) { return page.id == id; });
        if (!index.has_value())
            return {};
        return m_pages.take(*index);
    }

    void clear()
    {
        m_pages.clear();
        m_stepping_page.clear();
    }

    void will_resume(Web::PageId id, DebuggerResumeMode mode)
    {
        if (mode != DebuggerResumeMode::Continue)
            m_stepping_page = id;
        else if (m_stepping_page == id)
            m_stepping_page.clear();
    }

private:
    Vector<Page> m_pages;
    Optional<Web::PageId> m_stepping_page;
    // One for each time that the tab waits.
    Vector<Web::PageId> m_awaited_pages;
};

}
