/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/LexicalPath.h>
#include <AK/Optional.h>
#include <LibSandbox/Policy.h>

namespace Store {

// The directory is the one that has what the site of the store process stores. There is none if it keeps everything
// in memory, as for a private window.
inline Sandbox::Policy sandbox_policy(Optional<StringView> site_directory)
{
    Sandbox::Policy policy { .name = "store"sv };
    if (site_directory.has_value()) {
        // NB: No two sites have a directory of the same name.
        policy.instance = LexicalPath::basename(*site_directory);
        policy.allow(*site_directory, Sandbox::Access::ReadWrite);
    }
    return policy;
}

}
