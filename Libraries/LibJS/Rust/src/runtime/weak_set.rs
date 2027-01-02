/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::sweep::Sweep;
use crate::gc::visitor::Visitor;
use crate::gc::weak_container::{WeakContainer, WeakKeyMap};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, allocate_object};
use crate::runtime::realm::Realm;
use crate::runtime::shape::Shape;
use crate::snapshot::{RealmLoader, expect, weak};

// SAFETY: Visits nothing, since every value is held weakly and removed in remove_dead_cells() once it dies, which then
//         also hands the slots of the surviving values to a collection that moves cells.
unsafe impl Trace for WeakKeyMap<()> {
    fn trace(&self, _: &mut Visitor) {}
}

impl SnapshotField for WeakKeyMap<()> {
    fn wire() -> Wire {
        Wire::list(Value::wire())
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let values = weak::entries_to_keep(self.0.keys().map(|&value| (value, Value::UNDEFINED)), writer);
        writer.write_unsigned(values.len() as u64);
        for &(value, _) in values.iter() {
            weak::write_key(value, writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let mut values = Self(Default::default());
        for _ in 0..loader.read_count()? {
            let is_new = values.0.insert(weak::read_key(loader)?, ()).is_none();
            expect(is_new, "a collection has a key twice")?;
        }
        Ok(values)
    }
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "WeakSet", after = WeakSet::register_loaded)]
pub struct WeakSet {
    base: Object,
    #[snapshot("[[WeakSetData]]")]
    values: GcRefCell<WeakKeyMap<()>>,
}

define_cell!(
    WeakSet,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl ExternalMemorySize for WeakSet {
    fn external_memory_size(&self) -> usize {
        self.values.borrow().0.allocation_size()
    }
}

impl Finalize for WeakSet {
    fn finalize(&self) {
        drop(self.values.replace(WeakKeyMap(Default::default())));
    }
}

impl WeakSet {
    fn register_loaded(&self, loader: &mut Loader<'_>) {
        self.register(RealmLoader::of(loader).vm);
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<Self> {
        Self::create_with_shape(vm, realm.intrinsics().new_weak_set_shape(vm))
    }

    pub(super) fn create_with_shape(vm: &Vm, shape: Gc<Shape>) -> Gc<Self> {
        let set = allocate_object(vm, |_| Self {
            base: Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No),
            values: GcRefCell::new(WeakKeyMap(Default::default())),
        });
        set.register(vm);
        set
    }

    fn register(&self, vm: &Vm) {
        vm.register_weak_container(WeakContainer::new(self.as_gc(), Self::remove_dead_cells));
    }

    #[inline]
    pub fn weak_set_has(&self, value: Gc<CellHeader>) -> bool {
        self.values.get(value).is_some()
    }

    pub fn weak_set_add(&self, vm: &Vm, value: Gc<CellHeader>) {
        self.values.insert(vm, value, ());
    }

    pub fn weak_set_remove(&self, value: Gc<CellHeader>) -> bool {
        self.values.remove(value)
    }

    pub fn weak_set_size(&self) -> usize {
        self.values.borrow().0.len()
    }

    fn remove_dead_cells(object: &Object, sweep: &Sweep<'_>) {
        let weak_set = object
            .as_gc()
            .downcast::<WeakSet>()
            .expect("the weak container is a WeakSet");
        let mut values = weak_set.values.borrow_mut_in_sweep(sweep);
        values.0.retain(|&cell, _| !sweep.is_dead(cell));
        if sweep.moves_cells() {
            // NB: The values are hashed by their identity hash, which moves do not change, so the table stays as it is.
            for value in values.0.keys() {
                // SAFETY: Only the set's own methods change the table, and none runs until the collection is over.
                unsafe { sweep.record_slot(value) };
            }
        }
    }
}
