/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The lock managers are in the browser process, where the agents of all processes share them. What the agent of a thread
//! keeps are the objects of its lock requests, of its locks and of its queries, by the ids that it gave them. It sends
//! each operation from its lock task queue, and hears what comes of it on that queue as well.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, GcWeak, Trace, Vm};

use crate::bindings::Exception;
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::with_temporary_execution_context_and_callbacks;
use crate::bindings::world::{StoredPromise, with_call_context};
use crate::browser::{ConnectionToBrowser, connection_to_browser};
use crate::ipc_types::{
    Web_WebLocks_LockCommand as LockCommand, Web_WebLocks_LockEvent as LockEvent, Web_WebLocks_LockInfo,
    Web_WebLocks_LockManagerSnapshot, Web_WebLocks_LockNews as LockNews, Web_WebLocks_LockNotice as LockNotice,
    Web_WebLocks_LockOperation as LockOperation, Web_WebLocks_QueryLocks as QueryLocks,
    Web_WebLocks_ReleaseLock as ReleaseLock, Web_WebLocks_RequestLock as RequestLock,
    Web_WebLocks_TerminateRemainingLocksAndRequests as TerminateRemainingLocksAndRequests, web_content_client,
    web_worker_client,
};
use crate::web_locks::abstract_operations::{enqueue_to_lock_task_queue, no_lock_manager_exception};
use crate::web_locks::lock::{LockData, LockDataRef};
use crate::web_locks::lock_manager::{LockInfo, LockManager, LockManagerSnapshot};
use crate::web_locks::lock_request::LockRequestRef;

/// The id of a query, or of a lock request, which the lock that it turns into keeps.
pub(crate) type LockRequestId = u64;

unsafe extern "C" {
    fn gc_root_create(cell: *mut c_void) -> *mut c_void;
    fn gc_root_destroy(root: *mut c_void);
}

#[derive(Trace)]
struct AgentObjects {
    requests: GcRefCell<HashMap<LockRequestId, LockRequestRef>>,
    locks: GcRefCell<HashMap<LockRequestId, LockDataRef>>,
    /// The locks whose client went away while they were held. The notice that one of them was stolen before that can
    /// still be on its way, and its released promise can be that of a document that is still there.
    #[gc(untraced)]
    locks_of_gone_clients: RefCell<HashMap<LockRequestId, GcWeak<EmbedderCell<LockData>>>>,
    queries: GcRefCell<HashMap<LockRequestId, StoredPromise>>,
}

static AGENT_OBJECTS_CLASS: EmbedderClass<AgentObjects> = EmbedderClass::new("WebLocksAgentObjects");

impl EmbedderValue for AgentObjects {
    const CLASS: &'static EmbedderClass<Self> = &AGENT_OBJECTS_CLASS;
}

type AgentObjectsRef = Gc<EmbedderCell<AgentObjects>>;

thread_local! {
    // NB: Keeping the root here lets the leak checker see it as reachable.
    static AGENT_OBJECTS: Cell<Option<(AgentObjectsRef, NonNull<c_void>)>> = const { Cell::new(None) };
}

/// Gives out the ids, which are unique in the process.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_lock_request_id() -> LockRequestId {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

fn agent_objects(vm: &Vm) -> AgentObjectsRef {
    if let Some((objects, _)) = AGENT_OBJECTS.get() {
        return objects;
    }
    let objects = AGENT_OBJECTS_CLASS.allocate(vm, |_| AgentObjects {
        requests: GcRefCell::new(HashMap::new()),
        locks: GcRefCell::new(HashMap::new()),
        locks_of_gone_clients: RefCell::new(HashMap::new()),
        queries: GcRefCell::new(HashMap::new()),
    });
    // NB: The objects live as long as the agent of the thread, which roots their cell.
    // SAFETY: The cell is a live cell of the heap.
    let root = NonNull::new(unsafe { gc_root_create(objects.as_ptr().cast()) }).expect("a root is allocated");
    AGENT_OBJECTS.set(Some((objects, root)));
    objects
}

fn existing_agent_objects() -> Option<AgentObjectsRef> {
    AGENT_OBJECTS.get().map(|(objects, _)| objects)
}

/// Whether the agent of this thread ever requested a lock or queried the locks.
pub(crate) fn has_used_web_locks() -> bool {
    existing_agent_objects().is_some()
}

