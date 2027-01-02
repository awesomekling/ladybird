/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibSandbox/Sandbox.h>
#include <LibSandbox/Seccomp.h>
#include <Store/Sandbox.h>

namespace Store {

ErrorOr<void> apply_sandbox(StringView, Optional<StringView> site_directory)
{
    TRY(Sandbox::install_no_new_privileges());
    TRY(Sandbox::configure_runtime());

    Vector<Sandbox::PathRule> paths;
    for (auto const& path : sandbox_policy(site_directory).paths)
        TRY(Sandbox::add_path_if_exists(paths, path.path, path.access));
    TRY(Sandbox::restrict_filesystem(paths.span()));

    Sandbox::SeccompPolicy policy;
    if (site_directory.has_value()) {
        policy.allow_readonly_file_opens();
        policy.allow_filesystem_metadata_queries();
        policy.allow_filesystem_writes();
    } else {
        policy.deny_readonly_filesystem_probes();
    }
    policy.allow_file_descriptor_operations();
    policy.allow_ipc();
    policy.allow_common_runtime();
    TRY(policy.install());

    return {};
}

}
