/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "HeadlessTest.h"
#include <AK/JsonValue.h>
#include <AK/NumericLimits.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/WebView/ConsoleOutput.h>
#include <LibWebCommon/WebView/Debugger.h>
#include <LibWebView/HeadlessWebView.h>

// The value that an operation of the debugger completes with.
template<typename T, typename Operation>
static T wait_for(Operation&& operation)
{
    Optional<T> result;
    operation([&result](auto value) { result = move(value); });
    EXPECT(Test::spin_until([&] { return result.has_value(); }));
    return result.release_value();
}

static Optional<WebView::DebuggerValue> value_of(Vector<WebView::DebuggerEnvironment> const& environments, StringView name)
{
    for (auto const& environment : environments) {
        for (auto const& binding : environment.bindings) {
            if (binding.name == name)
                return binding.value;
        }
    }
    return {};
}

TEST_CASE(the_debugger_of_a_page)
{
    using WebView::DebuggerPauseReason;
    using WebView::DebuggerResumeMode;
    using WebView::DebuggerValueType;

    Test::HeadlessTestEnvironment environment { "TestScriptDebugger"sv };
    auto app = TRY_OR_FAIL(environment.create_application());
    auto view = Test::create_view();

    bool loaded = false;
    view->on_load_finish = [&](auto const&) { loaded = true; };
    view->load_html(R"~~~(<!DOCTYPE html>
<script>
function add(a, b) {
    let sum = a + b;
    return { answer: sum };
}
function stop() {
    debugger;
}
function fail() {
    throw new Error("failed");
}
</script>)~~~"sv);
    EXPECT(Test::spin_until([&] { return loaded; }));

    Vector<WebView::DebuggerPause> pauses;
    size_t resumes = 0;
    Vector<WebView::ConsoleOutput> messages;
    view->on_console_message = [&](WebView::ConsoleOutput message) { messages.append(move(message)); };
    view->attach_debugger([&](WebView::DebuggerPause pause) { pauses.append(move(pause)); }, [&] { ++resumes; });
    view->configure_debugger({ .ignore_caught_exceptions = false, .pause_on_exceptions = true });

    auto wait_for_pause = [&](size_t count) -> WebView::DebuggerPause const& {
        EXPECT(Test::spin_until([&] { return pauses.size() == count; }));
        return pauses.last();
    };
    auto run = [&](StringView source) {
        view->js_console_input(MUST(String::from_utf8(source)), [](auto) { });
    };
    auto resume = [&] {
        auto count = resumes;
        view->resume_debugger(DebuggerResumeMode::Continue);
        EXPECT(Test::spin_until([&] { return resumes > count; }));
    };

    // The source of the page, and where a breakpoint can go in it.
    auto sources = TRY_OR_FAIL(wait_for<ErrorOr<Vector<Web::HTML::ScriptRegistryDescription>>>([&](auto done) { view->retrieve_devtools_sources(move(done)); }));
    EXPECT_EQ(sources.size(), 1u);
    auto source = sources.first();
    EXPECT(source.is_inline_source);
    EXPECT_EQ(source.content_type, "text/html"sv);
    auto content = TRY_OR_FAIL(wait_for<ErrorOr<Web::HTML::ScriptRegistryContent>>([&](auto done) { view->request_devtools_source(source.id, move(done)); }));
    EXPECT(content.text.starts_with("<!DOCTYPE html>"sv));
    auto positions = TRY_OR_FAIL(wait_for<ErrorOr<Vector<WebView::DebuggerSourcePosition>>>([&](auto done) { view->retrieve_debugger_source_positions(source.id, move(done)); }));
    EXPECT_EQ(positions.size(), 7u);
    EXPECT(positions.first() == WebView::DebuggerSourcePosition { 4, 16 });

    WebView::DebuggerBreakpointLocation location { .source_id = source.id, .filename = {}, .line = 4, .column = {} };
    auto set_breakpoint = [&](WebView::DebuggerBreakpointOptions options) {
        return wait_for<ErrorOr<void>>([&](auto done) { view->set_debugger_breakpoint(location, move(options), move(done)); });
    };
    auto remove_breakpoint = [&] {
        return wait_for<ErrorOr<void>>([&](auto done) { view->remove_debugger_breakpoint(location, move(done)); });
    };
    auto evaluate = [&](u64 frame, StringView text) {
        return wait_for<ErrorOr<WebView::DebuggerEvaluationResult, String>>([&](auto done) { view->evaluate_javascript_in_debugger_frame(frame, MUST(String::from_utf8(text)), move(done)); });
    };
    auto properties_of = [&](u64 object_id, WebView::DebuggerObjectScope scope) {
        return wait_for<ErrorOr<WebView::DebuggerObjectProperties, String>>([&](auto done) { view->retrieve_debugger_object_properties(object_id, scope, move(done)); });
    };

    // A breakpoint pauses in the function, whose frame has its arguments, scopes, and objects.
    TRY_OR_FAIL(set_breakpoint({}));
    Optional<WebView::DebuggerValue> console_result;
    view->js_console_input("add(1, 2)"_string, [&](auto result) { console_result = MUST(move(result)); });
    auto const& pause = wait_for_pause(1);
    EXPECT_EQ(pause.reason, DebuggerPauseReason::Breakpoint);
    EXPECT(!pause.exception.has_value());
    EXPECT_EQ(pause.frames.size(), 2u);
    auto const& frame = pause.frames.first();
    EXPECT_EQ(frame.display_name, "add"sv);
    EXPECT_EQ(frame.location.line, 4u);
    EXPECT(frame.location.source.id == source.id);
    EXPECT_EQ(frame.this_value.type, DebuggerValueType::Undefined);
    EXPECT_EQ(frame.arguments.size(), 2u);
    EXPECT_EQ(frame.arguments[1].number_value, 2);

    auto environments = TRY_OR_FAIL(wait_for<ErrorOr<Vector<WebView::DebuggerEnvironment>>>([&](auto done) { view->retrieve_debugger_environments(frame.id, move(done)); }));
    EXPECT(environments.size() > 1);
    EXPECT(environments.first().parent_id == environments[1].id);
    EXPECT(!environments.last().parent_id.has_value());
    EXPECT_EQ(environments.first().type, WebView::DebuggerEnvironmentType::Function);
    EXPECT_EQ(environments.first().function_name, "add"_utf16);
    EXPECT_EQ(environments.last().object->object_class, "WindowProxy"sv);
    EXPECT_EQ(value_of(environments, "a"sv)->number_value, 1);
    EXPECT(value_of(environments, "sum"sv)->type == DebuggerValueType::Uninitialized);

    auto evaluated = evaluate(frame.id, "({ total: a + b, get text() { return ''; } })"sv);
    EXPECT(!evaluated.is_error() && !evaluated.value().is_throw);
    auto properties = properties_of(evaluated.value().value.object_id, WebView::DebuggerObjectScope::Pause).release_value();
    EXPECT_EQ(properties.prototype->object_class, "Object"sv);
    EXPECT_EQ(properties.properties.size(), 2u);
    EXPECT_EQ(properties.properties[0].name, "total"sv);
    EXPECT_EQ(properties.properties[0].value->number_value, 3);
    EXPECT(properties.properties[0].writable);
    EXPECT(!properties.properties[1].value.has_value());
    EXPECT_EQ(properties.properties[1].getter->object_class, "Function"sv);
    EXPECT_EQ(properties.properties[1].setter->type, DebuggerValueType::Undefined);
    EXPECT(evaluate(frame.id, "missing"sv).value().is_throw);
    EXPECT_EQ(evaluate(frame.id + 100, "a"sv).error(), "Unable to locate paused frame"sv);

    // A step goes to the next statement, and the script goes on from there.
    view->resume_debugger(DebuggerResumeMode::StepOver);
    EXPECT_EQ(wait_for_pause(2).reason, DebuggerPauseReason::ResumeLimit);
    EXPECT_EQ(pauses.last().frames.first().location.line, 5u);
    resume();
    EXPECT(Test::spin_until([&] { return console_result.has_value(); }));
    auto result_properties = properties_of(console_result->object_id, WebView::DebuggerObjectScope::Console).release_value();
    EXPECT_EQ(result_properties.properties.first().value->number_value, 3);
    EXPECT_EQ(properties_of(NumericLimits<u32>::max(), WebView::DebuggerObjectScope::Console).error(), "Unable to locate console object"sv);
    EXPECT_EQ(evaluate(frame.id, "a"sv).error(), "Debugger is not paused for this page"sv);

    // A condition decides whether the breakpoint pauses, and one that throws does pause.
    TRY_OR_FAIL(set_breakpoint({ .condition = "a === 5"_utf16, .log_value = {} }));
    run("add(1, 2); add(5, 6)"sv);
    EXPECT_EQ(wait_for_pause(3).frames.first().arguments.first().number_value, 5);
    resume();
    TRY_OR_FAIL(set_breakpoint({ .condition = "missing"_utf16, .log_value = {} }));
    run("add(1, 2)"sv);
    EXPECT_EQ(wait_for_pause(4).reason, DebuggerPauseReason::BreakpointConditionThrown);
    EXPECT_EQ(*pauses.last().reason_message, "[object ReferenceError]"sv);
    resume();

    // A logpoint logs, and does not pause.
    TRY_OR_FAIL(set_breakpoint({ .condition = {}, .log_value = "a, 'b'"_utf16, .show_stacktrace = true }));
    run("add(1, 2)"sv);
    EXPECT(Test::spin_until([&] { return messages.size() == 1; }));
    auto const& log = messages.first().output.get<WebView::ConsoleLog>();
    EXPECT_EQ(log.type, WebView::ConsoleLogType::LogPoint);
    EXPECT_EQ(log.level, WebView::ConsoleLogLevel::Log);
    EXPECT_EQ(log.arguments.size(), 2u);
    EXPECT_EQ(log.arguments[0].serialized(), "1"sv);
    EXPECT_EQ(log.arguments[1].as_string(), "b"sv);
    EXPECT_EQ(log.location->function, "add"_string);
    EXPECT_EQ(log.location->line, 4u);
    EXPECT_EQ(log.stacktrace->size(), 2u);
    TRY_OR_FAIL(set_breakpoint({ .condition = {}, .log_value = "missing"_utf16 }));
    run("add(1, 2)"sv);
    EXPECT(Test::spin_until([&] { return messages.size() == 2; }));
    EXPECT_EQ(messages.last().output.get<WebView::ConsoleLog>().type, WebView::ConsoleLogType::LogPointError);

    TRY_OR_FAIL(remove_breakpoint());
    EXPECT(remove_breakpoint().is_error());

    // Statements and exceptions pause as well, unless the source of the page is blackboxed.
    run("add(1, 2); stop()"sv);
    EXPECT_EQ(wait_for_pause(5).reason, DebuggerPauseReason::DebuggerStatement);
    resume();
    run("fail()"sv);
    EXPECT_EQ(wait_for_pause(6).reason, DebuggerPauseReason::Exception);
    EXPECT_EQ(pauses.last().exception->object_class, "Error"sv);
    resume();
    auto url = source.url.has_value() ? Utf16String::from_utf8(source.url->serialize()) : source.display_url;
    view->update_debugger_blackboxing(url, { { { 8, 0 }, { 9, 0 } } }, WebView::DebuggerBlackboxingOperation::Blackbox);
    run("stop(); fail()"sv);
    EXPECT_EQ(wait_for_pause(7).reason, DebuggerPauseReason::Exception);
    resume();

    // Nothing pauses for a client that is gone.
    view->detach_debugger();
    bool finished = false;
    view->js_console_input("stop(); fail()"_string, [](auto) { });
    view->js_console_input("1"_string, [&](auto) { finished = true; });
    EXPECT(Test::spin_until([&] { return finished; }));
    EXPECT_EQ(pauses.size(), 7u);
}
