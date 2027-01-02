/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_rust::api::{Trace, Vm};

use crate::bindings::Exception;
use crate::bindings::callback::PromiseCallbackFunction;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::promise::{TaskSource, queue_a_global_task_in_realm, queue_a_task};
use crate::storage_api::storage_key::obtain_a_storage_key;
use crate::web_locks::agent;

// https://w3c.github.io/web-locks/#obtain-a-lock-manager
/// Whether there is a lock manager for the environment.
pub(crate) fn can_obtain_lock_manager(environment: &CppEnvironmentSettingsObject) -> bool {
    // 1. Let map be the result of obtaining a local storage bottle map given environment and "web-locks".
    // 2. If map is failure, then return failure.
    // NB: Obtaining the map fails when obtaining a storage key for environment fails.

    // 3. Let bottle be map’s associated storage bottle.
    // 4. Return bottle’s associated lock manager.
    // NB: The browser process has the lock managers, and finds the one of the environment for each operation.
    obtain_a_storage_key(environment).is_some()
}

pub(crate) fn no_lock_manager_exception() -> Exception {
    Exception::dom("SecurityError", "This environment has no storage key for locks")
}

/// Enqueues the steps to the lock task queue, https://w3c.github.io/web-locks/#lock-task-queue
// A user agent has a lock task queue which is the result of starting a new parallel queue.
// NB: The lock managers that agents share are in the browser process, and each agent acts on its own requests and locks
//     in tasks of its event loop, which run in order.
pub(crate) fn enqueue_to_lock_task_queue<C: Trace + Clone + 'static>(vm: &Vm, captures: C, steps: fn(&Vm, C)) {
    queue_a_task(vm, TaskSource::WebLocks, captures, steps);
}

pub(crate) fn queue_web_locks_callback_task<C: Trace + Clone + 'static>(
    vm: &Vm,
    callback: &PromiseCallbackFunction,
    captures: C,
    steps: fn(&Vm, C),
) {
    let realm = callback.callback_context().realm();
    queue_a_global_task_in_realm(vm, realm, TaskSource::WebLocks, captures, steps);
}

/// Terminates the remaining locks and requests of the client, an environment of the agent of this thread.
pub(crate) fn terminate_remaining_locks_and_requests_of_client(vm: &Vm, environment: &CppEnvironmentSettingsObject) {
    // NB: An agent that never used Web Locks has nothing to let go of.
    if !agent::has_used_web_locks() {
        return;
    }
    enqueue_to_lock_task_queue(vm, environment.clone(), |vm, environment| {
        agent::terminate_remaining_locks_and_requests_of_client(vm, &environment);
    });
}
