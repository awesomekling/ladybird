/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

/// What the process last heard of the devices of a server, and who wants to hear of the next report.
#[derive(Default)]
pub(super) struct DeviceWatch<Devices> {
    pub(super) devices: RefCell<Devices>,
    pub(super) has_list: Cell<bool>,
    pub(super) is_watching: Cell<bool>,
    listeners: RefCell<BTreeMap<u64, Rc<dyn Fn()>>>,
    newest_listener_id: Cell<u64>,
}

impl<Devices> DeviceWatch<Devices> {
    pub(super) fn report(&self, devices: Devices) {
        self.devices.replace(devices);
        self.report_unchanged();
    }

    /// Has the devices as they are known stand for the list that the listeners may wait for.
    pub(super) fn report_unchanged(&self) {
        self.has_list.set(true);

        // NB: A listener may add or remove others as it hears.
        let listener_ids: Vec<u64> = self.listeners.borrow().keys().copied().collect();
        for listener_id in listener_ids {
            let listener = self.listeners.borrow().get(&listener_id).cloned();
            if let Some(listener) = listener {
                listener();
            }
        }
    }

    pub(super) fn add_listener(&self, listener: impl Fn() + 'static) -> u64 {
        let listener_id = self.newest_listener_id.get() + 1;
        self.newest_listener_id.set(listener_id);
        self.listeners.borrow_mut().insert(listener_id, Rc::new(listener));
        listener_id
    }

    pub(super) fn remove_listener(&self, listener_id: u64) {
        let listener = self.listeners.borrow_mut().remove(&listener_id);
        drop(listener);
    }
}
