/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>
#include <AK/Types.h>
#include <LibCore/Export.h>

extern "C" {
// Returns a number that no other call in the process returns, and never zero. More than one library of a process can
// hold a copy of a Rust crate, with statics of its own, so a crate can't keep this count itself.
CORE_API u64 ladybird_core_process_next_unique_id();

#if defined(AK_OS_WINDOWS)
// Has the system end the process with the given handle along with this one, however this one ends.
CORE_API void ladybird_core_process_end_with_this_process(void* child);
#endif
}
