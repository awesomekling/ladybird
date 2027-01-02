/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/ServiceWorker/FetchEventTypes.h>
#include <LibIPC/EncodedBytes.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWebCommon/ServiceWorker/CacheStorageTypes.h>

// The descriptions that the Hub keeps of the requests and responses of the Cache API, which are C++ objects.

namespace Web::ServiceWorker {

using Fetch::Infrastructure::Request;
using Fetch::Infrastructure::ResponseView;

extern "C" {
// Declared in Bindings/Rust/src/service_worker/cache.rs.
void web_service_worker_describe_cached_request(Request const&, void* context, void (*on_bytes)(void* context, ReadonlyBytes));
void web_service_worker_describe_cached_response(ResponseView const&, void* context, void (*on_bytes)(void* context, ReadonlyBytes));
Request* web_service_worker_request_from_description(ReadonlyBytes);
GC::Ptr<ResponseView> web_service_worker_response_from_description(HTML::EnvironmentSettingsObject&, ReadonlyBytes description, Core::ImmutableBytes const* body);
}

// Hands over an encoded CachedRequest, unless the request is too big for one.
void web_service_worker_describe_cached_request(Request const& request, void* context, void (*on_bytes)(void* context, ReadonlyBytes))
{
    // NB: A request that add() or addAll() fetched keeps the URL it was made with, wherever it was redirected to.
    auto description = describe_request(request);
    description.url_list = request.url_list();
    description.redirect_chain = request.redirect_chain();
    auto bytes = description_bytes(description);
    if (bytes.is_error())
        return;

    CachedRequest const cached_request {
        .method = request.method(),
        .url_list = request.url_list(),
        .header_list = request.header_list()->headers(),
        .description = bytes.release_value(),
    };
    on_bytes(context, IPC::encode_for_rust(cached_request).data());
}

void web_service_worker_describe_cached_response(ResponseView const& response, void* context, void (*on_bytes)(void* context, ReadonlyBytes))
{
    if (auto bytes = description_bytes(describe_response(*response.record())); !bytes.is_error())
        on_bytes(context, bytes.value());
}

// Rust adopts the reference to the request. It is null if the description cannot be read.
Request* web_service_worker_request_from_description(ReadonlyBytes bytes)
{
    auto description = request_description_from(bytes);
    return description.is_error() ? nullptr : &request_from(description.release_value()).leak_ref();
}

GC::Ptr<ResponseView> web_service_worker_response_from_description(HTML::EnvironmentSettingsObject& settings, ReadonlyBytes bytes, Core::ImmutableBytes const* body)
{
    auto description = response_description_from(bytes);
    if (description.is_error())
        return {};
    if (description.value().type == Fetch::Infrastructure::Response::Type::Error)
        return ResponseView::network_error("The cached response is a network error"_string);

    auto internal_response = internal_response_from(description.value());
    if (body)
        internal_response->set_body(Fetch::Infrastructure::ResponseBody { *body, body->size() });
    return ResponseView::create(settings, response_of_type(description.value().type, move(internal_response)));
}

}
