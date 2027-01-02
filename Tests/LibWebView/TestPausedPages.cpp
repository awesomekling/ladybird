/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>
#include <LibWebView/PausedPages.h>

using WebView::DebuggerResumeMode;
using WebView::PausedPages;

static Vector<u64> ids(PausedPages const& pages)
{
    Vector<u64> ids;
    for (auto const& page : pages.all())
        ids.append(page.id.value());
    return ids;
}

TEST_CASE(pages_wait_in_the_order_that_they_paused_in)
{
    PausedPages pages;
    EXPECT(pages.is_empty());
    EXPECT(!pages.first().has_value());
    pages.add({ 1, {} });
    pages.add({ 2, Web::PageId { 2 } });
    pages.add({ 3, Web::PageId { 3 } });
    EXPECT_EQ(ids(pages), (Vector<u64> { 1, 2, 3 }));

    // A page is in there once, however often it says that it paused.
    pages.add({ 2, Web::PageId { 2 } });
    EXPECT_EQ(ids(pages), (Vector<u64> { 1, 3, 2 }));

    auto removed = pages.remove(3);
    EXPECT_EQ(removed->frame_page, Web::PageId { 3 });
    EXPECT(!pages.remove(3).has_value());
    EXPECT_EQ(ids(pages), (Vector<u64> { 1, 2 }));
    EXPECT(pages.remove(1).has_value());
    EXPECT(pages.remove(2).has_value());
    EXPECT(pages.is_empty());
}

TEST_CASE(a_page_that_steps_stays_the_first)
{
    PausedPages pages;
    pages.add({ 1, {} });
    pages.add({ 2, {} });

    pages.will_resume(1, DebuggerResumeMode::StepOver);
    (void)pages.remove(1);
    pages.add({ 3, {} });
    pages.add({ 4, {} });
    // Another page that goes on meanwhile does not end the step.
    pages.will_resume(4, DebuggerResumeMode::Continue);
    (void)pages.remove(4);
    pages.add({ 1, {} });
    EXPECT_EQ(ids(pages), (Vector<u64> { 1, 2, 3 }));

    pages.will_resume(1, DebuggerResumeMode::Continue);
    (void)pages.remove(1);
    pages.add({ 1, {} });
    EXPECT_EQ(ids(pages), (Vector<u64> { 2, 3, 1 }));
}

TEST_CASE(a_paused_page_goes_on_while_the_tab_waits_for_it)
{
    PausedPages pages;
    // One that is not paused can still pause where it unloads.
    EXPECT(!pages.start_waiting_for(1));
    EXPECT(pages.may_stay_paused(1));

    pages.add({ 1, {} });
    EXPECT(pages.start_waiting_for(1));
    EXPECT(!pages.may_stay_paused(1));
    EXPECT(pages.may_stay_paused(2));

    // The tab can wait for it again, after it went on.
    (void)pages.remove(1);
    EXPECT(pages.start_waiting_for(1));
    pages.stop_waiting_for(1);
    EXPECT(!pages.may_stay_paused(1));
    pages.clear();
    EXPECT(!pages.may_stay_paused(1));
    pages.stop_waiting_for(1);
    EXPECT(pages.may_stay_paused(1));
}
