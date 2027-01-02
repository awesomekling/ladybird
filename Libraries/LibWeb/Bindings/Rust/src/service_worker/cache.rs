/*
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Cache, https://w3c.github.io/ServiceWorker/#cache-interface

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::collections::HashMap;
use std::rc::Rc;

use ak::{Span, Utf16String};
use libcore_rust::core_event_loop::CoreEventLoop;
use libfetch_rust::infrastructure::http::request::ServiceWorkersMode;
use libfetch_rust::infrastructure::http::response::ResponseType;
use libhttp_rust::header_list::HeaderList;
use libipc_rust::MAX_MESSAGE_PAYLOAD_SIZE;
use libipc_rust::cpp_connection::EncodedValue;
use libjs_rust::api::{
    Array, EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Object, PropertyKey, Realm, Throw,
    Trace, Value, Vm,
};

use crate::bindings::environment_settings_object::{
    CppEnvironmentSettingsObject, settings_object_of_realm, settings_object_with_id,
};
use crate::bindings::global_object::is_service_worker_global_scope;
use crate::bindings::interface::{Ref, Wrappable, allocate, with_temporary_execution_context_and_callbacks, wrap};
use crate::bindings::promise::{deferred_invoke, get_promise_for_wait_for_all};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, PromiseSteps, StoredPromise};
use crate::bindings::{Exception, MustNotThrow, WebIdlResult};
use crate::dom::abort_signal::AbortSignal;
use crate::fetch::body::{ProcessBody, fully_read};
use crate::fetch::fetching::{
    self, BodyIntent, FetchAlgorithms, ProcessResponse, ProcessResponseSteps, UseParallelQueue,
};
use crate::fetch::headers::Guard;
use crate::fetch::infrastructure::fetch_controller::CppFetchController;
use crate::fetch::infrastructure::http::bodies::CppBody;
use crate::fetch::infrastructure::http::requests::{CppRequest, describe, materialize};
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::fetch::infrastructure::http::responses::{CppImmutableBytes, ImmutableBytes};
use crate::fetch::request::{Request, RequestInfo, RequestInit};
use crate::fetch::response::Response;
use crate::ipc_types::{
    Web_ServiceWorker_CacheBatchOperationDescriptor as CacheBatchOperationDescriptor,
    Web_ServiceWorker_CacheBatchOperationType as CacheBatchOperationType,
    Web_ServiceWorker_CacheBatchRequest as CacheBatchRequest, Web_ServiceWorker_CacheQueryKind as QueryKind,
    Web_ServiceWorker_CacheQueryParameters as CacheQueryParameters,
    Web_ServiceWorker_CacheQueryRequest as CacheQueryRequest, Web_ServiceWorker_CacheStorageError as CacheStorageError,
    Web_ServiceWorker_CacheStorageOperation as CacheStorageOperation,
    Web_ServiceWorker_CacheStorageRequest as CacheStorageRequest,
    Web_ServiceWorker_CacheStorageResult as CacheStorageResult, Web_ServiceWorker_CachedRequest as CachedRequest,
    Web_ServiceWorker_CachedRequestResponse as CachedRequestResponse,
    Web_ServiceWorker_CachedResponse as CachedResponse,
};
use crate::page::page_client::{post_from_page_or_worker, request_from_page_or_worker};
use crate::service_worker::service_worker_container::{PendingRequestRef, RequestToAnswer, ServiceWorkerRequestKind};
use crate::streams::readable_stream::{ReadableStream, is_readable_stream_locked};
use crate::streams::readable_stream_default_reader::ReadableStreamDefaultReader;
use crate::webidl::quota_exceeded_error;

unsafe extern "C" {
    fn web_service_worker_describe_cached_request(
        request: *mut c_void,
        context: *mut c_void,
        on_request: unsafe extern "C" fn(*mut c_void, EncodedValue<'_>),
    );
    fn web_service_worker_describe_cached_response(
        response: *mut c_void,
        context: *mut c_void,
        on_bytes: unsafe extern "C" fn(*mut c_void, Span<'_, u8>),
    );
    fn web_service_worker_request_from_description(description: Span<'_, u8>) -> *mut c_void;
    fn web_service_worker_response_from_description(
        settings_object: *mut c_void,
        description: Span<'_, u8>,
        body: Option<&ImmutableBytes>,
    ) -> *mut c_void;
}

/// The request as the Hub keeps it, unless it is too big.
pub(super) fn describe_request(request: &CppRequest) -> Option<CachedRequest> {
    unsafe extern "C" fn on_request(context: *mut c_void, request: EncodedValue<'_>) {
        let request = request.decode().expect("C++ encodes the request");
        // SAFETY: The context is the description of the caller.
        unsafe { *context.cast::<Option<CachedRequest>>() = Some(request) };
    }
    let mut description = None;
    // SAFETY: The request is live, and the description outlives the call.
    unsafe {
        web_service_worker_describe_cached_request(request.as_ptr(), (&raw mut description).cast(), on_request);
    }
    description
}

/// The response as the Hub keeps it, with the bytes of its body, unless it is too big.
fn describe_response(response: &CppResponseView, body: Option<Vec<u8>>) -> Option<CachedResponse> {
    unsafe extern "C" fn on_bytes(context: *mut c_void, bytes: Span<'_, u8>) {
        // SAFETY: The context is the description of the caller.
        unsafe { *context.cast::<Option<Vec<u8>>>() = Some(bytes.as_slice().to_vec()) };
    }
    let mut description = None;
    // SAFETY: The response is live, and the description outlives the call.
    unsafe {
        web_service_worker_describe_cached_response(response.as_ptr(), (&raw mut description).cast(), on_bytes);
    }
    Some(CachedResponse {
        description: description?,
        body,
    })
}

/// The request and the response of an item, unless their descriptions cannot be read. Another process of the partition
/// wrote those.
fn request_and_response_of_item(
    settings_object: &CppEnvironmentSettingsObject,
    item: CachedRequestResponse,
) -> Option<(CppRequest, CppResponseView)> {
    let body = item.response.body.map(CppImmutableBytes::from);
    // SAFETY: The descriptions and the body are lent for the calls, and the settings object is live. LibWeb returns
    //         null, or a reference that it hands over to the request and a live response.
    unsafe {
        let request = web_service_worker_request_from_description(Span::new(&item.request.description));
        let request = (!request.is_null()).then(|| CppRequest::adopt(request))?;
        let response = web_service_worker_response_from_description(
            settings_object.as_ptr(),
            Span::new(&item.response.description),
            body.as_deref(),
        );
        let response = (!response.is_null()).then(|| CppResponseView::from_raw(response))?;
        Some((request, response))
    }
}

/// What a collected Cache object represented, and for which environment.
struct CollectedCache {
    environment_id: Rc<str>,
    cache_id: u64,
}

thread_local! {
    /// The Cache objects that were collected since the Hub was last told, or None once the agent of this thread goes
    /// away.
    static COLLECTED_CACHES: RefCell<Option<Vec<CollectedCache>>> = const { RefCell::new(Some(Vec::new())) };
}

pub(super) fn forget_collected_caches_of_agent() {
    COLLECTED_CACHES.set(None);
}

fn tell_the_hub_of_collected_caches() {
    let collected = COLLECTED_CACHES.with_borrow_mut(|collected| collected.as_mut().map(core::mem::take));
    let mut caches_of_environments: HashMap<Rc<str>, Vec<u64>> = HashMap::new();
    for cache in collected.unwrap_or_default() {
        caches_of_environments
            .entry(cache.environment_id)
            .or_default()
            .push(cache.cache_id);
    }
    for (environment_id, cache_ids) in caches_of_environments {
        // The Hub lets go of everything that an environment represented when the environment is discarded.
        let Some(settings_object) = settings_object_with_id(Vm::of_this_thread(), &environment_id) else {
            continue;
        };
        let environment_id = (&*environment_id).into();
        post_from_page_or_worker!(
            settings_object.page_client(),
            DidReleaseCacheObjects {
                environment_id,
                cache_ids
            }
        );
    }
}

// https://w3c.github.io/ServiceWorker/#dictdef-cachequeryoptions
#[derive(Clone, Copy, Default, Trace)]
pub(crate) struct CacheQueryOptions {
    pub(crate) ignore_search: bool,
    pub(crate) ignore_method: bool,
    pub(crate) ignore_vary: bool,
}

impl From<CacheQueryOptions> for CacheQueryParameters {
    fn from(options: CacheQueryOptions) -> Self {
        let CacheQueryOptions {
            ignore_search,
            ignore_method,
            ignore_vary,
        } = options;
        Self {
            ignore_search,
            ignore_method,
            ignore_vary,
        }
    }
}

/// The result of invoking the initial value of Request as constructor with the request info as its argument, or what
/// that throws.
pub(crate) fn construct_request(vm: &Vm, realm: Gc<Realm>, request_info: &RequestInfo) -> WebIdlResult<Ref<Request>> {
    let request_object = Request::new_object(vm, realm, request_info, RequestInit::default())?;
    Ok(allocate(vm, |_| request_object))
}

fn method_is_get(request: Ref<Request>) -> bool {
    request.request().method == b"GET"
}

fn url_is_http_or_https(request: Ref<Request>) -> bool {
    matches!(request.request().url().scheme(), "http" | "https")
}

/// Calls `callback` with each field-value of the Vary headers of the header list until it returns false, and returns
/// whether it never did.
fn for_each_vary_header(header_list: &HeaderList, mut callback: impl FnMut(&[u8]) -> bool) -> bool {
    let mut completed = true;
    libhttp_rust::cache::for_each_vary_header(header_list, |field_value| {
        completed = callback(field_value);
        completed
    });
    completed
}

/// Resolves the promise with an array of new Response objects for the responses, whose headers are immutable.
fn resolve_cache_response_list(vm: &Vm, realm: Gc<Realm>, promise: StoredPromise, responses: &[CppResponseView]) {
    with_call_context(vm, realm, |cx| {
        let response_list = MarkedVec::with_capacity(vm, responses.len());
        for response in responses {
            let response_object = Response::create(vm, response.clone(), Guard::Immutable);
            response_list.push(Value::from_object(wrap(cx, response_object)));
        }
        // AD-HOC: The arrays that matchAll() and keys() resolve with are not frozen, matching other engines.
        //         https://github.com/w3c/ServiceWorker/issues/1722
        let array = Array::create_from_list(vm, realm, &response_list);
        promise.resolve(vm, Value::from_object(array.upcast::<Object>()));
    });
}

/// Resolves the promise with an array of new Request objects for the requests, whose headers are immutable.
fn resolve_cache_request_list(vm: &Vm, realm: Gc<Realm>, promise: StoredPromise, requests: &[CppRequest]) {
    with_call_context(vm, realm, |cx| {
        let request_list = MarkedVec::with_capacity(vm, requests.len());
        for request in requests {
            // SAFETY: This holds a reference to the request.
            let request = unsafe { describe(request.as_ptr(), None) };
            let request_object = Request::create(vm, request, Guard::Immutable, AbortSignal::create(vm));
            request_list.push(Value::from_object(wrap(cx, request_object)));
        }
        let array = Array::create_from_list(vm, realm, &request_list);
        promise.resolve(vm, Value::from_object(array.upcast::<Object>()));
    });
}

fn empty_array(vm: &Vm, realm: Gc<Realm>) -> Value {
    Value::from_object(Array::create_from(vm, realm, &[]).upcast::<Object>())
}

// https://w3c.github.io/ServiceWorker/#dfn-cache-batch-operation
#[derive(Clone, Trace)]
struct CacheBatchOperation {
    #[gc(untraced)]
    r#type: CacheBatchOperationType,
    /// The Request object of the request, which the batch reads when it runs.
    request: Ref<Request>,
    response: Option<CppResponseView>,
    options: CacheQueryOptions,
}

/// A cache job: the operations that the steps of a method run as one batch, and the promise they settle.
#[derive(Trace)]
struct CacheJob {
    cache: Ref<Cache>,
    realm: Gc<Realm>,
    promise: StoredPromise,
    operations: GcRefCell<Vec<CacheBatchOperation>>,
}

static CACHE_JOB_CLASS: EmbedderClass<CacheJob> = EmbedderClass::new("CacheJob");

impl EmbedderValue for CacheJob {
    const CLASS: &'static EmbedderClass<Self> = &CACHE_JOB_CLASS;
}

type CacheJobRef = Gc<EmbedderCell<CacheJob>>;

// https://w3c.github.io/ServiceWorker/#cache-interface
#[derive(Trace)]
pub(crate) struct Cache {
    // https://w3c.github.io/ServiceWorker/#dfn-relevant-request-response-list
    // NB: The id of the request response list, which the Hub holds.
    #[gc(untraced)]
    cache_id: u64,
    #[gc(untraced)]
    environment_id: Rc<str>,
}

impl Wrappable for Cache {
    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        // The Hub keeps a request response list that has lost its name for as long as a Cache object represents it.
        COLLECTED_CACHES.with_borrow_mut(|collected| {
            let Some(collected) = collected else {
                return;
            };
            if collected.is_empty() {
                CoreEventLoop::current().deferred_invoke_local(tell_the_hub_of_collected_caches);
            }
            collected.push(CollectedCache {
                environment_id: object.environment_id.clone(),
                cache_id: object.cache_id,
            });
        });
    }
}

impl Cache {
    // https://w3c.github.io/ServiceWorker/#cache-match
    pub(crate) fn r#match(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        request: RequestInfo,
        options: CacheQueryOptions,
    ) -> WebIdlResult<()> {
        Self::match_steps(cx.vm(), cx.realm(), *this, promise, request, options);
        Ok(())
    }

    fn match_steps(
        vm: &Vm,
        realm: Gc<Realm>,
        cache: Ref<Self>,
        promise: StoredPromise,
        request: RequestInfo,
        options: CacheQueryOptions,
    ) {
        // 2. Run these substeps in parallel:
        deferred_invoke(
            vm,
            (cache, realm, promise, request, options),
            |vm, (cache, realm, promise, request, options)| {
                with_temporary_execution_context_and_callbacks(realm, || {
                    // 1. Let p be the result of running the algorithm specified in matchAll(request, options) method with
                    //    request and options.
                    // 2. Wait until p settles.
                    // OPTIMIZATION: Only the first of the responses is read below, so only that one is asked for.
                    let match_all_promise = StoredPromise::create(vm, realm);
                    Self::match_all_steps(
                        vm,
                        realm,
                        cache,
                        match_all_promise,
                        Some(request),
                        options,
                        QueryKind::FirstMatch,
                    );
                    match_all_promise.react(vm, CacheMatchSettled { promise });
                });
            },
        );
    }

    // https://w3c.github.io/ServiceWorker/#cache-matchall
    pub(crate) fn match_all(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        request: Option<RequestInfo>,
        options: CacheQueryOptions,
    ) -> WebIdlResult<()> {
        Self::match_all_steps(
            cx.vm(),
            cx.realm(),
            *this,
            promise,
            request,
            options,
            QueryKind::MatchAll,
        );
        Ok(())
    }

    fn match_all_steps(
        vm: &Vm,
        realm: Gc<Realm>,
        cache: Ref<Self>,
        promise: StoredPromise,
        request: Option<RequestInfo>,
        options: CacheQueryOptions,
        query_kind: QueryKind,
    ) {
        // 1. Let r be null.
        // 2. If the optional argument request is not omitted, then:
        let inner_request = match request {
            None => None,
            // 1. If request is a Request object, then:
            Some(RequestInfo::Request(request)) => {
                // 1. Set r to request’s request.
                // 2. If r’s method is not `GET` and options.ignoreMethod is false, return a promise resolved with an
                //    empty array.
                if !method_is_get(request) && !options.ignore_method {
                    promise.resolve(vm, empty_array(vm, realm));
                    return;
                }

                Some(request)
            }
            // 2. Else if request is a string, then:
            Some(request @ RequestInfo::USVString(_)) => {
                // 1. Set r to the associated request of the result of invoking the initial value of Request as
                //    constructor with request as its argument. If this throws an exception, return a promise rejected
                //    with that exception.
                match construct_request(vm, realm, &request) {
                    Ok(inner_request) => Some(inner_request),
                    Err(exception) => {
                        promise.reject_with_exception(vm, exception);
                        return;
                    }
                }
            }
        };

        // 5. Run these substeps in parallel:
        // NB: The Hub runs the substeps.
        query(vm, cache.cache_id, promise, query_kind, inner_request, options);
    }

    // https://w3c.github.io/ServiceWorker/#cache-add
    pub(crate) fn add(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        request: RequestInfo,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();

        // 1. Let requests be an array containing only request.
        // 2. Let responseArrayPromise be the result of running the algorithm specified in addAll(requests) passing
        //    requests as the argument.
        let add_all_promise = StoredPromise::create(vm, cx.realm());
        let requests = MarkedVec::with_capacity(vm, 1);
        requests.push(request);
        Self::add_all_steps(vm, cx.realm(), *this, add_all_promise, &requests);

        // 3. Return the result of reacting to responseArrayPromise with a fulfillment handler that returns undefined.
        add_all_promise.react(vm, CacheAddSettled { promise });
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-addAll
    pub(crate) fn add_all(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        requests: MarkedVec<'_, RequestInfo>,
    ) -> WebIdlResult<()> {
        Self::add_all_steps(cx.vm(), cx.realm(), *this, promise, &requests);
        Ok(())
    }

    fn add_all_steps(
        vm: &Vm,
        realm: Gc<Realm>,
        cache: Ref<Self>,
        promise: StoredPromise,
        requests: &MarkedVec<'_, RequestInfo>,
    ) {
        // 1. Let responsePromises be an empty list.
        let response_promises = MarkedVec::new(vm);

        // 2. Let requestList be an empty list.
        // NB: The add-all state holds the list, and the responses that the fetches below report, by index.

        // 3. For each request whose type is Request in requests:
        for request in requests.values().iter() {
            if let RequestInfo::Request(request) = request {
                // 1. Let r be request’s request.
                // 2. If r’s url’s scheme is not one of "http" and "https", or r’s method is not `GET`, return a
                //    promise rejected with a TypeError.
                if !url_is_http_or_https(*request) || !method_is_get(*request) {
                    promise.reject_with_exception(
                        vm,
                        Exception::type_error("Request must be a GET request with an HTTP(S) URL"),
                    );
                    return;
                }
            }
        }

        // 4. Let fetchControllers be a list of fetch controllers.
        let add_all = ADD_ALL_CLASS.allocate(vm, |_| AddAll {
            cache,
            realm,
            promise,
            fetch_controllers: GcRefCell::new(Vec::new()),
            fetches_were_aborted: Cell::new(false),
            request_list: GcRefCell::new(Vec::with_capacity(requests.len())),
            responses: GcRefCell::new(Vec::with_capacity(requests.len())),
        });

        // 5. For each request in requests:
        for request in (0..requests.len()).filter_map(|index| requests.get(index)) {
            // 1. Let r be the associated request of the result of invoking the initial value of Request as constructor
            //    with request as its argument. If this throws an exception, return a promise rejected with that
            //    exception.
            let request_object = match construct_request(vm, realm, &request) {
                Ok(request_object) => request_object,
                Err(exception) => {
                    promise.reject_with_exception(vm, exception);
                    return;
                }
            };

            // 2. If r’s url’s scheme is not one of "http" and "https", then:
            if !url_is_http_or_https(request_object) {
                // 1. For each fetchController of fetchControllers, abort fetchController.
                add_all.abort_fetches(realm);

                // 2. Return a promise rejected with a TypeError.
                promise.reject_with_exception(vm, Exception::type_error("Request must have an HTTP(S) URL"));
                return;
            }

            // 3. If r’s client’s global object is a ServiceWorkerGlobalScope object, set request’s service-workers
            //    mode to "none".
            // NB: The client of the request of a new Request object is the relevant settings object of this.
            let inner_request = materialize(request_object.request());
            if is_service_worker_global_scope(realm.global_object()) {
                inner_request.set_service_workers_mode(ServiceWorkersMode::None);
            }

            // 4. Add r to requestList.
            // AD-HOC: r is added as it was before the fetch, matching other engines. Fetching r appends `Accept` and
            //         `Accept-Language` headers to it, which a request that is later matched against the stored one
            //         does not have.
            let index = {
                let mut request_list = add_all.request_list.borrow_mut(vm);
                request_list.push(request_object);
                add_all.responses.borrow_mut(vm).push(None);
                request_list.len() - 1
            };

            // 5. Let responsePromise be a new promise.
            let response_promise = StoredPromise::create(vm, realm);

            // 6. Run the following substeps in parallel:
            let fetch = ADD_ALL_FETCH_CLASS.allocate(vm, |_| AddAllFetch {
                add_all,
                request: inner_request,
                index,
                response_promise,
            });
            deferred_invoke(vm, fetch, |vm, fetch| {
                if fetch.add_all.fetches_were_aborted.get() {
                    return;
                }

                // * Append the result of fetching r.
                let realm = fetch.add_all.realm;
                let algorithms = FetchAlgorithms {
                    process_response: Some(ProcessResponseSteps::new(vm, AddAllResponse(fetch))),
                    body_stream_realm: Some(realm),
                    ..FetchAlgorithms::new(BodyIntent::DeliverStreamToConsumerAgent)
                };
                let settings_object = settings_object_of_realm(vm, realm);
                let fetch_controller =
                    fetching::fetch(&settings_object, &fetch.request, &algorithms, UseParallelQueue::No);
                fetch.add_all.fetch_controllers.borrow_mut(vm).push(fetch_controller);

                // Note: The cache commit is allowed when the response’s body is fully received.
            });

            // 7. Add responsePromise to responsePromises.
            response_promises.push(response_promise);
        }

        // 6. Let p be the result of getting a promise to wait for all of responsePromises.
        let raw_response_promises = MarkedVec::with_capacity(vm, response_promises.len());
        for promise in response_promises.values().iter() {
            raw_response_promises.push(promise.raw());
        }
        let wait_for_responses_promise =
            StoredPromise::from(get_promise_for_wait_for_all(vm, realm, &raw_response_promises.values()));

        // 7. Return the result of reacting to p with a fulfillment handler that, when called with argument responses,
        //    performs the following substeps:
        wait_for_responses_promise.react(vm, ResponsesSettled { add_all });
    }

    // https://w3c.github.io/ServiceWorker/#cache-put
    pub(crate) fn put(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        request: RequestInfo,
        response: Ref<Response>,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. Let innerRequest be null.
        // NB: The operation reads the request of the Request object when the batch runs, so that it has the headers
        //     that script may change while the body of the response is read.
        let inner_request = match request {
            // 2. If request is a Request object, then set innerRequest to request’s request.
            RequestInfo::Request(request) => request,
            // 3. Else:
            request @ RequestInfo::USVString(_) => {
                // 1. Let requestObj be the result of invoking Request’s constructor with request as its argument. If
                //    this throws an exception, return a promise rejected with exception.
                match construct_request(vm, realm, &request) {
                    Ok(inner_request) => inner_request,
                    Err(exception) => {
                        promise.reject_with_exception(vm, exception);
                        return Ok(());
                    }
                }
            }
        };

        // 4. If innerRequest’s url’s scheme is not one of "http" and "https", or innerRequest’s method is not `GET`,
        //    return a promise rejected with a TypeError.
        if !url_is_http_or_https(inner_request) || !method_is_get(inner_request) {
            promise.reject_with_exception(
                vm,
                Exception::type_error("Request must be a GET request with an HTTP(S) URL"),
            );
            return Ok(());
        }

        // 5. Let innerResponse be response’s response.
        let inner_response = response.record();

        // 6. If innerResponse’s status is 206, return a promise rejected with a TypeError.
        if inner_response.status == 206 {
            promise.reject_with_exception(vm, Exception::type_error("Partial responses are not supported"));
            return Ok(());
        }

        // 7. If innerResponse’s header list contains a header named `Vary`, then:
        //     1. Let fieldValues be the list containing the items corresponding to the Vary header’s field-values.
        //     2. For each fieldValue in fieldValues:
        //         1. If fieldValue matches "*", return a promise rejected with a TypeError.
        if !for_each_vary_header(&inner_response.header_list.borrow(), |field_value| field_value != b"*") {
            promise.reject_with_exception(vm, Exception::type_error("Vary '*' is not supported"));
            return Ok(());
        }

        // 8. If innerResponse’s body is disturbed or locked, return a promise rejected with a TypeError.
        if let Some(stream) = inner_response.body.as_ref().map(CppBody::stream)
            && (stream.disturbed() || is_readable_stream_locked(stream))
        {
            promise.reject_with_exception(
                vm,
                Exception::type_error("Response's body stream is disturbed or locked"),
            );
            return Ok(());
        }

        // 9. Let clonedResponse be a clone of innerResponse.
        let cloned_response = inner_response.clone_with_body(|body| body.clone_body(realm));

        // 10. Let bodyReadPromise be a promise resolved with undefined.
        // 11. If innerResponse’s body is non-null, run these substeps:
        // NB: Cloning tees the body, so this is the stream of innerResponse’s body after the clone.
        let body_read_promise = match inner_response.body.as_ref().map(CppBody::stream) {
            None => StoredPromise::create_resolved(vm, realm, world::Value::UNDEFINED),
            // 1. Let stream be innerResponse’s body’s stream.
            Some(stream) => {
                // 2. Let reader be the result of getting a reader for stream.
                let reader = ReadableStream::get_a_reader(stream, vm).must();

                // 3. Set bodyReadPromise to the result of reading all bytes from reader.
                ReadableStreamDefaultReader::read_all_bytes_deprecated(vm, reader)
            }
        };

        // Note: This ensures that innerResponse’s body is locked, and we have a full buffered copy of the body in
        //       clonedResponse. An implementation could optimize by streaming directly to disk rather than memory.

        // 12. Let operations be an empty list.
        // 13. Let operation be a cache batch operation.
        let operation = CacheBatchOperation {
            // 14. Set operation’s type to "put".
            r#type: CacheBatchOperationType::Put,
            // 15. Set operation’s request to innerRequest.
            request: inner_request,
            // 16. Set operation’s response to clonedResponse.
            // NB: The Hub caches responses of LibFetch's C++ fetch engine.
            response: Some(CppResponseView::materialize(&cloned_response)),
            options: CacheQueryOptions::default(),
        };

        // 17. Append operation to operations.
        let job = CACHE_JOB_CLASS.allocate(vm, |_| CacheJob {
            cache: *this,
            realm,
            promise,
            operations: GcRefCell::new(vec![operation]),
        });

        // 19. Return the result of the fulfillment of bodyReadPromise:
        body_read_promise.react(vm, BodyReadSettled { job });
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-delete
    pub(crate) fn delete(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        request: RequestInfo,
        options: CacheQueryOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. Let r be null.
        let inner_request = match request {
            // 2. If request is a Request object, then:
            RequestInfo::Request(request) => {
                // 1. Set r to request’s request.
                // 2. If r’s method is not `GET` and options.ignoreMethod is false, return a promise resolved with
                //    false.
                if !method_is_get(request) && !options.ignore_method {
                    promise.resolve(vm, Value::from_bool(false));
                    return Ok(());
                }

                request
            }
            // 3. Else if request is a string, then:
            request @ RequestInfo::USVString(_) => {
                // 1. Set r to the associated request of the result of invoking the initial value of Request as
                //    constructor with request as its argument. If this throws an exception, return a promise rejected
                //    with that exception.
                match construct_request(vm, realm, &request) {
                    Ok(inner_request) => inner_request,
                    Err(exception) => {
                        promise.reject_with_exception(vm, exception);
                        return Ok(());
                    }
                }
            }
        };

        // 4. Let operations be an empty list.
        // 5. Let operation be a cache batch operation.
        let operation = CacheBatchOperation {
            // 6. Set operation’s type to "delete".
            r#type: CacheBatchOperationType::Delete,
            // 7. Set operation’s request to r.
            request: inner_request,
            response: None,
            // 8. Set operation’s options to options.
            options,
        };

        // 9. Append operation to operations.
        let job = CACHE_JOB_CLASS.allocate(vm, |_| CacheJob {
            cache: *this,
            realm,
            promise,
            operations: GcRefCell::new(vec![operation]),
        });

        // 12. Run the following substeps in parallel:
        run_cache_job(vm, job, CacheJobResult::RemovedAnyItems);
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-keys
    pub(crate) fn keys(
        &self,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        request: Option<RequestInfo>,
        options: CacheQueryOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let realm = cx.realm();

        // 1. Let r be null.
        // 2. If the optional argument request is not omitted, then:
        let inner_request = match request {
            None => None,
            // 1. If request is a Request object, then:
            Some(RequestInfo::Request(request)) => {
                // 1. Set r to request’s request.
                // 2. If r’s method is not `GET` and options.ignoreMethod is false, return a promise resolved with an
                //    empty array.
                if !method_is_get(request) && !options.ignore_method {
                    promise.resolve(vm, empty_array(vm, realm));
                    return Ok(());
                }

                Some(request)
            }
            // 2. Else if request is a string, then:
            Some(request @ RequestInfo::USVString(_)) => {
                // 1. Set r to the associated request of the result of invoking the initial value of Request as
                //    constructor with request as its argument. If this throws an exception, return a promise rejected
                //    with that exception.
                match construct_request(vm, realm, &request) {
                    Ok(inner_request) => Some(inner_request),
                    Err(exception) => {
                        promise.reject_with_exception(vm, exception);
                        return Ok(());
                    }
                }
            }
        };

        // 5. Run these substeps in parallel:
        // NB: The Hub runs the substeps.
        query(vm, self.cache_id, promise, QueryKind::Keys, inner_request, options);
        Ok(())
    }
}

/// Asks the Hub for the items of the request response list that match the request, or for all of them.
fn query(
    vm: &Vm,
    cache_id: u64,
    promise: StoredPromise,
    query_kind: QueryKind,
    request: Option<Ref<Request>>,
    options: CacheQueryOptions,
) {
    let kind = match query_kind {
        QueryKind::Keys => ServiceWorkerRequestKind::CacheKeys,
        QueryKind::MatchAll | QueryKind::FirstMatch => ServiceWorkerRequestKind::CacheMatchAll,
    };
    let request = match request.map(|request| describe_request(&materialize(request.request()))) {
        Some(None) => return reject_with_error(vm, promise, CacheStorageError::InvalidStateError),
        request => request.flatten(),
    };
    perform(
        vm,
        promise,
        kind,
        CacheStorageOperation::Query(CacheQueryRequest {
            cache: cache_id,
            kind: query_kind,
            request,
            options: options.into(),
        }),
    );
}

/// Asks the Hub, which holds the caches, to run the steps of a method that work on them.
pub(super) fn perform(
    vm: &Vm,
    promise: StoredPromise,
    kind: ServiceWorkerRequestKind,
    operation: CacheStorageOperation,
) {
    let request = RequestToAnswer::new(vm, promise, kind);
    let settings_object = settings_object_of_realm(vm, promise.realm());
    request_from_page_or_worker!(
        settings_object.page_client(),
        DidRequestCacheStorageOperation {
            environment_id: settings_object.id().into(),
            request: CacheStorageRequest { operation },
        },
        move |response| {
            if let Some((vm, request)) = request.answered() {
                let result = response.map_or(
                    CacheStorageResult::Error(CacheStorageError::InvalidStateError),
                    |response| response.result,
                );
                cache_operation_finished(vm, request, result);
            }
        }
    );
}

/// What a cache job resolves its promise with when Batch Cache Operations does not throw.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CacheJobResult {
    Undefined,
    RemovedAnyItems,
}

/// Has the Hub run Batch Cache Operations with the operations of the cache job, and settles the job's promise
/// with the result.
fn run_cache_job(vm: &Vm, job: CacheJobRef, result: CacheJobResult) {
    // 1. Let errorData be null.
    // 2. Invoke Batch Cache Operations with operations. If this throws an exception, set errorData to the exception.
    // 3. Queue a task, on cacheJobPromise's relevant settings object's responsible event loop using the DOM
    //    manipulation task source, to perform the following substeps:
    //    1. If errorData is null, resolve cacheJobPromise with undefined.
    //    2. Else, reject cacheJobPromise with a new exception with errorData, in realm.
    // NB: The Hub runs these steps.
    let kind = match result {
        CacheJobResult::Undefined => ServiceWorkerRequestKind::CachePut,
        CacheJobResult::RemovedAnyItems => ServiceWorkerRequestKind::CacheDelete,
    };
    let operations = job.operations.borrow();
    let batch = CACHE_BATCH_CLASS.allocate(vm, |_| CacheBatch {
        job,
        kind,
        requests: operations
            .iter()
            .map(|operation| materialize(operation.request.request()))
            .collect(),
        bodies: RefCell::new(vec![None; operations.len()]),
        bodies_to_read: Cell::new(0),
    });

    // https://w3c.github.io/ServiceWorker/#cache-put
    // 11.3. Set bodyReadPromise to the result of reading all bytes from reader.
    // NB: The Hub holds the bytes of a cached response's body, so the body is read to its end here. An opaque filtered
    //     response has no body, and the body of its internal response is cached.
    for (index, operation) in operations.iter().enumerate() {
        let response = operation.response.as_ref();
        if let Some(body) = response.and_then(|response| response.unsafe_response().body()) {
            batch.bodies_to_read.set(batch.bodies_to_read.get() + 1);
            fully_read(vm, job.realm, &body, CacheBatchBody { batch, index }, job.realm);
        }
    }
    if batch.bodies_to_read.get() == 0 {
        batch.send(vm);
    }
}

/// The operations of a cache job, whose response bodies are read before the Hub gets them.
#[derive(Trace)]
struct CacheBatch {
    /// NB: The Cache object of the job is collected no earlier than the Hub has the batch.
    job: CacheJobRef,
    #[gc(untraced)]
    kind: ServiceWorkerRequestKind,
    /// The request of each operation, as it was when the batch ran.
    #[gc(untraced)]
    requests: Vec<CppRequest>,
    /// The bytes of the body of each operation's response, once they are read.
    #[gc(untraced)]
    bodies: RefCell<Vec<Option<Vec<u8>>>>,
    #[gc(untraced)]
    bodies_to_read: Cell<usize>,
}

static CACHE_BATCH_CLASS: EmbedderClass<CacheBatch> = EmbedderClass::new("CacheBatch");

impl EmbedderValue for CacheBatch {
    const CLASS: &'static EmbedderClass<Self> = &CACHE_BATCH_CLASS;
}

impl CacheBatch {
    fn send(&self, vm: &Vm) {
        let job = self.job;
        // NB: A message cannot hold a longer body.
        if self
            .bodies
            .borrow()
            .iter()
            .flatten()
            .any(|body| body.len() > MAX_MESSAGE_PAYLOAD_SIZE)
        {
            return reject_with_error(vm, job.promise, CacheStorageError::InvalidStateError);
        }
        let operations = job.operations.borrow();
        let descriptors: Option<Vec<_>> = operations
            .iter()
            .zip(&self.requests)
            .zip(self.bodies.take())
            .map(|((operation, request), body)| {
                Some(CacheBatchOperationDescriptor {
                    r#type: operation.r#type,
                    request: describe_request(request)?,
                    response: match &operation.response {
                        Some(response) => Some(describe_response(response, body)?),
                        None => None,
                    },
                    options: operation.options.into(),
                })
            })
            .collect();
        drop(operations);
        let Some(operations) = descriptors else {
            return reject_with_error(vm, job.promise, CacheStorageError::QuotaExceededError);
        };
        perform(
            vm,
            job.promise,
            self.kind,
            CacheStorageOperation::Batch(CacheBatchRequest {
                cache: job.cache.cache_id,
                operations,
            }),
        );
    }
}

/// The processBody and the processBodyError of the body of the response of an operation of a batch.
#[derive(Trace)]
struct CacheBatchBody {
    batch: Gc<EmbedderCell<CacheBatch>>,
    #[gc(untraced)]
    index: usize,
}

impl ProcessBody for CacheBatchBody {
    fn process_body(&self, vm: &Vm, bytes: Vec<u8>) {
        let batch = self.batch;
        batch.bodies.borrow_mut()[self.index] = Some(bytes);
        batch.bodies_to_read.set(batch.bodies_to_read.get() - 1);
        if batch.bodies_to_read.get() == 0 {
            batch.send(vm);
        }
    }

    fn process_body_error(&self, vm: &Vm, _: Value) {
        // NB: The Hub does not get the batch then, as this body is never read.
        let job = self.batch.job;
        with_temporary_execution_context_and_callbacks(job.realm, || {
            job.promise
                .reject_with_exception(vm, Exception::type_error("The body of the response could not be read"));
        });
    }
}

/// The state of an addAll() call.
#[derive(Trace)]
struct AddAll {
    cache: Ref<Cache>,
    realm: Gc<Realm>,
    promise: StoredPromise,
    fetch_controllers: GcRefCell<Vec<CppFetchController>>,
    #[gc(untraced)]
    fetches_were_aborted: Cell<bool>,
    request_list: GcRefCell<Vec<Ref<Request>>>,
    /// The response that each fetch of requestList hands to processResponse, by index.
    responses: GcRefCell<Vec<Option<CppResponseView>>>,
}

static ADD_ALL_CLASS: EmbedderClass<AddAll> = EmbedderClass::new("CacheAddAll");

impl EmbedderValue for AddAll {
    const CLASS: &'static EmbedderClass<Self> = &ADD_ALL_CLASS;
}

impl AddAll {
    fn abort_fetches(&self, realm: Gc<Realm>) {
        self.fetches_were_aborted.set(true);
        for index in 0.. {
            let fetch_controller = self.fetch_controllers.borrow().get(index).cloned();
            let Some(fetch_controller) = fetch_controller else {
                break;
            };
            fetch_controller.abort(realm);
        }
    }
}

/// One fetch of an addAll() call.
#[derive(Trace)]
struct AddAllFetch {
    add_all: Gc<EmbedderCell<AddAll>>,
    #[gc(untraced)]
    request: CppRequest,
    #[gc(untraced)]
    index: usize,
    response_promise: StoredPromise,
}

static ADD_ALL_FETCH_CLASS: EmbedderClass<AddAllFetch> = EmbedderClass::new("CacheAddAllFetch");

impl EmbedderValue for AddAllFetch {
    const CLASS: &'static EmbedderClass<Self> = &ADD_ALL_FETCH_CLASS;
}

#[derive(Trace)]
struct AddAllResponse(Gc<EmbedderCell<AddAllFetch>>);

impl ProcessResponse for AddAllResponse {
    fn process_response(&self, vm: &Vm, response: &CppResponseView) {
        process_response(vm, self.0, response);
    }
}

/// processResponse of a fetch of addAll(), https://w3c.github.io/ServiceWorker/#cache-addAll
fn process_response(vm: &Vm, fetch: Gc<EmbedderCell<AddAllFetch>>, response: &CppResponseView) {
    let add_all = fetch.add_all;
    let realm = add_all.realm;
    let response_promise = fetch.response_promise;

    // * To processResponse for response, run these substeps:
    with_temporary_execution_context_and_callbacks(realm, || {
        // 1. If response’s type is "error", or response’s status is not an ok status or is 206, reject responsePromise
        //    with a TypeError.
        let record = response.describe();
        let status = record.status;
        if record.is_network_error() || !(200..=299).contains(&status) || status == 206 {
            response_promise.reject_with_exception(vm, Exception::type_error("Fetch request failed"));
            return;
        }

        // 2. Else if response’s header list contains a header named `Vary`, then:
        //     1. Let fieldValues be the list containing the elements corresponding to the field-values of the Vary
        //        header.
        //     2. For each fieldValue of fieldValues:
        //         1. If fieldValue matches "*", then:
        if !for_each_vary_header(&record.header_list.borrow(), |field_value| field_value != b"*") {
            // 1. Reject responsePromise with a TypeError.
            response_promise.reject_with_exception(vm, Exception::type_error("Vary '*' is not supported"));

            // 2. For each fetchController of fetchControllers, abort fetchController.
            add_all.abort_fetches(realm);

            // 3. Abort these steps.
            return;
        }

        // * To processResponseEndOfBody for response, run these substeps:
        // AD-HOC: These substeps run in processResponse. processResponseEndOfBody does not run before the response's
        //         body is read, which the batch of the next steps does.
        // FIXME: Reject responsePromise with an "AbortError" DOMException for a body that an abort ends.

        // 1. If response’s aborted flag is set, reject responsePromise with an "AbortError" DOMException and abort
        //    these steps.
        if record.aborted {
            response_promise.reject_with_exception(vm, Exception::dom("AbortError", "Fetch request was aborted"));
            return;
        }

        // 2. Resolve responsePromise with response.
        // NB: The response goes to the addAll() state, by the index of its request, and the promise is resolved
        //     with undefined.
        if let Some(slot) = add_all.responses.borrow_mut(vm).get_mut(fetch.index) {
            *slot = Some(response.clone());
        }
        response_promise.resolve(vm, world::Value::UNDEFINED);
    });
}

/// Rejects the promise with what the steps of a method threw.
pub(super) fn reject_with_error(vm: &Vm, promise: StoredPromise, error: CacheStorageError) {
    let exception = match error {
        CacheStorageError::TypeError => Exception::type_error("The cache operation failed"),
        CacheStorageError::InvalidStateError => Exception::dom(
            "InvalidStateError",
            "The cache operation adds a request that an earlier operation added",
        ),
        CacheStorageError::SecurityError => {
            Exception::dom("SecurityError", "Cache storage is not available to this context")
        }
        CacheStorageError::QuotaExceededError => Exception::Thrown(Throw::new(Value::from_object(
            quota_exceeded_error::create(promise.realm(), Utf16String::from_utf8("The cache could not be stored")),
        ))),
    };
    with_temporary_execution_context_and_callbacks(promise.realm(), || {
        promise.reject_with_exception(vm, exception);
    });
}

/// The Hub ran the steps for the request.
fn cache_operation_finished(vm: &Vm, request: PendingRequestRef, result: CacheStorageResult) {
    let promise = request.promise;
    let realm = promise.realm();
    let names = match result {
        CacheStorageResult::Error(error) => return reject_with_error(vm, promise, error),
        CacheStorageResult::Items(items) => return resolve_with_items(vm, request, items.items),
        CacheStorageResult::Boolean(boolean) => {
            let value = if request.kind() == ServiceWorkerRequestKind::CachePut {
                Value::UNDEFINED
            } else {
                Value::from_bool(boolean)
            };
            with_temporary_execution_context_and_callbacks(realm, || promise.resolve(vm, value));
            return;
        }
        CacheStorageResult::OpenedCache(opened) => {
            with_temporary_execution_context_and_callbacks(realm, || {
                // https://w3c.github.io/ServiceWorker/#cache-storage-open
                // 2.4. Resolve promise with a new Cache object that represents cache.
                let environment_id = settings_object_of_realm(vm, realm).id().into();
                let cache_object = allocate(vm, |_| Cache {
                    environment_id,
                    cache_id: opened.cache,
                });
                with_call_context(vm, realm, |cx| {
                    promise.resolve(vm, Value::from_object(wrap(cx, cache_object)));
                });
            });
            return;
        }
        CacheStorageResult::Names(names) => names.names,
    };

    with_temporary_execution_context_and_callbacks(realm, || {
        // https://w3c.github.io/ServiceWorker/#cache-storage-keys
        // 2.2. Resolve promise with cacheKeys.
        let values = MarkedVec::with_capacity(vm, names.len());
        for name in names {
            values.push(Value::from_utf16_string(vm, name.into()));
        }
        let array = Array::create_from_list(vm, realm, &values);
        promise.resolve(vm, Value::from_object(array.upcast::<Object>()));
    });
}

/// The steps that the Hub ran for the request gave items of a request response list.
fn resolve_with_items(vm: &Vm, request: PendingRequestRef, items: Vec<CachedRequestResponse>) {
    let promise = request.promise;
    let realm = promise.realm();
    let settings_object = settings_object_of_realm(vm, realm);
    let mut requests = Vec::with_capacity(items.len());
    let responses = MarkedVec::with_capacity(vm, items.len());
    with_temporary_execution_context_and_callbacks(realm, || {
        for (request, response) in items
            .into_iter()
            .filter_map(|item| request_and_response_of_item(&settings_object, item))
        {
            requests.push(request);
            responses.push(response);
        }
    });
    let responses = responses.values();

    // https://w3c.github.io/ServiceWorker/#cache-matchall
    // 5.4. For each response of responses:
    if request.kind() != ServiceWorkerRequestKind::CacheKeys {
        // 5.4.1. If response's type is "opaque" and cross-origin resource policy check with promise's relevant settings
        //        object's origin, promise's relevant settings object, "", and response's internal response returns
        //        blocked, then reject promise with a TypeError and abort these steps.
        let is_blocked = responses.iter().any(|response| {
            response.describe_without_body().r#type == ResponseType::Opaque
                && response
                    .unsafe_response()
                    .is_blocked_by_cross_origin_resource_policy(&settings_object)
        });
        if is_blocked {
            with_temporary_execution_context_and_callbacks(realm, || {
                promise.reject_with_exception(
                    vm,
                    Exception::type_error("Response was blocked by Cross-Origin-Resource-Policy"),
                );
            });
            return;
        }
    }

    with_temporary_execution_context_and_callbacks(realm, || match request.kind() {
        // https://w3c.github.io/ServiceWorker/#cache-keys
        // 5.4. Queue a task, on promise's relevant settings object's responsible event loop using the DOM manipulation
        //      task source, to perform the following steps:
        ServiceWorkerRequestKind::CacheKeys => resolve_cache_request_list(vm, realm, promise, &requests),
        ServiceWorkerRequestKind::CacheStorageMatch => match responses.first() {
            Some(response) => {
                with_call_context(vm, realm, |cx| {
                    let response_object = Response::create(vm, response.clone(), Guard::Immutable);
                    promise.resolve(vm, Value::from_object(wrap(cx, response_object)));
                });
            }
            None => promise.resolve(vm, world::Value::UNDEFINED),
        },
        // https://w3c.github.io/ServiceWorker/#cache-matchall
        // 5.5. Queue a task, on promise's relevant settings object's responsible event loop using the DOM manipulation
        //      task source, to perform the following steps:
        _ => resolve_cache_response_list(vm, realm, promise, &responses),
    });
}

/// When the promise of matchAll() settles in match(), https://w3c.github.io/ServiceWorker/#cache-match
#[derive(Clone, Copy, Trace)]
struct CacheMatchSettled {
    promise: StoredPromise,
}

impl PromiseSteps for CacheMatchSettled {
    // 4. Else if p resolves with an array, responses, then:
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, value: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { promise } = self;
        let vm = cx.vm();
        let responses = value.raw().as_object();

        // 1. If responses is an empty array, then:
        if responses.indexed_array_like_size() == 0 {
            // 1. Resolve promise with undefined.
            promise.resolve(vm, world::Value::UNDEFINED);
        }
        // 2. Else:
        else {
            // 1. Resolve promise with the first element of responses.
            let first_element = responses.get(vm, &PropertyKey::from(0u32))?;
            promise.resolve(vm, first_element);
        }

        Ok(world::Value::UNDEFINED)
    }

    // 3. If p rejects with an exception, then:
    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, exception: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { promise } = self;
        // 1. Reject promise with that exception.
        promise.reject(cx.vm(), exception);
        Ok(world::Value::UNDEFINED)
    }
}

/// When the promise of addAll() settles in add(), https://w3c.github.io/ServiceWorker/#cache-add
#[derive(Clone, Copy, Trace)]
struct CacheAddSettled {
    promise: StoredPromise,
}

impl PromiseSteps for CacheAddSettled {
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { promise } = self;
        promise.resolve(cx.vm(), world::Value::UNDEFINED);
        Ok(world::Value::UNDEFINED)
    }

    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { promise } = self;
        promise.reject(cx.vm(), reason);
        Ok(world::Value::UNDEFINED)
    }
}

/// When all response promises have settled in addAll(), https://w3c.github.io/ServiceWorker/#cache-addAll
#[derive(Clone, Copy, Trace)]
struct ResponsesSettled {
    add_all: Gc<EmbedderCell<AddAll>>,
}

impl PromiseSteps for ResponsesSettled {
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { add_all } = self;
        let vm = cx.vm();
        let realm = add_all.realm;

        // 1. Let operations be an empty list.
        let job = CACHE_JOB_CLASS.allocate(vm, |_| CacheJob {
            cache: add_all.cache,
            realm,
            promise: add_all.promise,
            operations: GcRefCell::new(Vec::new()),
        });
        {
            let request_list = add_all.request_list.borrow();
            let responses = add_all.responses.borrow();
            let mut operations = job.operations.borrow_mut(vm);

            // 2. Let index be zero.
            // 3. For each response in responses:
            for (request, response) in request_list.iter().zip(responses.iter()) {
                let Some(response) = response else {
                    continue;
                };

                // 1. Let operation be a cache batch operation.
                operations.push(CacheBatchOperation {
                    // 2. Set operation’s type to "put".
                    r#type: CacheBatchOperationType::Put,
                    // 3. Set operation’s request to requestList[index].
                    request: *request,
                    // 4. Set operation’s response to response.
                    response: Some(response.clone()),
                    options: CacheQueryOptions::default(),
                });

                // 5. Append operation to operations.
                // 6. Increment index by one.
            }
        }

        // 5. Let cacheJobPromise be a new promise.
        // 6. Run the following substeps in parallel:
        run_cache_job(vm, job, CacheJobResult::Undefined);

        Ok(world::Value::UNDEFINED)
    }

    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { add_all } = self;
        add_all.promise.reject(cx.vm(), reason);
        Ok(world::Value::UNDEFINED)
    }
}

/// When bodyReadPromise settles in put(), https://w3c.github.io/ServiceWorker/#cache-put
#[derive(Clone, Copy, Trace)]
struct BodyReadSettled {
    job: CacheJobRef,
}

impl PromiseSteps for BodyReadSettled {
    fn fulfilled<'p>(self, cx: &BrandedCallContext<'p>, _: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { job } = self;
        // 2. Return cacheJobPromise and run these steps in parallel:
        run_cache_job(cx.vm(), job, CacheJobResult::Undefined);
        Ok(world::Value::UNDEFINED)
    }

    fn rejected<'p>(self, cx: &BrandedCallContext<'p>, reason: world::Value<'p>) -> WebIdlResult<world::Value<'p>> {
        let Self { job } = self;
        job.promise.reject(cx.vm(), reason);
        Ok(world::Value::UNDEFINED)
    }
}
