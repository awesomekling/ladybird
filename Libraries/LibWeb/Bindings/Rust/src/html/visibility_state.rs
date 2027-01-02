/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// https://html.spec.whatwg.org/multipage/interaction.html#visibility-state
pub(crate) use crate::ipc_types::Web_Bindings_DocumentVisibilityState as VisibilityState;

impl VisibilityState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Visible => "visible",
            Self::Hidden => "hidden",
        }
    }
}
