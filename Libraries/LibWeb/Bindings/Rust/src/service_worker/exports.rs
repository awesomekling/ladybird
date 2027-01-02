/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI of the service worker interfaces, which Libraries/LibWeb/ServiceWorker/RustIntegration.cpp declares.

use core::ffi::c_void;
use core::ptr::NonNull;

use libipc_rust::cpp_connection::EncodedValue;
use libjs_rust::api::Vm;

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::settings_object_argument;
use crate::bindings::interface::{Ref, cell_from_abi};
use crate::html::structured_serialize::cpp::OwnedSerializedTransferRecord;
use crate::service_worker::ServiceWorkerJobError;
use crate::service_worker::clients::{service_worker_claim_finished, service_worker_clients_matched};
use crate::service_worker::navigation_preload_manager::navigation_preload_settled;
use crate::service_worker::service_worker::{ServiceWorker, service_worker_state_changed};
use crate::service_worker::service_worker_container::{
    add_client_message, answered_request, enable_client_message_queue, notify_controller_change,
    service_worker_job_settled, service_worker_ready, service_worker_registration_lookup_finished,
};
use crate::service_worker::service_worker_global_scope::service_worker_skip_waiting_finished;
use crate::service_worker::service_worker_registration::{
    ServiceWorkerRegistrationSlot, ServiceWorkerUpdateViaCache, service_worker_registration_state_changed,
    service_worker_registration_update_via_cache_changed, service_worker_update_found,
};
use crate::service_worker::window_client::service_worker_client_navigated;

fn string_from_abi(string: ak::Span<'_, u8>) -> String {
    String::from_utf8_lossy(string.as_slice()).into_owned()
}

/// The job of a request of this process settled.
///
/// # Safety
///
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_job_settled(callback: NonNull<c_void>, result: EncodedValue<'_>) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    let result = result.decode().expect("C++ encodes the job result");
    service_worker_job_settled(vm, request, result);
}

/// The Hub found the registrations that a request of this process asked for.
///
/// # Safety
///
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_registration_lookup_finished(
    callback: NonNull<c_void>,
    registrations: EncodedValue<'_>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    let registrations = registrations.decode().expect("C++ encodes the registrations");
    service_worker_registration_lookup_finished(vm, request, registrations);
}

/// The Hub set a slot of a registration to the worker, if there is one, or to null.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_registration_state_changed(
    registration_id: u64,
    target: ServiceWorkerRegistrationSlot,
    worker: EncodedValue<'_>,
) {
    let vm = Vm::of_this_thread();
    let worker = worker.decode().expect("C++ encodes the worker");
    service_worker_registration_state_changed(vm, registration_id, target, worker);
}

/// The Hub set the state of a service worker.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_state_changed(worker: EncodedValue<'_>) {
    let vm = Vm::of_this_thread();
    service_worker_state_changed(vm, &worker.decode().expect("C++ encodes the worker"));
}

/// The Hub found an update of a registration, which it is installing.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_update_found(registration_id: u64) {
    let vm = Vm::of_this_thread();
    service_worker_update_found(vm, registration_id);
}

/// The Hub changed the update via cache mode of a registration.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_service_worker_registration_update_via_cache_changed(
    registration_id: u64,
    update_via_cache: ServiceWorkerUpdateViaCache,
) {
    let vm = Vm::of_this_thread();
    service_worker_registration_update_via_cache_changed(vm, registration_id, update_via_cache);
}

/// The Hub found the registration that resolves a ready promise of this process, or went away, and there is none.
///
/// # Safety
///
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_ready(callback: NonNull<c_void>, registration: EncodedValue<'_>) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    if let Some(registration) = registration.decode().expect("C++ encodes the registration") {
        service_worker_ready(vm, request, registration);
    }
}

/// A service worker posted a message to the service worker client whose realm this is.
///
/// # Safety
///
/// The settings object must be live, the origin must be lent for the call, and LibWeb hands
/// `record` over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_message_to_client(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    source: EncodedValue<'_>,
    origin: ak::Span<'_, u8>,
    record: *mut c_void,
) {
    // SAFETY: The caller passes a live settings object, and hands the record over.
    let (vm, realm, record) = unsafe {
        let (vm, realm) = settings_object_argument(settings_object);
        (vm, realm, OwnedSerializedTransferRecord::from_raw(record))
    };
    add_client_message(
        vm,
        realm,
        source.decode().expect("C++ encodes the service worker"),
        string_from_abi(origin),
        record,
    );
}

/// The Hub changed the active service worker of the service worker client whose realm this is.
///
/// # Safety
///
/// The settings object must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_notify_controller_change(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let (vm, realm) = settings_object_argument(settings_object);
    notify_controller_change(vm, realm);
}

/// Enables the client message queue of the ServiceWorkerContainer whose service worker client's realm this is.
///
/// # Safety
///
/// The settings object must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_enable_client_message_queue(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let (vm, realm) = settings_object_argument(settings_object);
    enable_client_message_queue(vm, realm);
}

/// The id of the service worker that the ServiceWorker object represents.
///
/// # Safety
///
/// `service_worker` must be the live cell of a ServiceWorker object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_id(service_worker: *mut c_void) -> u64 {
    // SAFETY: The caller passes the cell of a ServiceWorker object.
    let service_worker: Ref<ServiceWorker> = unsafe { cell_from_abi(service_worker) };
    service_worker.id()
}

/// The Hub ran the navigation preload request of this process, and gives the registration's state if it
/// succeeded.
///
/// # Safety
///
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_navigation_preload_settled(
    callback: NonNull<c_void>,
    state: EncodedValue<'_>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    navigation_preload_settled(vm, request, state.decode().expect("C++ encodes the state"));
}

/// The Hub found the clients that a request of a Clients object of this process matches.
///
/// # Safety
///
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_clients_matched(callback: NonNull<c_void>, clients: EncodedValue<'_>) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    service_worker_clients_matched(vm, request, clients.decode().expect("C++ encodes the clients"));
}

/// The Hub ran the substeps of a claim() of this process's service worker, or found that the worker is no longer
/// an active worker.
///
/// # Safety
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_claim_finished(callback: NonNull<c_void>, succeeded: bool) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    service_worker_claim_finished(vm, request, succeeded);
}

/// The Hub ran the substeps of a skipWaiting() of this process's service worker.
///
/// # Safety
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_skip_waiting_finished(callback: NonNull<c_void>) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    service_worker_skip_waiting_finished(vm, request);
}

/// The Hub answered a WindowClient.navigate() of this process's service worker. A navigation without
/// an error resolves with the client, or with null if there is none.
///
/// # Safety
///
/// The callback must be a live pending request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_service_worker_client_navigated(
    callback: NonNull<c_void>,
    error: EncodedValue<'_>,
    client: EncodedValue<'_>,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the live request.
    let request = unsafe { answered_request(vm, callback) };
    let error: Option<ServiceWorkerJobError> = error.decode().expect("C++ encodes the error");
    let client = client.decode().expect("C++ encodes the client");
    service_worker_client_navigated(vm, request, error.map_or(Ok(client), Err));
}
