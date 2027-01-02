/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The module map, with the modules that nothing but a later import() comes to, and what decides which module a
//! specifier stands for.

use ak::Utf16String;
use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};

use super::{PageLoader, PageWriter};
use crate::bindings::conversions::UsvString;
use crate::bindings::realm_data::realm_data;
use crate::html::environments::SpecifierResolution;
use crate::html::import_map::{ImportMap, ModuleSpecifierMap};
use crate::html::module_map::{ModuleLocationTuple, ModuleMapEntry};

#[derive(Snapshot)]
pub(crate) struct SavedModules {
    #[snapshot("module map")]
    pub(crate) module_map: Vec<(ModuleLocationTuple, ModuleMapEntry)>,
    #[snapshot("import map", with = SavedImportMap)]
    pub(crate) import_map: ImportMap,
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
            import_map: realm_data.import_map.borrow().clone(),
            resolved_module_set: realm_data.resolved_module_set.borrow().clone(),
        }
    }

    pub(super) fn restore(self, page: &PageLoader<'_>) {
        let realm_data = realm_data(page.vm, page.realm);
        realm_data.module_map.borrow_mut(page.vm).extend(self.module_map);
        realm_data.import_map.replace(self.import_map);
        realm_data.resolved_module_set.replace(self.resolved_module_set);
    }
}

/// The specifiers of an import map, and the addresses that it gives them.
type Rules = Vec<(Utf16String, Option<UsvString>)>;

#[derive(Snapshot)]
struct SavedImportMap {
    #[snapshot("imports")]
    imports: Rules,
    #[snapshot("scopes")]
    scopes: Vec<(Utf16String, Rules)>,
    #[snapshot("integrity")]
    integrity: Vec<(UsvString, Utf16String)>,
}

fn rules_of(map: &ModuleSpecifierMap, writer: &mut Writer<'_>) -> Rules {
    map.iter()
        .map(|(specifier, address)| (specifier.0.clone(), StandsFor::of(address, writer)))
        .collect()
}

fn map_from(rules: Rules, loader: &mut Loader<'_>) -> Result<ModuleSpecifierMap, Refusal> {
    let rules = rules.into_iter();
    rules
        .map(|(specifier, address)| Ok((specifier.into(), address.into_field(loader)?)))
        .collect()
}

impl StandsFor<ImportMap> for SavedImportMap {
    fn of(map: &ImportMap, writer: &mut Writer<'_>) -> Self {
        let ImportMap {
            imports,
            scopes,
            integrity,
        } = map;
        Self {
            imports: rules_of(imports, writer),
            scopes: scopes
                .iter()
                .map(|(prefix, map)| (prefix.0.clone(), rules_of(map, writer)))
                .collect(),
            integrity: integrity
                .iter()
                .map(|(url, metadata)| (StandsFor::of(url, writer), metadata.clone()))
                .collect(),
        }
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<ImportMap, Refusal> {
        let scopes = self.scopes.into_iter();
        let scopes = scopes.map(|(prefix, rules)| Ok((prefix.into(), map_from(rules, loader)?)));
        let scopes = scopes.collect::<Result<_, Refusal>>()?;
        let integrity = self.integrity.into_iter();
        let integrity = integrity.map(|(url, metadata)| Ok((url.into_field(loader)?, metadata)));
        let integrity = integrity.collect::<Result<_, Refusal>>()?;
        Ok(ImportMap {
            imports: map_from(self.imports, loader)?,
            scopes,
            integrity,
        })
    }
}
