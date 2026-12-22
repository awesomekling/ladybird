/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::css::style::fast_hash::fast_hasher;
use crate::css::style::index::StyleAtomID;
use crate::css::style::pipeline::rule_store::{
    CascadeLayerID, DeclarationBlockID, RuleKind, RuleVersion, SheetListStart, StyleScopeID,
};
use crate::css::style::weak_pool::WeakPool;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

const RULE_VERSIONS_PER_PAGE: usize = 128;

/// What a version says beside its selectors, which most rules of a sheet say alike.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct VersionContext {
    kind: RuleKind,
    declared_name: StyleAtomID,
    declaration_block: Option<DeclarationBlockID>,
    layer: CascadeLayerID,
    scope: StyleScopeID,
}

impl VersionContext {
    fn of(version: &RuleVersion) -> Self {
        let RuleVersion {
            kind,
            declared_name,
            selectors: _,
            declaration_block,
            layer,
            scope,
        } = *version;
        Self {
            kind,
            declared_name,
            declaration_block,
            layer,
            scope,
        }
    }
}

/// The versions of a page, each its selectors and which of the page's contexts it has.
#[derive(Clone, PartialEq, Eq, Hash)]
struct PagedVersions {
    selectors: [SheetListStart; RULE_VERSIONS_PER_PAGE],
    /// Which context each version has, where the page has several.
    context_of: Option<Box<[u8; RULE_VERSIONS_PER_PAGE]>>,
    contexts: smallvec::SmallVec<[VersionContext; 1]>,
}

// NB: A page packed anew holds no context twice, so the number of each fits.
const _: () = assert!(RULE_VERSIONS_PER_PAGE < u8::MAX as usize);

impl PagedVersions {
    fn new() -> Self {
        let empty = RuleVersion::new(RuleKind::Style);
        Self {
            selectors: [empty.selectors; RULE_VERSIONS_PER_PAGE],
            context_of: None,
            contexts: smallvec::smallvec![VersionContext::of(&empty)],
        }
    }

    fn get(&self, index: usize) -> RuleVersion {
        let context = self.context_of.as_ref().map_or(0, |context_of| context_of[index]);
        let VersionContext {
            kind,
            declared_name,
            declaration_block,
            layer,
            scope,
        } = self.contexts[usize::from(context)];
        RuleVersion {
            kind,
            declared_name,
            selectors: self.selectors[index],
            declaration_block,
            layer,
            scope,
        }
    }

    fn set(&mut self, index: usize, version: &RuleVersion) {
        self.selectors[index] = version.selectors;
        let context = VersionContext::of(version);
        let mut number = self.contexts.iter().position(|held| *held == context);
        if number.is_none() {
            // NB: Contexts no version has any more take numbers until the page is packed anew.
            if self.contexts.len() > usize::from(u8::MAX) {
                self.pack();
            }
            number = Some(self.contexts.len());
            self.contexts.push(context);
        }
        let number = u8::try_from(number.expect("the context has a number")).expect("the number of a context fits");
        match &mut self.context_of {
            Some(context_of) => context_of[index] = number,
            None if number == 0 => {}
            None => {
                let mut context_of = Box::new([0; RULE_VERSIONS_PER_PAGE]);
                context_of[index] = number;
                self.context_of = Some(context_of);
            }
        }
    }

    /// Hold the contexts the versions have alone, in the order the versions come to them, so that pages of equal
    /// versions are equal however they were written.
    fn pack(&mut self) {
        let Some(context_of) = &mut self.context_of else {
            self.contexts.truncate(1);
            self.contexts.shrink_to_fit();
            return;
        };
        let mut packed = smallvec::SmallVec::<[VersionContext; 1]>::new();
        for number in context_of.iter_mut() {
            let context = self.contexts[usize::from(*number)];
            let place = packed.iter().position(|held| *held == context).unwrap_or_else(|| {
                packed.push(context);
                packed.len() - 1
            });
            *number = u8::try_from(place).expect("a page has no more contexts than versions");
        }
        packed.shrink_to_fit();
        self.contexts = packed;
        if self.contexts.len() == 1 {
            self.context_of = None;
        }
    }

