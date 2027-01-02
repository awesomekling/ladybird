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
    SYMBOL_SPECIES_GETTER, call_function_object, get_prototype_from_constructor,
};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Completion, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::intrinsics::Intrinsics;
use crate::runtime::iterator::get_iterator_values;
use crate::runtime::keyed_collections::canonicalize_keyed_collection_key;
use crate::runtime::native_function::{NativeFunction, define_constructor};
use crate::runtime::realm::Realm;
use crate::runtime::regexp_constructor::is_raw_native_function_running;
use crate::runtime::set::Set;
use crate::runtime::set_prototype;
use crate::runtime::static_properties::{getter, length, prototype, static_property_table, string};

define_constructor!(SetConstructor, Set, requires_new: "Set");

impl SetConstructor {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 24.2.2.1 Set.prototype, https://tc39.es/ecma262/#sec-set.prototype
                prototype(|vm, realm| { Value::from_object(realm.intrinsics().set_prototype(vm)) }),
                getter("@@species", SYMBOL_SPECIES_GETTER),
                length(0),
                string("name", "Set"),
            ]),
        );
    }

    // 24.2.1.1 Set ( [ iterable ] ), https://tc39.es/ecma262/#sec-set-iterable
    fn construct(function: &NativeFunction, vm: &Vm, new_target: Gc<FunctionObject>) -> ThrowCompletionOr<Gc<Object>> {
        // 1. If NewTarget is undefined, throw a TypeError exception.
        // NB: The call() of define_constructor! does this.

        let realm = vm.current_realm().expect("a constructor runs in a realm");
        let iterable = vm.argument(0);

        // 2. Let set be ? OrdinaryCreateFromConstructor(NewTarget, "%Set.prototype%", « [[SetData]] »).
        // 3. Set set.[[SetData]] to a new empty List.
        // OPTIMIZATION: The intrinsic constructor's "prototype" is a non-writable, non-configurable data property.
        let set = if new_target == function.as_function_object_gc() {
            Set::create(vm, realm)
        } else {
            let prototype = get_prototype_from_constructor(vm, new_target, Intrinsics::set_prototype)?;
            let shape = Object::shape_for_new_object_with_prototype(vm, realm, Some(prototype));
            Set::create_with_shape(vm, shape)
        };

        // 4. If iterable is either undefined or null, return set.
        if iterable.is_nullish() {
            return Ok(set.upcast());
        }

        // 5. Let adder be ? Get(set, "add").
        let adder = set.get_with_keyed_cache(vm, &NAMES.add)?;

        // 6. If IsCallable(adder) is false, throw a TypeError exception.
        if !adder.is_function() {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::NotAFunction,
                &[&"'add' property of Set"],
            );
        }
        let adder = adder.as_function();
        // OPTIMIZATION: Calling %Set.prototype.add% with the set as its this value only adds the value.
        let adder_is_intrinsic = is_raw_native_function_running(vm, adder, set_prototype::ADD_FUNCTION);

        // 7. Let iteratorRecord be ? GetIterator(iterable, sync).
        // 8. Repeat,
        if adder_is_intrinsic && iterable.is_object() && set.try_add_entries_from(vm, realm, iterable.as_object()) {
            return Ok(set.upcast());
        }

        get_iterator_values(vm, iterable, |next| {
            // a. Let next be ? IteratorStepValue(iteratorRecord).
            // b. If next is DONE, return set.
            // c. Let status be Completion(Call(adder, set, « next »)).
            // d. IfAbruptCloseIterator(status, iteratorRecord).
            if adder_is_intrinsic {
                set.set_add(vm, canonicalize_keyed_collection_key(next));
                return None;
            }
            call_function_object(vm, adder, Value::from_object(set), &[next])
                .err()
                .map(Completion::from)
        })
        .into_throw_completion_or()?;

        Ok(set.upcast())
    }
}
