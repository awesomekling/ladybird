/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WindowClient, https://w3c.github.io/ServiceWorker/#windowclient

use libipc_rust::url::Url as WireUrl;
use libjs_rust::api::{EmbedderCell, EmbedderClass, EmbedderValue, Gc, Realm, Trace, Value, Vm};
use liburl_rust::url::Url;

use crate::bindings::conversions::{FrozenArray, UsvString, WorldArrays};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::interface::{
    Ref, Wrappable, allocate, inherits, with_temporary_execution_context_and_callbacks, wrap,
};
use crate::bindings::promise::{TaskSource, queue_a_global_task};
use crate::bindings::world::with_call_context;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::document::DocumentVisibilityState;
use crate::ipc_types::web_worker_client::messages::DidRequestServiceWorkerClientNavigation;
use crate::service_worker::ServiceWorkerJobError;
use crate::service_worker::client::{Client, ServiceWorkerClientSnapshot};
use crate::service_worker::service_worker_container::{
    PendingRequestRef, RequestToAnswer, ServiceWorkerRequestKind, parse_with_base, service_worker_client,
};

// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#matches-about:blank
fn matches_about_blank(url: &Url) -> bool {
    // A URL matches about:blank if its scheme is "about", its path contains a single string "blank", its username and
    // password are the empty string, and its host is null.
    url.scheme() == "about"
        && url.serialize_path() == "blank"
        && url.username().is_empty()
        && url.password().is_empty()
        && url.serialized_host().is_none()
}

// https://w3c.github.io/ServiceWorker/#windowclient
#[derive(Trace)]
#[repr(C)]
pub(crate) struct WindowClient {
    client: Client,

    // A WindowClient object has an associated visibility state, which is one of visibilityState attribute value.
    #[gc(untraced)]
    visibility_state: DocumentVisibilityState,

    // A WindowClient object has an associated focus state, which is either true or false (initially false).
    #[gc(untraced)]
    focus_state: bool,

    // A WindowClient object has an associated ancestor origins array.
    #[gc(untraced)]
    ancestor_origins: Vec<UsvString>,
    ancestor_origins_arrays: WorldArrays,
}

impl Wrappable for WindowClient {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        self.client.relevant_realm()
    }
}

inherits!(WindowClient, Client, client);

impl WindowClient {
    // https://w3c.github.io/ServiceWorker/#create-windowclient-algorithm
    pub(crate) fn create(vm: &Vm, realm: Gc<Realm>, client: &ServiceWorkerClientSnapshot) -> Ref<Self> {
        // 1. Let windowClient be a new WindowClient object.
        // 2. Set windowClient's service worker client to client.
        // 3. Set windowClient's frame type to frameType.
        // 4. Set windowClient's visibility state to visibilityState.
        // 5. Set windowClient's focus state to focusState.
        // 6. Set windowClient's ancestor origins array to a frozen array created from ancestorOriginsList.
        // 7. Return windowClient.
        allocate(vm, |_| Self {
            client: Client::new(realm, client, client.frame_type),
            visibility_state: client.visibility_state,
            focus_state: client.focused,
            ancestor_origins: client
                .ancestor_origins
                .iter()
                .map(|origin| UsvString::from_utf16_string(&origin.clone().into()))
                .collect(),
            ancestor_origins_arrays: WorldArrays::default(),
        })
    }

    // https://w3c.github.io/ServiceWorker/#client-visibilitystate
    pub(crate) fn visibility_state(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<DocumentVisibilityState> {
        // The visibilityState getter steps are to return this's visibility state.
        Ok(self.visibility_state)
    }

    // https://w3c.github.io/ServiceWorker/#client-focused
    pub(crate) fn focused(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        // The focused getter steps are to return this's focus state.
        Ok(self.focus_state)
    }

    // https://w3c.github.io/ServiceWorker/#client-ancestororigins
    pub(crate) fn ancestor_origins(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        self.ancestor_origins_arrays.get_or_create(cx, || {
            // The ancestorOrigins getter steps are to return this's associated ancestor origins array.
            FrozenArray::from_values(cx, self.ancestor_origins.clone())
        })
    }

    // https://w3c.github.io/ServiceWorker/#client-navigate
    pub(crate) fn navigate<'w>(
        &self,
        cx: &mut BrandedCallContext<'w>,
        url: UsvString,
    ) -> WebIdlResult<world::Promise<'w>> {
        let vm = cx.vm();
        let realm = self.client.realm();

        // 1. Let url be the result of parsing url with this's relevant settings object's API base URL.
        let url = parse_with_base(&url, &service_worker_client(realm).api_base_url);

