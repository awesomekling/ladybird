/*
 * Copyright (c) 2024-2025, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Storage endpoints, https://storage.spec.whatwg.org/#storage-endpoint

use crate::storage_api::storage_area_mirror::StorageEndpointType;
use crate::storage_api::storage_bottle::StorageType;

// https://storage.spec.whatwg.org/#storage-endpoint
//
// A storage endpoint is a local or session storage API that uses the infrastructure defined by this
// standard, most notably storage bottles, to keep track of its storage needs.
pub(crate) struct StorageEndpoint {
    // https://storage.spec.whatwg.org/#storage-endpoint-identifier
    // A storage endpoint has an identifier, which is a storage identifier.
    pub(crate) identifier: StorageEndpointType,

    // https://storage.spec.whatwg.org/#storage-endpoint-types
    // A storage endpoint also has types, which is a set of storage types.
    // NOTE: We do not implement this as a set as it is not necessary in the current implementation.
    pub(crate) storage_type: StorageType,

    // https://storage.spec.whatwg.org/#storage-endpoint-quota
    // A storage endpoint also has a quota, which is null or a number representing a recommended quota (in bytes) for each storage bottle corresponding to this storage endpoint.
    pub(crate) quota: Option<u64>,
}

impl StorageEndpoint {
    const fn new(identifier: StorageEndpointType, storage_type: StorageType, quota: Option<u64>) -> Self {
        Self {
            identifier,
            storage_type,
            quota,
        }
    }

    /// https://storage.spec.whatwg.org/#registered-storage-endpoints
    ///
    /// NB: The Browser holds the writes to the same quotas, see StorageEndpoint.h in LibWebCommon.
    pub(crate) const REGISTERED: [Self; 5] = [
        Self::new(StorageEndpointType::Caches, StorageType::Local, None),
        Self::new(StorageEndpointType::IndexedDB, StorageType::Local, None),
        Self::new(
            StorageEndpointType::LocalStorage,
            StorageType::Local,
            Some(5 * 1024 * 1024),
        ),
        Self::new(
            StorageEndpointType::ServiceWorkerRegistrations,
            StorageType::Local,
            None,
        ),
        Self::new(
            StorageEndpointType::SessionStorage,
            StorageType::Session,
            Some(5 * 1024 * 1024),
        ),
    ];
}
