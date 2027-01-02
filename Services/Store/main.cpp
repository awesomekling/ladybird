/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/ArgsParser.h>
#include <LibCore/CrashHandler.h>
#include <LibCore/EventLoop.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/Platform/TaskRole.h>
#include <LibCore/Platform/ThreadQoS.h>
#include <LibCore/Process.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibMain/Main.h>
#include <Store/Sandbox.h>

// Serves the connections of the process on the event loop of this thread, which runs once this returns 0.
extern "C" int store_initialize(ReadonlyBytes mach_server_name, ReadonlyBytes site_directory, u64 memory_limit);

// The databases of a site are held in memory, so what they may take depends on how much of it there is.
static u64 memory_limit()
{
    auto physical_memory = Core::System::physical_memory_bytes();
    // NB: A system that does not say how much memory it has gets the limit of a small one.
    if (physical_memory < 256 * MiB)
        return 1 * GiB;
    return physical_memory / 4;
}

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
#if !defined(AK_OS_WINDOWS)
    MUST(Core::System::signal(SIGPIPE, SIG_IGN));
#endif

    AK::set_rich_debug_enabled(true);

    int crash_report_fd = -1;
    StringView stats_log_directory;
    Core::ArgsParser args_parser;
    args_parser.add_option(stats_log_directory, "Directory for process statistics (JSON lines)", "stats-log-dir", 0, "path");
    args_parser.add_option(crash_report_fd, "Descriptor for anonymous crash diagnostics", "crash-report-fd", 0, "fd");
    StringView mach_server_name;
    StringView site_directory;
    bool wait_for_debugger = false;
    bool disable_sandbox = false;

    args_parser.add_option(mach_server_name, "Mach server name", "mach-server-name", 0, "mach_server_name");
    args_parser.add_option(site_directory, "Directory that has what the site stores", "site-directory", 0, "path");
    args_parser.add_option(wait_for_debugger, "Wait for debugger", "wait-for-debugger");
    args_parser.add_option(disable_sandbox, "Disable process sandboxing", "disable-sandbox");
    args_parser.parse(arguments);

    auto stats_log = TRY(Core::StatsLog::create(stats_log_directory, "ladybird-store"sv));

#if defined(AK_OS_WINDOWS)
    if (auto crash_report = Core::take_inherited_handle("crash-report"sv); !crash_report.is_error()) {
        if (auto result = Core::CrashHandler::initialize(crash_report.value()); result.is_error())
            warnln("Could not install crash report handler: {}", result.error());
        (void)crash_report.release_value().release();
    }
#else
    if (crash_report_fd >= 0) {
        if (auto result = Core::CrashHandler::initialize(crash_report_fd); result.is_error())
            warnln("Could not install crash report handler: {}", result.error());
    }
#endif

    if (wait_for_debugger)
        Core::Process::wait_for_debugger_and_break();

    if (auto result = Core::Platform::adopt_foreground_application_task_role(); result.is_error())
        warnln("Could not adopt the foreground application task role: {}", result.error());
    if (auto result = Core::Platform::set_current_thread_qos(Core::Platform::ThreadQoS::UserInitiated); result.is_error())
        warnln("Could not set main thread QoS: {}", result.error());

    auto& event_loop = Core::EventLoop::initialize_for_current_thread();

    auto memory_limit = ::memory_limit();

    if (!disable_sandbox)
        TRY(Store::apply_sandbox(mach_server_name, site_directory.is_empty() ? Optional<StringView> {} : site_directory));

    if (auto result = store_initialize(mach_server_name.bytes(), site_directory.bytes(), memory_limit); result != 0)
        return result;

    if (stats_log)
        stats_log->start_sampling();

    return event_loop.exec();
}
