/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Connects the mirrors of the storage bottles to the Browser, which owns the storage areas, and has them follow what
//! it relays.

use ak::Utf16String;
use libipc_rust::wire::{self, Misbehavior};
use libjs_rust::api::Vm;

use super::storage_area_mirror::{
    RemoteChanges, Requester, StorageAreaConnection, StorageAreaMirror, StorageAreaMirrorClient, StorageEndpointType,
};
use crate::browser::connection_to_browser;
use crate::html::storage::{StorageType, dispatch_storage_events};
use crate::ipc_types::web_content_client::messages::{
    ClearStorageArea, ConnectToStorageArea, DisconnectFromStorageArea, RemoveStorageItem, SetStorageItem,
};
use crate::ipc_types::web_content_server::messages::{StorageAreaChanged, StorageAreaReset, StorageAreaWriteRefused};
use crate::page::page_client::response_to;

/// The Browser, for the mirrors of this process.
pub(crate) struct Browser;

fn strings(strings: Vec<wire::Utf16String>) -> Vec<Utf16String> {
    strings.into_iter().map(Into::into).collect()
}

impl StorageAreaMirrorClient for Browser {
    fn connect_to_storage_area(
        &self,
        requester: &Requester<'_>,
        endpoint_type: StorageEndpointType,
    ) -> StorageAreaConnection {
        let response = response_to(
            connection_to_browser(),
            ConnectToStorageArea {
                page_id: requester.page_id,
                storage_endpoint: endpoint_type,
                environment_id: requester.environment_id.into(),
            },
        );
        StorageAreaConnection {
            id: response.area_id,
            keys: strings(response.keys),
            values: strings(response.values),
            usage: response.usage,
        }
    }

    fn disconnect_from_storage_area(&self, area_id: u64) {
        connection_to_browser().post(DisconnectFromStorageArea { area_id });
    }

    fn set_storage_item(&self, area_id: u64, key: &Utf16String, value: &Utf16String, document_url: &str) {
        connection_to_browser().post(SetStorageItem {
            area_id,
            key: key.into(),
            value: value.into(),
            url: document_url.into(),
        });
    }

    fn remove_storage_item(&self, area_id: u64, key: &Utf16String, document_url: &str) {
        connection_to_browser().post(RemoveStorageItem {
            area_id,
            key: key.into(),
            url: document_url.into(),
        });
    }

    fn clear_storage_area(&self, area_id: u64, document_url: &str) {
        connection_to_browser().post(ClearStorageArea {
            area_id,
            url: document_url.into(),
        });
    }
}

// Every change another party made to a mirrored map calls for the storage events the spec's broadcast fires, on every
// Storage object here that shares the map.
fn dispatch(changes: Option<RemoteChanges>) {
    let Some(RemoteChanges { mirror, changes }) = changes else {
        return;
    };
    let storage_type = match mirror.endpoint_type() {
        StorageEndpointType::SessionStorage => StorageType::Session,
        _ => StorageType::Local,
    };
    for change in changes {
        dispatch_storage_events(
            Vm::of_this_thread(),
            storage_type,
            mirror.storage_key(),
            mirror.session_page(),
            change.key,
            change.old_value,
            change.new_value,
            &change.url,
            None,
        );
    }
}

/// Another process changed the storage area.
pub(crate) fn did_change(message: StorageAreaChanged) -> Result<(), Misbehavior> {
    let url = message
        .url
        .into_string()
        .map_err(|_| Misbehavior("The URL is no UTF-8"))?;
    dispatch(StorageAreaMirror::did_change(
        message.area_id,
        message.key.map(Into::into),
        message.old_value.map(Into::into),
        message.new_value.map(Into::into),
        url,
    ));
    Ok(())
}

/// The owner refused the oldest write it hasn't answered, and its map is the keys and the values.
pub(crate) fn did_refuse_write(message: StorageAreaWriteRefused) {
    let (keys, values) = (strings(message.keys), strings(message.values));
    dispatch(StorageAreaMirror::did_refuse_write(message.area_id, keys, values));
}

/// The owner could neither apply the oldest write it hasn't answered nor read its map.
pub(crate) fn did_fail_write(area_id: u64) {
    dispatch(StorageAreaMirror::did_fail_write(area_id));
}

/// The owner's map is now the keys and the values.
pub(crate) fn did_reset(message: StorageAreaReset) {
    let (keys, values) = (strings(message.keys), strings(message.values));
    dispatch(StorageAreaMirror::did_reset(message.area_id, keys, values));
}
