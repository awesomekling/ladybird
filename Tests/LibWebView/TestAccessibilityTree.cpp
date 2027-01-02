/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/Find.h>
#include <LibTest/TestCase.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>

static WebView::AccessibilityNodeData const& node_named(Vector<WebView::AccessibilityNodeData> const& nodes, StringView name)
{
    auto node = find_if(nodes.begin(), nodes.end(), [&](auto const& node) { return node.name == name; });
    VERIFY(node != nodes.end());
    return *node;
}

// WebContent lays the nodes out in shared memory in Rust, and the UI reads them in C++.
TEST_CASE(accessibility_tree_and_its_changes_reach_the_ui)
{
    Test::HeadlessTestEnvironment environment { "TestAccessibilityTree"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();

    Optional<Vector<WebView::AccessibilityNodeData>> tree;
    Optional<WebView::AccessibilityTreeDelta> delta;
    u64 tree_sequence = 0;
    u64 delta_base_sequence = 0;
    view->on_accessibility_tree_received = [&](u64 sequence, auto encoded) {
        tree_sequence = sequence;
        tree = MUST(encoded.decode());
    };
    view->on_accessibility_tree_changed = [&](u64 base_sequence, u64, auto encoded) {
        delta_base_sequence = base_sequence;
        delta = MUST(encoded.decode());
    };

    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    view->load_html(R"~~~(<!DOCTYPE html><body style="margin: 0">
<h2 style="height: 40px; width: 300px; margin: 0">Päivää 😀</h2>
<input type="range" aria-label="volume" min="1" max="9" value="4">
<button aria-label="mute" aria-pressed="true" aria-description="Silence">x</button>)~~~"sv);
    EXPECT(Test::spin_until([&] { return loaded; }));

    view->request_accessibility_tree();
    EXPECT(Test::spin_until([&] { return tree.has_value(); }));

    auto const& heading = *find_if(tree->begin(), tree->end(), [](auto const& node) { return node.role == "heading"sv; });
    EXPECT_EQ(heading.name, "Päivää 😀"sv);
    EXPECT_EQ(heading.heading_level, 2);
    EXPECT_EQ(heading.bounds.size(), Gfx::IntSize(300, 40));
    EXPECT_EQ(heading.display, "block"sv);

    auto const& volume = node_named(*tree, "volume"sv);
    EXPECT_EQ(volume.role, "slider"sv);
    EXPECT_EQ(volume.details->value_numeric, 4.0);
    EXPECT_EQ(volume.details->value_minimum, 1.0);
    EXPECT_EQ(volume.details->value_maximum, 9.0);

    auto const& mute = node_named(*tree, "mute"sv);
    EXPECT_EQ(mute.pressed_state, WebView::AccessibilityNodeData::PressedState::Pressed);
    EXPECT_EQ(mute.details->description, "Silence"sv);

    view->run_javascript("document.querySelector('button').ariaLabel = 'unmute'; document.querySelector('h2').remove();"_string);
    EXPECT(Test::spin_until([&] { return delta.has_value(); }));
    EXPECT_EQ(delta_base_sequence, tree_sequence);
    EXPECT_EQ(node_named(delta->changed_nodes, "unmute"sv).id, mute.id);
    EXPECT(delta->removed_ids.contains_slow(heading.id));
}