pub(crate) fn keep_request(vm: &Vm, request: LockRequestRef) {
    agent_objects(vm).requests.borrow_mut(vm).insert(request.id, request);
}

fn take_request(vm: &Vm, id: LockRequestId) -> Option<LockRequestRef> {
    existing_agent_objects()?.requests.borrow_mut(vm).remove(&id)
}

pub(crate) fn keep_lock(vm: &Vm, lock: LockDataRef) {
    agent_objects(vm).locks.borrow_mut(vm).insert(lock.id, lock);
}

fn take_lock(vm: &Vm, id: LockRequestId) -> Option<LockDataRef> {
    existing_agent_objects()?.locks.borrow_mut(vm).remove(&id)
}

fn take_lock_of_gone_client(id: LockRequestId) -> Option<LockDataRef> {
    existing_agent_objects()?
        .locks_of_gone_clients
        .borrow_mut()
        .remove(&id)?
        .get()
}

pub(crate) fn keep_query(vm: &Vm, id: LockRequestId, promise: StoredPromise) {
    agent_objects(vm).queries.borrow_mut(vm).insert(id, promise);
}

fn take_query(vm: &Vm, id: LockRequestId) -> Option<StoredPromise> {
    existing_agent_objects()?.queries.borrow_mut(vm).remove(&id)
}

/// Sends the operation to the lock manager of the environment. This runs on the lock task queue, as all that follows
/// does.
fn send(environment: &CppEnvironmentSettingsObject, operation: LockOperation) {
    let command = LockCommand {
        environment_id: environment.id().into(),
        operation,
    };
    if let Some(ConnectionToBrowser::OfWorker(connection)) = connection_to_browser() {
        connection.post(web_worker_client::messages::DidIssueWebLockCommand { command });
    } else {
        let client = environment.page_client();
        client.post_to_browser(web_content_client::messages::DidIssueWebLockCommand {
            page_id: client.id(),
            command,
        });
    }
}

pub(crate) fn send_request(request: LockRequestRef, if_available: bool, steal: bool) {
    let operation = LockOperation::Request(RequestLock {
        id: request.id,
        name: (&request.name).into(),
        mode: request.mode,
        if_available,
        steal,
    });
    send(&request.environment, operation);
}

pub(crate) fn send_query(environment: &CppEnvironmentSettingsObject, id: LockRequestId) {
    send(environment, LockOperation::Query(QueryLocks { id }));
}

fn send_release(environment: &CppEnvironmentSettingsObject, id: LockRequestId) {
    send(environment, LockOperation::Release(ReleaseLock { id }));
}

/// Aborts the request, unless the agent knows already that it was granted.
pub(crate) fn abort_request(vm: &Vm, request: LockRequestRef) {
    // NB: The request can have been granted without the agent knowing yet. Then this releases the lock, and the notice of
    //     the grant finds no request.
    if take_request(vm, request.id).is_some() {
        send_release(&request.environment, request.id);
    }
}

/// Releases the lock. The agent keeps the lock until it hears that other agents can have it.
pub(crate) fn release_lock(vm: &Vm, lock: LockDataRef) {
    if existing_agent_objects().is_some_and(|objects| objects.locks.borrow().contains_key(&lock.id)) {
        lock.is_being_released.set(true);
        send_release(&lock.environment, lock.id);
    } else {
        // NB: The lock was stolen or its client is gone, so the browser process has nothing left to release.
        take_lock_of_gone_client(lock.id);
        LockData::lock_was_released(vm, lock);
    }
}

/// Terminates the remaining locks and requests of the client, which is an environment of the agent of this thread.
pub(crate) fn terminate_remaining_locks_and_requests_of_client(vm: &Vm, client: &CppEnvironmentSettingsObject) {
    let Some(objects) = existing_agent_objects() else {
        return;
    };
    let is_of_other_client = |environment: &CppEnvironmentSettingsObject| environment.as_ptr() != client.as_ptr();
    objects
        .requests
        .borrow_mut(vm)
        .retain(|_, request| is_of_other_client(&request.environment));
    let mut locks_of_gone_clients = objects.locks_of_gone_clients.borrow_mut();
    locks_of_gone_clients.retain(|_, lock| lock.get().is_some());
    objects.locks.borrow_mut(vm).retain(|id, lock| {
        let is_kept = is_of_other_client(&lock.environment) || lock.is_being_released.get();
        if !is_kept {
            locks_of_gone_clients.insert(*id, GcWeak::new(vm.heap(), *lock));
        }
        is_kept
    });
    // NB: The browser process still answers the releases and the queries that it got before this. Their promises can be
    //     those of a document that called the lock manager of the client, and outlive the client.
    send(client, LockOperation::Terminate(TerminateRemainingLocksAndRequests {}));
}

