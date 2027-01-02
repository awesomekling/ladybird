/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libsnapshot_rust::Snapshot;

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationtype
#[derive(Clone, Copy, PartialEq, Eq, Snapshot)]
pub(crate) enum NavigationType {
    #[snapshot("push")]
    Push,
    #[snapshot("replace")]
    Replace,
    #[snapshot("reload")]
    Reload,
    #[snapshot("traverse")]
    Traverse,
}
