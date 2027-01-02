/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Platform.h>
#include <AK/StringView.h>
#include <Store/SandboxPolicy.h>

#if !defined(AK_OS_LINUX) && !defined(AK_OS_MACOS)
#    include <LibSandbox/Sandbox.h>
#endif

namespace Store {

#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS)
[[nodiscard]] ErrorOr<void> apply_sandbox(StringView mach_server_name, Optional<StringView> site_directory);
#else
[[nodiscard]] inline ErrorOr<void> apply_sandbox(StringView, Optional<StringView> site_directory)
{
    return Sandbox::enter(sandbox_policy(site_directory));
}
#endif

}
