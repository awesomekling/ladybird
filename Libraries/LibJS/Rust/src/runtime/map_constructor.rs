/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{
    SYMBOL_SPECIES_GETTER, call_function_object, get_prototype_from_constructor, require_object_coercible,
};
use crate::runtime::array::Array;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::iterator::{add_entries_from_iterable, get_iterator_values};
use crate::runtime::keyed_collections::canonicalize_keyed_collection_key;
use crate::runtime::map::Map;
use crate::runtime::map_prototype;
use crate::runtime::native_function::{NativeFunction, define_constructor, raw_native};
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;
use crate::runtime::realm::Realm;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::static_properties::{getter, length, method, prototype, static_property_table, string};
use crate::runtime::value_conversions::MAX_ARRAY_LIKE_INDEX;

define_constructor!(MapConstructor, Map, requires_new: "Map");

impl MapConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 24.1.2.2 Map.prototype, https://tc39.es/ecma262/#sec-map.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().map_prototype(vm)) }),
                method("groupBy", raw_native!(MapConstructor::group_by), 2),
                getter("@@species", SYMBOL_SPECIES_GETTER),
                length(0),
                string("name", "Map"),
            ]),
        );
    }

    // 24.1.1.1 Map ( [ iterable ] ), https://tc39.es/ecma262/#sec-map-iterable
    fn construct(function: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let realm = vm.current_realm().expect("a constructor runs in a realm");

        // 2. Let map be ? OrdinaryCreateFromConstructor(NewTarget, "%Map.prototype%", « [[MapData]] »).
        // 3. Set map.[[MapData]] to a new empty List.
        // OPTIMIZATION: The intrinsic constructor's "prototype" is a non-writable, non-configurable data property.
        let map = if new_target == function.as_function_object_gc() {
            Map::create(vm, realm)
        } else {
            let prototype = get_prototype_from_constructor(vm, new_target, Intrinsics::map_prototype)?;
            let shape = Object::shape_for_new_object_with_prototype(vm, realm, Some(prototype));
            Map::create_with_shape(vm, shape)
        };

        // 4. If iterable is either undefined or null, return map.
        let iterable = vm.argument(0);
        if iterable.is_nullish() {
            return Ok(map.upcast());
        }

        // 5. Let adder be ? Get(map, "set").
        let adder = map.get_with_keyed_cache(vm, &NAMES.set)?;

        // 6. If IsCallable(adder) is false, throw a TypeError exception.
        if !adder.is_function() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::NotAFunction,
                &[&"'set' property of Map"],
            );
        }
        let adder = adder.as_function();
        // OPTIMIZATION: Calling %Map.prototype.set% with the map as its this value only sets the entry.
        let adder_is_intrinsic = is_raw_native_function_running(vm, adder, map_prototype::SET_FUNCTION);

        // 7. Return ? AddEntriesFromIterable(map, iterable, adder).
        if adder_is_intrinsic && iterable.is_object() && map.try_add_entries_from(vm, realm, iterable.as_object())? {
            return Ok(map.upcast());
        }

        add_entries_from_iterable(vm, iterable, |key, value| {
            if adder_is_intrinsic {
                map.map_set(vm, canonicalize_keyed_collection_key(key), value);
            } else {
                call_function_object(vm, adder, Value::from_object(map), &[key, value])?;
            }
            Ok(())
        })?;

        Ok(map.upcast())
    }

    // 24.1.2.1 Map.groupBy ( items, callback ), https://tc39.es/ecma262/#sec-map.groupby
    fn group_by(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a builtin runs in a realm");

        let items = vm.argument(0);
        let callback = vm.argument(1);

        // 1. Let groups be ? GroupBy(items, callback, collection).
        // 7.3.36 GroupBy ( items, callback, keyCoercion ), https://tc39.es/ecma262/#sec-groupby
        // 1. Perform ? RequireObjectCoercible(items).
        require_object_coercible(vm, items)?;

        // 2. If IsCallable(callback) is false, throw a TypeError exception.
        if !callback.is_function() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAFunction, &[&callback]);
        }
        let callback = callback.as_function();

        // 3. Let groups be a new empty List.
        // OPTIMIZATION: As in Object.groupBy, the callback cannot see the result or
        //               its arrays. Build them in place during GroupBy.
        let map = Map::create(vm, realm);

        // 4. Let iteratorRecord be ? GetIterator(items, sync).
        // 5. Let k be 0.
        let mut k: u64 = 0;

        // 6. Repeat,
        let mut visit = |value| -> ThrowCompletionOr<()> {
            // e. Let key be Completion(Call(callback, undefined, « value, 𝔽(k) »)).
            // f. IfAbruptCloseIterator(key, iteratorRecord).
            let key = call_function_object(vm, callback, Value::UNDEFINED, &[value, Value::from_f64(k as f64)])?;

            // h. Else,
            //    i. Assert: keyCoercion is collection.
            //    ii. Set key to CanonicalizeKeyedCollectionKey(key).
            let key = canonicalize_keyed_collection_key(key);

            // i. Perform AddValueToKeyedGroup(groups, key, value).
            if let Some(elements) = map.map_get(key) {
                elements.as_object().indexed_append(value, DEFAULT_ATTRIBUTES);
            } else {
                let elements = Array::create_from(vm, realm, &[value]);
                map.map_set(vm, key, Value::from_object(elements));
            }

            // j. Set k to k + 1.
            k += 1;

            // a. If k ≥ 2^53 - 1, then
            // NB: Check the limit before the next step so get_iterator_values closes the iterator.
            if k as f64 >= MAX_ARRAY_LIKE_INDEX {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::ArrayMaxSize, &[]);
            }
            Ok(())
        };
        get_iterator_values(vm, items, |value| visit(value).err().map(Completion::from)).into_throw_completion_or()?;

        // 2. Let map be ! Construct(%Map%).
        // 3. For each Record { [[Key]], [[Elements]] } group of groups, do
        //    a. Let elements be CreateArrayFromList(group.[[Elements]]).
        //    b. Let entry be the Record { [[Key]]: group.[[Key]], [[Value]]: elements }.
        //    c. Append entry to map.[[MapData]].
        // 4. Return map.
        Ok(Value::from_object(map))
    }
}
