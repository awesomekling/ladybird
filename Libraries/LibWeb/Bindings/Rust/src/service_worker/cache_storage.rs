/*
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CacheStorage, https://w3c.github.io/ServiceWorker/#cachestorage-interface

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use super::cache::{CacheQueryOptions, construct_request, describe_request, perform, reject_with_error};
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredPromise;
use crate::fetch::infrastructure::http::requests::materialize;
use crate::fetch::request::RequestInfo;
use crate::ipc_types::{
    Web_ServiceWorker_CacheStorageError as CacheStorageError,
    Web_ServiceWorker_CacheStorageMatchRequest as CacheStorageMatchRequest,
    Web_ServiceWorker_CacheStorageNameOperation as NameOperation,
    Web_ServiceWorker_CacheStorageNameRequest as CacheStorageNameRequest,
    Web_ServiceWorker_CacheStorageOperation as CacheStorageOperation,
};
use crate::service_worker::service_worker_container::ServiceWorkerRequestKind;

// https://w3c.github.io/ServiceWorker/#dictdef-multicachequeryoptions
#[derive(Clone, Trace)]
pub(crate) struct MultiCacheQueryOptions {
    pub(crate) parent: CacheQueryOptions,
    pub(crate) cache_name: Option<Utf16String>,
}

// https://w3c.github.io/ServiceWorker/#cachestorage-interface
// https://w3c.github.io/ServiceWorker/#relevant-name-to-cache-map
// The relevant name to cache map for a CacheStorage object is the name to cache map associated with the result of
// running obtain a local storage bottle map with the object's relevant settings object and "caches".
// NB: The Hub holds the name to cache maps and runs the steps of the methods that work on them.
#[derive(Trace)]
pub(crate) struct CacheStorage {}

impl Wrappable for CacheStorage {}

impl CacheStorage {
    pub(crate) fn create(vm: &Vm) -> Ref<Self> {
        allocate(vm, |_| CacheStorage {})
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-match
    pub(crate) fn r#match(
        _: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        request: RequestInfo,
        options: MultiCacheQueryOptions,
    ) -> WebIdlResult<()> {
        let vm = cx.vm();
        let realm = cx.realm();

        // AD-HOC: The request is converted before it is known that a cache will be looked in, matching other engines.
        //         A request that cannot be converted rejects the promise where the steps look in no cache.
        // https://w3c.github.io/ServiceWorker/#cache-matchall
        // 1. Let r be null.
        // 2. If the optional argument request is not omitted, then:
        let inner_request = match request {
            // 1. If request is a Request object, then:
            //    1. Set r to request's request.
            //    2. If r's method is not `GET` and options.ignoreMethod is false, return a promise resolved with an
            //       empty array.
            // NB: The Hub finds no response for such a request.
            RequestInfo::Request(request) => request,
            // 2. Else if request is a string, then:
            //    1. Set r to the associated request of the result of invoking the initial value of Request as
            //       constructor with request as its argument. If this throws an exception, return a promise rejected
            //       with that exception.
            request @ RequestInfo::USVString(_) => match construct_request(vm, realm, &request) {
                Ok(inner_request) => inner_request,
                Err(exception) => {
                    promise.reject_with_exception(vm, exception);
                    return Ok(());
                }
            },
        };

        // 1. If options["cacheName"] exists, then:
        //    1. Return a new promise promise and run the following substeps in parallel:
        //       1. For each cacheName → cache of the relevant name to cache map:
        //          1. If options["cacheName"] matches cacheName, then:
        //             1. Resolve promise with the result of running the algorithm specified in match(request,
        //                options) method of Cache interface with request and options (providing cache as
        //                thisArgument to the [[Call]] internal method of match(request, options).)
        //             2. Abort these steps.
        //       2. Resolve promise with undefined.
        // 2. Else:
        //    1. Let promise be a promise resolved with undefined.
        //    2. For each cacheName → cache of the relevant name to cache map:
        //       1. Set promise to the result of reacting to itself with a fulfillment handler that, when called with
        //          argument response, performs the following substeps:
        //          1. If response is not undefined, return response.
        //          2. Return the result of running the algorithm specified in match(request, options) method of
        //             Cache interface with request and options as the arguments (providing cache as thisArgument to
        //             the [[Call]] internal method of match(request, options).)
        //    3. Return promise.
        let Some(request) = describe_request(&materialize(inner_request.request())) else {
            reject_with_error(vm, promise, CacheStorageError::InvalidStateError);
            return Ok(());
        };
        perform(
            vm,
            promise,
            ServiceWorkerRequestKind::CacheStorageMatch,
            CacheStorageOperation::Match(CacheStorageMatchRequest {
                request,
                options: options.parent.into(),
                cache_name: options.cache_name.as_ref().map(Into::into),
            }),
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-has
    pub(crate) fn has(
        _: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        // 1. Let promise be a new promise.
        // 2. Run the following substeps in parallel:
        //    1. For each key → value of the relevant name to cache map:
        //       1. If cacheName matches key, resolve promise with true and abort these steps.
        //    2. Resolve promise with false.
        // 3. Return promise.
        perform_name_operation(
            cx.vm(),
            promise,
            ServiceWorkerRequestKind::CacheStorageHas,
            NameOperation::Has,
            &cache_name,
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-open
    pub(crate) fn open(
        _: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        // 1. Let promise be a new promise.
        // 2. Run the following substeps in parallel:
        //    1. For each key → value of the relevant name to cache map:
        //       1. If cacheName matches key, then:
        //          1. Resolve promise with a new Cache object that represents value.
        //          2. Abort these steps.
        //    2. Let cache be a new request response list.
        //    3. Set the relevant name to cache map[cacheName] to cache. If this cache write operation failed due to
        //       exceeding the granted quota limit, reject promise with a QuotaExceededError and abort
        //       these steps.
        //    4. Resolve promise with a new Cache object that represents cache.
        // 3. Return promise.
        perform_name_operation(
            cx.vm(),
            promise,
            ServiceWorkerRequestKind::CacheStorageOpen,
            NameOperation::Open,
            &cache_name,
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-delete
    pub(crate) fn delete(
        _: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
        promise: StoredPromise,
        cache_name: Utf16String,
    ) -> WebIdlResult<()> {
        // 1. Let promise be the result of running the algorithm specified in has(cacheName) method with cacheName.
        // 2. Return the result of reacting to promise with a fulfillment handler that, when called with argument
        //    cacheExists, performs the following substeps:
        //    1. If cacheExists is false, then:
        //       1. Return false.
        //    2. Let cacheJobPromise be a new promise.
        //    3. Run the following substeps in parallel:
        //       1. Remove the relevant name to cache map[cacheName].
        //       2. Resolve cacheJobPromise with true.
        //    4. Return cacheJobPromise.
        perform_name_operation(
            cx.vm(),
            promise,
            ServiceWorkerRequestKind::CacheStorageDelete,
            NameOperation::Delete,
            &cache_name,
        );
        Ok(())
    }

    // https://w3c.github.io/ServiceWorker/#cache-storage-keys
    pub(crate) fn keys(_: &Ref<Self>, cx: &BrandedCallContext<'_>, promise: StoredPromise) -> WebIdlResult<()> {
        // 1. Let promise be a new promise.
        // 2. Run the following substeps in parallel:
        //    1. Let cacheKeys be the result of getting the keys of the relevant name to cache map.
        //    2. Resolve promise with cacheKeys.
        // 3. Return promise.
        perform_name_operation(
            cx.vm(),
            promise,
            ServiceWorkerRequestKind::CacheStorageKeys,
            NameOperation::Keys,
            &Utf16String::default(),
        );
        Ok(())
    }
}

fn perform_name_operation(
    vm: &Vm,
    promise: StoredPromise,
    kind: ServiceWorkerRequestKind,
    operation: NameOperation,
    cache_name: &Utf16String,
) {
    let cache_name = cache_name.into();
    perform(
        vm,
        promise,
        kind,
        CacheStorageOperation::Name(CacheStorageNameRequest { operation, cache_name }),
    );
}