        // 2. If url is failure, return a promise rejected with a TypeError.
        let Some(url) = url else {
            return Ok(StoredPromise::create_rejected_with_exception(
                vm,
                realm,
                Exception::type_error("The URL is not valid"),
            )
            .load(cx));
        };

        // 3. If url is about:blank, return a promise rejected with a TypeError.
        if matches_about_blank(&url) {
            return Ok(StoredPromise::create_rejected_with_exception(
                vm,
                realm,
                Exception::type_error("A window client cannot be navigated to about:blank"),
            )
            .load(cx));
        }

        // 4. If this's associated service worker client's active service worker is not this's relevant global object's
        //    service worker, return a promise rejected with a TypeError.
        // NB: The Hub rejects the promise.

        // 5. Let serviceWorkerEventLoop be the current global object's event loop.
        // 6. Let promise be a new promise.
        let promise = StoredPromise::create(vm, realm);
        let request = RequestToAnswer::new(vm, promise, ServiceWorkerRequestKind::ClientNavigate);

        // 7. Queue a task to run the following steps on this's associated service worker client's responsible event
        //    loop using the user interaction task source:
        // NB: The client's process runs the steps, and service_worker_client_navigated() settles the promise.
        let message = DidRequestServiceWorkerClientNavigation {
            client_id: self.client.id_string().into(),
            url: WireUrl::from_serialization(url.as_str()),
        };
        let client = settings_object_of_realm(vm, realm).page_client();
        client.request_from_browser_as_worker(message, move |response| {
            if let Some((vm, request)) = request.answered() {
                let outcome = response.map_or(Err(ServiceWorkerJobError::TypeError), |response| {
                    response.error.map_or(Ok(response.client), Err)
                });
                service_worker_client_navigated(vm, request, outcome);
            }
        });

        // 8. Return promise.
        Ok(promise.load(cx))
    }
}

/// The window client that was navigated, if the service worker may know it.
type ClientNavigationOutcome = Result<Option<ServiceWorkerClientSnapshot>, ServiceWorkerJobError>;

#[derive(Trace)]
struct ClientNavigationResult {
    promise: StoredPromise,
    #[gc(untraced)]
    outcome: ClientNavigationOutcome,
}

static CLIENT_NAVIGATION_RESULT_CLASS: EmbedderClass<ClientNavigationResult> =
    EmbedderClass::new("ServiceWorkerClientNavigationResult");

impl EmbedderValue for ClientNavigationResult {
    const CLASS: &'static EmbedderClass<Self> = &CLIENT_NAVIGATION_RESULT_CLASS;
}

fn service_worker_client_navigated(vm: &Vm, request: PendingRequestRef, outcome: ClientNavigationOutcome) {
    let result = CLIENT_NAVIGATION_RESULT_CLASS.allocate(vm, |_| ClientNavigationResult {
        promise: request.promise,
        outcome,
    });

    // https://w3c.github.io/ServiceWorker/#client-navigate
    // 7.9. Queue a task to run the following steps on serviceWorkerEventLoop using the DOM manipulation task source:
    queue_a_global_task(
        vm,
        result.promise.realm().global_object(),
        TaskSource::DOMManipulation,
        result,
        |vm, result: Gc<EmbedderCell<ClientNavigationResult>>| {
            let realm = result.promise.realm();
            with_temporary_execution_context_and_callbacks(realm, || match &result.outcome {
                Err(error) => {
                    let exception = match error {
                        ServiceWorkerJobError::TypeError => {
                            Exception::type_error("The window client could not be navigated")
                        }
                        ServiceWorkerJobError::SecurityError => Exception::dom(
                            "SecurityError",
                            "The window client is not allowed to navigate to the URL",
                        ),
                    };
                    result.promise.reject_with_exception(vm, exception);
                }
                // 1. If browsingContext's Window object's environment settings object's creation URL's origin is not
                //    the same as the service worker's origin, resolve promise with null and abort these steps.
                Ok(None) => result.promise.resolve(vm, world::Value::NULL),
                // 2. Let windowClient be the result of running Create Window Client with this's service worker client,
                //    frameType, visibilityState, focusState, and ancestorOriginsList.
                // 3. Resolve promise with windowClient.
                Ok(Some(client)) => {
                    with_call_context(vm, realm, |cx| {
                        let window_client = WindowClient::create(vm, realm, client);
                        result.promise.resolve(vm, Value::from_object(wrap(cx, window_client)));
                    });
                }
            });
        },
    );
}
