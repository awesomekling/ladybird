/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The module map, with the modules that nothing but a later import() comes to.

use libsnapshot_rust::Snapshot;

use super::{PageLoader, PageWriter};
use crate::bindings::realm_data::realm_data;
use crate::html::environments::SpecifierResolution;
use crate::html::module_map::{ModuleLocationTuple, ModuleMapEntry};

#[derive(Snapshot)]
pub(crate) struct SavedModules {
    #[snapshot("module map")]
    pub(crate) module_map: Vec<(ModuleLocationTuple, ModuleMapEntry)>,
    #[snapshot("resolved module set")]
    pub(crate) resolved_module_set: Vec<SpecifierResolution>,
}

impl SavedModules {
    pub(super) fn of(page: &PageWriter<'_>) -> Self {
        let realm_data = realm_data(page.vm, page.realm);
        let module_map = realm_data.module_map.borrow();
        Self {
            module_map: module_map
                .iter()
                .map(|(location, entry)| (location.clone(), entry.clone()))
                .collect(),
            resolved_module_set: realm_data.resolved_module_set.borrow().clone(),
        }
    }

    pub(super) fn restore(self, page: &PageLoader<'_>) {
        let realm_data = realm_data(page.vm, page.realm);
        realm_data.module_map.borrow_mut(page.vm).extend(self.module_map);
        realm_data.resolved_module_set.replace(self.resolved_module_set);
    }
}
