/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Service Workers, https://w3c.github.io/ServiceWorker/

pub(crate) mod cache;
pub(crate) mod cache_storage;
pub(crate) mod client;
pub(crate) mod clients;
pub(crate) mod exports;
pub(crate) mod extendable_event;
pub(crate) mod extendable_message_event;
pub(crate) mod fetch_event;
pub(crate) mod install_event;
pub(crate) mod is_async_module;
pub(crate) mod lifecycle_events;
pub(crate) mod messages;
pub(crate) mod navigation_preload_manager;
#[allow(
    clippy::module_inception,
    reason = "the bindings name the module of an interface after its IDL file"
)]
pub(crate) mod service_worker;
pub(crate) mod service_worker_container;
pub(crate) mod service_worker_global_scope;
pub(crate) mod service_worker_registration;
pub(crate) mod window_client;

use libjs_rust::api::{EmbedderCell, GcWeak, MarkedVec, Vm};

use crate::bindings::interface::{Interface, Ref, Wrapped};

/// Lets go of what the service worker code of an agent that is going away keeps outside its heap.
pub(crate) fn shut_down_service_workers_of_agent() {
    cache::forget_collected_caches_of_agent();
    service_worker::forget_service_worker_objects_of_agent();
    service_worker_registration::forget_registration_objects_of_agent();
    service_worker_global_scope::forget_global_scope_of_agent();
    lifecycle_events::forget_lifecycle_event_of_agent();
    messages::forget_extended_events_of_agent();
    fetch_event::forget_fetch_events_of_agent();
}

pub(crate) use crate::ipc_types::Web_ServiceWorker_ServiceWorkerJobError as ServiceWorkerJobError;

// https://w3c.github.io/ServiceWorker/#dfn-service-worker
pub(crate) use crate::ipc_types::Web_ServiceWorker_ServiceWorkerDescriptor as ServiceWorkerDescriptor;

// https://w3c.github.io/ServiceWorker/#dfn-service-worker-registration
pub(crate) use crate::ipc_types::Web_ServiceWorker_ServiceWorkerRegistrationSnapshot as ServiceWorkerRegistrationSnapshot;

/// The objects of an interface in the realms of this thread's agent, held by references that do not keep them alive.
pub(crate) struct LiveObjects<T: Interface> {
    objects: Vec<GcWeak<EmbedderCell<Wrapped<T>>>>,
    live_after_pruning: usize,
}

impl<T: Interface> LiveObjects<T> {
    const OBJECTS_BEFORE_FIRST_PRUNING: usize = 64;

    pub(crate) const fn new() -> Self {
        Self {
            objects: Vec::new(),
            live_after_pruning: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.objects.clear();
        self.live_after_pruning = 0;
    }

    pub(crate) fn add(&mut self, vm: &Vm, object: Ref<T>) {
        if self.objects.len() >= (2 * self.live_after_pruning).max(Self::OBJECTS_BEFORE_FIRST_PRUNING) {
            self.objects.retain(|object| object.get().is_some());
            self.live_after_pruning = self.objects.len();
        }
        self.objects.push(GcWeak::new(vm.heap(), object));
    }

    pub(crate) fn matching<'vm>(&self, vm: &'vm Vm, predicate: impl Fn(&T) -> bool) -> MarkedVec<'vm, Ref<T>> {
        let objects = MarkedVec::new(vm);
        for object in self.objects.iter().filter_map(GcWeak::get) {
            if predicate(&object) {
                objects.push(object);
            }
        }
        objects
    }
}
