/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The callee cache: what the call stub of JIT code (see `libjs_jit::codegen::generate_call_stub()`) needs to know about
//! the functions it called lately, each in one cache line. Without it, a call through the stub reads the function, its
//! shape, its shared data, its executable and the owner of its JIT entry slot, which programs that call through large
//! tables of functions keep missing in the CPU caches.
//!
//! The stub writes the entries, and only for functions it can call without the help of the runtime. Nothing an entry
//! holds changes while its function has its executable, which it loses in no other way than through a collection. No
//! entry is traced, and every collection clears all of them.

use core::cell::OnceCell;
use core::cell::UnsafeCell;

use libjs_jit::codegen::CalleeCacheEntry;

/// How many functions the cache has room for, a power of two.
const CALLEE_CACHE_CAPACITY: usize = 2048;

/// The mask that the stub makes indices with.
pub const CALLEE_CACHE_INDEX_MASK: u32 = (CALLEE_CACHE_CAPACITY - 1) as u32;

/// The callee of an entry that has none, a reserved tag that no value has.
const EMPTY_CALLEE: u64 = crate::layout::executable::CALL_CACHE_EMPTY_CALLEE;

#[derive(Default)]
pub struct CalleeCache {
    /// Made once the call stub is.
    entries: OnceCell<Box<[UnsafeCell<CalleeCacheEntry>]>>,
}

impl CalleeCache {
    /// The address of the entries, which stays the same for the life of the cache. JIT code writes to them.
    pub fn address(&self) -> u64 {
        let entries = self.entries.get_or_init(|| {
            (0..CALLEE_CACHE_CAPACITY)
                .map(|_| UnsafeCell::new(CalleeCacheEntry::with_callee(EMPTY_CALLEE)))
                .collect()
        });
        entries.as_ptr() as u64
    }

    /// Forgets every function, for a collection, which may free, move or flush what the entries point at.
    pub fn clear(&self) {
        for entry in self.entries.get().into_iter().flatten() {
            // SAFETY: Only JIT code of the thread this runs on accesses the entries otherwise, and it keeps no
            //         references to them.
            unsafe { (*entry.get()).callee = EMPTY_CALLEE };
        }
    }
}
