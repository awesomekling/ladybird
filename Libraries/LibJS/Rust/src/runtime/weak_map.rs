/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use hashbrown::HashMap;
use libgc_api::Trace;
use libsnapshot_rust::{Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::sweep::Sweep;
use crate::gc::visitor::Visitor;
use crate::gc::weak_container::WeakContainer;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{preserve_identity_of_value_held_weakly, weak_key};
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, allocate_object};
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;
use crate::snapshot::{RealmLoader, expect, weak};

/// The entries of a WeakMap. This stores cell pointers instead of object pointers to aide with sweeping. The keys are
/// weak: the VM's sweep callback removes the entries whose key died.
#[derive(Default)]
struct WeakMapValues(HashMap<Gc<CellHeader>, Value, foldhash::fast::RandomState>);

// SAFETY: Visits every value as reachable only while its key is. The keys are held weakly, and removed in
//         remove_dead_cells() once they die, together with their values, which then also hands the slots of the
//         surviving entries to a collection that moves cells.
unsafe impl Trace for WeakMapValues {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        for (&key, value) in &self.0 {
            // SAFETY: See above.
            unsafe { visitor.visit_ephemeron_without_pinning(key, value) };
        }
    }
}

impl SnapshotField for WeakMapValues {
    fn wire() -> Wire {
        Wire::list(Wire::Record(vec![
            Field::new("[[Key]]", Value::wire()),
            Field::new("[[Value]]", Value::wire()),
        ]))
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let entries = weak::entries_to_keep(self.0.iter().map(|(&key, &value)| (key, value)), writer);
        writer.write_unsigned(entries.len() as u64);
        for &(key, value) in entries.iter() {
            weak::write_key(key, writer);
            value.write(writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let mut values = Self::default();
        for _ in 0..loader.read_count()? {
            let (key, value) = (weak::read_key(loader)?, Value::read(loader)?);
            expect(values.0.insert(key, value).is_none(), "a collection has a key twice")?;
        }
        Ok(values)
    }
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "WeakMap", after = WeakMap::register_loaded)]
pub struct WeakMap {
    base: Object,
    #[snapshot("[[WeakMapData]]")]
    values: GcRefCell<WeakMapValues>,
}

define_cell!(
    WeakMap,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl ExternalMemorySize for WeakMap {
    fn external_memory_size(&self) -> usize {
        self.values.borrow().0.allocation_size()
    }
}

impl Finalize for WeakMap {
    fn finalize(&self) {
        drop(self.values.replace(WeakMapValues::default()));
    }
}

impl WeakMap {
    fn register_loaded(&self, loader: &mut Loader<'_>) {
        self.register(RealmLoader::of(loader).vm);
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<Self> {
        Self::create_with_shape(vm, realm.intrinsics().new_weak_map_shape(vm))
    }

    pub(super) fn create_with_shape(vm: &Vm, shape: Gc<Shape>) -> Gc<Self> {
        let map = allocate_object(vm, |_| Self {
            base: Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No),
            values: GcRefCell::new(WeakMapValues::default()),
        });
        map.register(vm);
        map
    }

    fn register(&self, vm: &Vm) {
        vm.register_weak_container(WeakContainer::new(self.as_gc(), Self::remove_dead_cells));
    }

    #[inline]
    pub fn weak_map_get(&self, key: Gc<CellHeader>) -> Option<Value> {
        let values = self.values.borrow();
        // OPTIMIZATION: Inserting a key hashes it. An unhashed cell cannot be in the table.
        if !key.has_identity_hash() {
            return None;
        }
        values.0.get(&key).copied()
    }

    /// Returns None for keys that cannot be held weakly.
    pub(crate) fn weak_map_get_or_insert(&self, vm: &Vm, key: Value, value: Value) -> Option<Value> {
        let cell = weak_key(key)?;
        if let Some(result) = self.weak_map_get(cell) {
            return Some(result);
        }
        preserve_identity_of_value_held_weakly(key);
        self.weak_map_set(vm, cell, value);
        Some(value)
    }

    pub fn weak_map_set(&self, vm: &Vm, key: Gc<CellHeader>, value: Value) {
        let mut values = self.values.borrow_mut(vm);
        let old_size = values.0.allocation_size();
        values.0.insert(key, value);
        let new_size = values.0.allocation_size();
        drop(values);
        vm.heap().account_external_memory_change(old_size, new_size);
    }

    pub fn weak_map_remove(&self, vm: &Vm, key: Gc<CellHeader>) -> bool {
        key.has_identity_hash() && self.values.borrow_mut(vm).0.remove(&key).is_some()
    }

    pub fn weak_map_size(&self) -> usize {
        self.values.borrow().0.len()
    }

    fn remove_dead_cells(object: &Object, sweep: &Sweep<'_>) {
        let weak_map = object
            .as_gc()
            .downcast::<WeakMap>()
            .expect("the weak container is a WeakMap");
        let mut values = weak_map.values.borrow_mut_in_sweep(sweep);
        values.0.retain(|&key, _| !sweep.is_dead(key));
        if sweep.moves_cells() {
            // NB: The keys are hashed by their identity hash, which moves do not change, so the table stays as it is.
            for (key, value) in &values.0 {
                // SAFETY: Only the map's own methods change the table, and none runs until the collection is over.
                unsafe {
                    sweep.record_slot(key);
                    sweep.record_value_slot(value);
                }
            }
        }
    }
}
