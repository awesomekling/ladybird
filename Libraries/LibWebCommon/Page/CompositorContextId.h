/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/DistinctNumeric.h>
#include <AK/NumericLimits.h>
#include <LibWebCommon/Page/PageId.h>

namespace Web {

AK_TYPEDEF_DISTINCT_ORDERED_ID(u64, CompositorContextId);

inline CompositorContextId compositor_context_id_for_page(Web::PageId page_id)
{
    VERIFY(page_id.value() > 0);
    return CompositorContextId { page_id.value() };
}

// The context of a page has the ID of the page. The other contexts are nested in those, and the process that creates one
// names it within the namespace of the cross-process IDs it allocates. As no page ID needs more than the lower half of
// the bits, no two processes ever give a context the same ID.
inline CompositorContextId nested_compositor_context_id(u64 cross_process_id_namespace, u32 number)
{
    VERIFY(cross_process_id_namespace > 0);
    VERIFY(cross_process_id_namespace <= NumericLimits<u32>::max());
    return CompositorContextId { cross_process_id_namespace << 32 | number };
}

enum class PagePresentationRegistration {
    No,
    Yes,
};

}
