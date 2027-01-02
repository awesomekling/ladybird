/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libgc_api::Trace;
use libsnapshot_rust::Snapshot;

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::call_function_object;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::{IteratorRecordImpl, get_iterator_from_method_impl};
use crate::runtime::map::{Map, NoValue, Position, Storage};
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, PropertyKind};
use crate::runtime::realm::Realm;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::set_iterator::SetIterator;
use crate::runtime::{map_prototype, set_prototype};

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Set")]
pub struct Set {
    base: Object,
    #[snapshot("[[SetData]]")]
    storage: GcRefCell<Storage<NoValue>>,
}

define_cell!(
    Set,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl ExternalMemorySize for Set {
    fn external_memory_size(&self) -> usize {
        self.storage.borrow().external_memory_size()
    }
}

impl Finalize for Set {
    fn finalize(&self) {
        Storage::release(&self.storage);
    }
}

impl Set {
    pub fn new(defer_gc: &DeferGc<'_>, vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) -> Set {
        Set {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            storage: GcRefCell::new(Storage::new(defer_gc)),
        }
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<Set> {
        realm.create_object(vm, |defer_gc| {
            Set::new(defer_gc, vm, realm, realm.intrinsics().set_prototype(vm))
        })
    }

    // NB: Unlike what the spec says, we implement Sets with the storage of a Map that keeps no values, so all the
    //     functions below do not directly implement the operations as defined by the specification.

    pub fn set_clear(&self, vm: &Vm) {
        Storage::modify(&self.storage, vm, Storage::clear);
    }

    pub fn set_remove(&self, vm: &Vm, value: Value) -> bool {
        Storage::modify(&self.storage, vm, |storage| storage.remove(value))
    }

    #[inline]
    pub fn set_has(&self, key: Value) -> bool {
        self.storage.borrow().get(key).is_some()
    }

    pub fn set_add(&self, vm: &Vm, key: Value) {
        Storage::modify(&self.storage, vm, |storage| storage.set(key, NoValue));
    }

    pub(super) fn try_add_entries_from(&self, vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) -> bool {
        if Storage::try_extend_from_array(&self.storage, vm, realm, object, |key| Some((key, NoValue))).is_some() {
            return true;
        }
        SetIterator::try_consume(vm, realm, object, |source, kind, start| {
            (kind == PropertyKind::Value).then(|| Storage::extend(&self.storage, vm, &source.storage, start))
        })
        .is_some()
    }

    /// Borrow the storage for an operation that neither runs user code nor collects.
    pub(super) fn borrow_storage(&self, _: &DeferGc<'_>) -> core::cell::Ref<'_, Storage<NoValue>> {
        self.storage.borrow()
    }

    pub fn set_size(&self) -> usize {
        self.storage.borrow().len()
    }

    #[inline]
    pub(super) fn next_value(&self, position: &Position) -> Option<Value> {
        position.next(&self.storage.borrow()).map(|(key, _)| key)
    }

    /// Visit values in insertion order, including values added during iteration.
    pub fn values(&self) -> impl Iterator<Item = Value> {
        let position = Position::default();
        core::iter::from_fn(move || self.next_value(&position))
    }

    pub fn for_each_value(&self, callback: impl FnMut(Value)) {
        self.values().for_each(callback);
    }

    pub fn copy(&self, vm: &Vm) -> Gc<Set> {
        let realm = vm.current_realm().expect("a Set is copied in a realm");
        let result = Set::create(vm, realm);
        Storage::extend(&result.storage, vm, &self.storage, 0);
        result
    }
}

// 24.2.1.1 Set Records, https://tc39.es/ecma262/#sec-set-records
pub(super) struct SetRecord {
    set_object: Gc<Object>,   // [[SetObject]]
    pub(super) size: f64,     // [[Size]]
    has: Has,                 // [[Has]]
    keys: Gc<FunctionObject>, // [[Keys]]
}

enum Has {
    Set(Gc<Set>),
    Map(Gc<Map>),
    Function(Gc<FunctionObject>),
}

impl SetRecord {
    /// All callers take the key from a Set, so it is already canonical.
    pub(super) fn has(&self, vm: &Vm, key: Value) -> ThrowCompletionOr<bool> {
        match self.has {
            Has::Set(set) => Ok(set.set_has(key)),
            Has::Map(map) => Ok(map.map_has(key)),
            Has::Function(has) => {
                Ok(call_function_object(vm, has, Value::from_object(self.set_object), &[key])?.to_boolean())
            }
        }
    }

    pub(super) fn keys_iterator(&self, vm: &Vm) -> ThrowCompletionOr<IteratorRecordImpl> {
        get_iterator_from_method_impl(vm, Value::from_object(self.set_object), self.keys)
    }
}

// 24.2.1.2 GetSetRecord ( obj ), https://tc39.es/ecma262/#sec-getsetrecord
pub(super) fn get_set_record(vm: &Vm, value: Value) -> ThrowCompletionOr<SetRecord> {
    // 1. If obj is not an Object, throw a TypeError exception.
    if !value.is_object() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&value]);
    }
    let object = value.as_object();

    // 2. Let rawSize be ? Get(obj, "size").
    let raw_size = object.get_with_keyed_cache(vm, &NAMES.size)?;

    // 3. Let numSize be ? ToNumber(rawSize).
    let number_size = raw_size.to_number(vm)?;

    // 4. NOTE: If rawSize is undefined, then numSize will be NaN.
    // 5. If numSize is NaN, throw a TypeError exception.
    if number_size.is_nan() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NumberIsNaN, &[&"size"]);
    }

    // 6. Let intSize be ! ToIntegerOrInfinity(numSize).
    let integer_size = number_size.to_integer_or_infinity(vm).must();

    // 7. If intSize < 0, throw a RangeError exception.
    if integer_size < 0.0 {
        return vm.throw_completion(ErrorKind::RangeError, ErrorType::NumberIsNegative, &[&"size"]);
    }

    // 8. Let has be ? Get(obj, "has").
    let has = object.get_with_keyed_cache(vm, &NAMES.has)?;

    // 9. If IsCallable(has) is false, throw a TypeError exception.
    if !has.is_function() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&has]);
    }

    // 10. Let keys be ? Get(obj, "keys").
    let keys = object.get_with_keyed_cache(vm, &NAMES.keys)?;

    // 11. If IsCallable(keys) is false, throw a TypeError exception.
    if !keys.is_function() {
        return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&keys]);
    }

    // OPTIMIZATION: GetSetRecord captures the method once for the whole operation.
    let has = has.as_function();
    let has = if let Some(set) = object.downcast::<Set>()
        && is_raw_native_function_running(vm, has, set_prototype::HAS_FUNCTION)
    {
        Has::Set(set)
    } else if let Some(map) = object.downcast::<Map>()
        && is_raw_native_function_running(vm, has, map_prototype::HAS_FUNCTION)
    {
        Has::Map(map)
    } else {
        Has::Function(has)
    };

    // 12. Return a new Set Record { [[SetObject]]: obj, [[Size]]: intSize, [[Has]]: has, [[Keys]]: keys }.
    Ok(SetRecord {
        set_object: object,
        size: integer_size,
        has,
        keys: keys.as_function(),
    })
}