    fn heap_size(&self) -> usize {
        crate::heap_size::small_vec_bytes(&self.contexts)
            + self
                .context_of
                .as_ref()
                .map_or(0, |context_of| size_of_val(&**context_of))
    }
}

pub(in crate::css::style) struct RuleVersionPage {
    values: PagedVersions,
    shared_hash: Option<u64>,
}

impl RuleVersionPage {
    fn new(values: PagedVersions) -> Self {
        Self {
            values,
            shared_hash: None,
        }
    }
}

/// The pool equal pages of rule versions are shared through.
pub(in crate::css::style) type RuleVersionPages = Mutex<WeakPool<RuleVersionPage>>;

/// Rule versions contain only identities: numbers, and selector programs compared by address. Equal
/// pages are interned through the process's pool rather than copied.
#[derive(Clone, Default)]
pub(super) struct RuleVersionTable {
    pages: Vec<Arc<RuleVersionPage>>,
    len: usize,
    needs_sharing: bool,
}

impl RuleVersionTable {
    /// The bytes of the table's pages, each counted once.
    pub(super) fn heap_size(&self, sizer: &mut crate::heap_size::HeapSizer) -> usize {
        crate::heap_size::vec_bytes(&self.pages)
            + self
                .pages
                .iter()
                .map(|page| match sizer.arc_shallow(page) {
                    0 => 0,
                    bytes => bytes + page.values.heap_size(),
                })
                .sum::<usize>()
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    pub(super) fn push(&mut self, value: RuleVersion) {
        if self.len.is_multiple_of(RULE_VERSIONS_PER_PAGE) {
            self.pages.push(Arc::new(RuleVersionPage::new(PagedVersions::new())));
        }
        let index = self.len;
        self.len = self.len.checked_add(1).expect("rule version space exhausted");
        self.needs_sharing = true;
        self.set(index, value);
    }

    #[inline]
    pub(super) fn get(&self, index: usize) -> RuleVersion {
        assert!(index < self.len);
        self.pages[index / RULE_VERSIONS_PER_PAGE]
            .values
            .get(index % RULE_VERSIONS_PER_PAGE)
    }

    pub(super) fn set(&mut self, index: usize, value: RuleVersion) {
        assert!(index < self.len);
        if self.get(index) == value {
            return;
        }
        let page = &mut self.pages[index / RULE_VERSIONS_PER_PAGE];
        // NB: A page the pool knows is copied, as one another table holds is: the pool keeps no
        //     page alive, and the copy is published again where the table is next shared.
        if Arc::get_mut(page).is_none() {
            *page = Arc::new(RuleVersionPage::new(page.values.clone()));
        }
        let page = Arc::get_mut(page).expect("a private page has one owner");
        page.shared_hash = None;
        page.values.set(index % RULE_VERSIONS_PER_PAGE, &value);
        self.needs_sharing = true;
    }

    pub(super) fn share(&mut self, pool: &RuleVersionPages) {
        if !self.needs_sharing {
            return;
        }
        let mut pool = pool.lock().unwrap();
        for page in &mut self.pages {
            if page.shared_hash.is_some() {
                continue;
            }
            // A clone of the table, as a fork of the style engine, holds the unpublished page too, and publishes a
            // copy of its own.
            if Arc::get_mut(page).is_none() {
                *page = Arc::new(RuleVersionPage::new(page.values.clone()));
            }
            let private = Arc::get_mut(page).expect("a private page has one owner");
            private.values.pack();
            let mut hasher = fast_hasher();
            private.values.hash(&mut hasher);
            let hash = hasher.finish();
            if let Some(found) = pool.find(hash, |candidate| candidate.values == private.values) {
                *page = found;
                continue;
            }
            private.shared_hash = Some(hash);
            pool.insert(hash, page);
        }
        self.needs_sharing = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_pages_share_and_edits_detach_only_the_changed_page() {
        let pool = RuleVersionPages::default();
        let make_table = || {
            let mut table = RuleVersionTable::default();
            for _ in 0..RULE_VERSIONS_PER_PAGE * 2 + 1 {
                table.push(RuleVersion::new(RuleKind::Style));
            }
            table.share(&pool);
            table
        };
        let first = make_table();
        let mut second = make_table();
        for (left, right) in first.pages.iter().zip(&second.pages) {
            assert!(Arc::ptr_eq(left, right));
        }
        let index = RULE_VERSIONS_PER_PAGE + 7;
        let mut changed = second.get(index);
        changed.kind = RuleKind::Media;
        second.set(index, changed);
        assert_eq!(first.get(index).kind, RuleKind::Style);
        assert_eq!(second.get(index).kind, RuleKind::Media);
        assert!(Arc::ptr_eq(&first.pages[0], &second.pages[0]));
        assert!(!Arc::ptr_eq(&first.pages[1], &second.pages[1]));
        second.share(&pool);
        second.push(RuleVersion::new(RuleKind::Style));
        assert_eq!(first.len(), RULE_VERSIONS_PER_PAGE * 2 + 1);
        assert_eq!(second.len(), first.len() + 1);
        drop(second);
        let third = make_table();
        for (left, right) in first.pages.iter().zip(&third.pages) {
            assert!(Arc::ptr_eq(left, right));
        }
    }

    #[test]
    fn pages_hold_each_context_once_however_they_were_written() {
        let version = |context: u32, selectors: u32| {
            let mut version = RuleVersion::new(RuleKind::Style);
            version.layer = CascadeLayerID(0x5ee8_0000 + context);
            version.selectors = SheetListStart(selectors);
            version
        };
        let pool = RuleVersionPages::default();
        let mut table = RuleVersionTable::default();
        for index in 0..RULE_VERSIONS_PER_PAGE as u32 {
            table.push(version(index % 3, index));
        }
        let mut rewritten = table.clone();
        // More contexts than a page can number, all but the last of which no version keeps.
        for context in 100..1000 {
            rewritten.set(5, version(context, 5));
            assert_eq!(rewritten.get(5), version(context, 5));
        }
        for index in (0..RULE_VERSIONS_PER_PAGE as u32).rev() {
            assert_eq!(rewritten.get(index as usize).selectors, SheetListStart(index));
            rewritten.set(index as usize, version(index % 3, index));
        }
        table.share(&pool);
        rewritten.share(&pool);
        assert!(Arc::ptr_eq(&table.pages[0], &rewritten.pages[0]));
        assert_eq!(table.pages[0].values.contexts.len(), 3);

        for index in 0..RULE_VERSIONS_PER_PAGE as u32 {
            assert_eq!(table.get(index as usize), version(index % 3, index));
            table.set(index as usize, version(7, index));
        }
        table.share(&pool);
        assert_eq!(table.pages[0].values.heap_size(), 0);
        assert_eq!(table.get(9), version(7, 9));
        assert_eq!(rewritten.get(9), version(0, 9));
    }

    #[test]
    fn a_clone_shares_the_unpublished_pages_it_holds_with_the_original() {
        let pool = RuleVersionPages::default();
        let mut table = RuleVersionTable::default();
        for index in 0..RULE_VERSIONS_PER_PAGE + 1 {
            // NB: Names no other test gives, so that no page another test published is equal.
            let mut version = RuleVersion::new(RuleKind::Keyframes);
            version.set_declared_name(crate::css::style::StyleAtomID(0x5ee7_0000 + index as u32));
            table.push(version);
        }
        let mut clone = table.clone();
        clone.share(&pool);
        table.share(&pool);
        for (left, right) in table.pages.iter().zip(&clone.pages) {
            assert!(Arc::ptr_eq(left, right));
        }
    }
}
