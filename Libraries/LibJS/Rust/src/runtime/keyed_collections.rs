/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::layout::cell::{CellHeader, Gc};
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{can_be_held_weakly, preserve_identity_of_value_held_weakly};

// 24.5.1 CanonicalizeKeyedCollectionKey ( key ), https://tc39.es/ecma262/#sec-canonicalizekeyedcollectionkey
pub fn canonicalize_keyed_collection_key(key: Value) -> Value {
    // 1. If key is -0𝔽, return +0𝔽.
    if key.is_negative_zero() {
        return Value::from_f64(0.0);
    }

    // 2. Return key.
    key
}

/// Check the key and tell the embedder to preserve its identity before storing it in a weak collection.
#[inline]
pub(crate) fn weak_key_for_insertion(key: Value) -> Option<Gc<CellHeader>> {
    if !can_be_held_weakly(key) {
        return None;
    }
    preserve_identity_of_value_held_weakly(key);
    Some(key.as_cell())
}