/// A notice on its way through the lock task queue.
#[derive(Clone, Trace)]
struct ReceivedNotice(#[gc(untraced)] LockNotice);

/// The browser process tells the agent of this thread what became of its operation, or of its lock.
pub(crate) fn did_receive_notice(notice: LockNotice) {
    enqueue_to_lock_task_queue(
        Vm::of_this_thread(),
        ReceivedNotice(notice),
        |vm, ReceivedNotice(LockNotice { id, news })| match news {
            LockNews::Event(LockEvent::Granted) => request_was_granted(vm, id),
            LockNews::Event(LockEvent::NotAvailable) => lock_is_not_available(vm, id),
            LockNews::Event(LockEvent::Stolen) => lock_was_stolen(vm, id),
            LockNews::Event(LockEvent::Released) => lock_was_released(vm, id),
            LockNews::Event(LockEvent::Refused) => was_refused(vm, id),
            LockNews::Snapshot(snapshot) => lock_state_was_snapshotted(vm, id, snapshot),
        },
    );
}

fn request_was_granted(vm: &Vm, id: LockRequestId) {
    if let Some(request) = take_request(vm, id) {
        with_temporary_execution_context_and_callbacks(request.realm, || LockManager::grant_request(vm, request));
    }
}

fn lock_is_not_available(vm: &Vm, id: LockRequestId) {
    if let Some(request) = take_request(vm, id) {
        LockManager::give_up_unavailable_request(vm, request);
    }
}

fn lock_was_stolen(vm: &Vm, id: LockRequestId) {
    if let Some(lock) = take_lock(vm, id).or_else(|| take_lock_of_gone_client(id)) {
        // https://w3c.github.io/web-locks/#request-a-lock, step 3.4.1.1.2:
        // 2. Reject lock’s released promise with an "AbortError" DOMException.
        with_temporary_execution_context_and_callbacks(lock.realm, || {
            lock.released_promise
                .reject_with_exception(vm, Exception::dom("AbortError", "Lock was stolen"));
        });
    }
}

fn lock_was_released(vm: &Vm, id: LockRequestId) {
    if let Some(lock) = take_lock(vm, id) {
        LockData::lock_was_released(vm, lock);
    }
}

/// The browser process found no lock manager for the environment of the request or the query.
fn was_refused(vm: &Vm, id: LockRequestId) {
    let promise = take_request(vm, id)
        .map(|request| request.promise)
        .or_else(|| take_query(vm, id));
    if let Some(promise) = promise {
        with_temporary_execution_context_and_callbacks(promise.realm(), || {
            promise.reject_with_exception(vm, no_lock_manager_exception());
        });
    }
}

fn lock_info(lock: Web_WebLocks_LockInfo) -> LockInfo {
    LockInfo {
        name: Some(lock.name.into()),
        mode: Some(lock.mode),
        client_id: Some(lock.client_id.into()),
    }
}

fn lock_state_was_snapshotted(vm: &Vm, id: LockRequestId, snapshot: Web_WebLocks_LockManagerSnapshot) {
    let Some(promise) = take_query(vm, id) else {
        return;
    };
    // https://w3c.github.io/web-locks/#snapshot-the-lock-state
    // 6. Resolve promise with «[ "held" → held, "pending" → pending ]».
    let snapshot = LockManagerSnapshot {
        held: Some(snapshot.held.into_iter().map(lock_info).collect()),
        pending: Some(snapshot.pending.into_iter().map(lock_info).collect()),
    };
    with_temporary_execution_context_and_callbacks(promise.realm(), || {
        with_call_context(vm, promise.realm(), |cx| promise.resolve(vm, snapshot.into_js(cx)));
    });
}

/// Lets go of the objects that the agent of this thread keeps, as the agent goes away with its heap. The browser process
/// lets go of what they stand for once it hears that the agent is gone.
pub(crate) fn shut_down() {
    if let Some((_, root)) = AGENT_OBJECTS.take() {
        // SAFETY: The root is the one agent_objects() created, and the heap it is in is alive.
        unsafe { gc_root_destroy(root.as_ptr()) };
    }
}
