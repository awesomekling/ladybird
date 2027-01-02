/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The callbacks of the window that wait for an animation frame or an idle period.

use libsnapshot_rust::Snapshot;

use super::timers::SavedTimeoutSteps;
use super::window::window_of;
use super::{PageLoader, PageWriter, Stage};
use crate::bindings::callback::CallbackFunction;
use crate::html::animation_frame_callbacks::{restore_animation_frame_callbacks, saved_animation_frame_callbacks};
use crate::request_idle_callback::idle_callbacks::{restore_idle_callbacks, saved_idle_callbacks};

#[derive(Default, Snapshot)]
pub(crate) struct SavedAnimationFrameCallbacks {
    #[snapshot("identifier")]
    pub(crate) identifier: u32,
    #[snapshot("callbacks")]
    pub(crate) callbacks: Vec<(u32, CallbackFunction)>,
}

impl SavedAnimationFrameCallbacks {
    pub(super) fn of(page: &PageWriter<'_>) -> Self {
        saved_animation_frame_callbacks(&window_of(page.realm))
    }

    pub(super) fn restore(self, page: &PageLoader<'_>) {
        if self.identifier == 0 && self.callbacks.is_empty() {
            return;
        }
        page.in_stage(Stage::OnceLoaded, move |page| {
            restore_animation_frame_callbacks(page.vm, &window_of(page.realm), self)
        });
    }
}

#[derive(Default, Snapshot)]
pub(crate) struct SavedIdleCallbacks {
    #[snapshot("identifier")]
    pub(crate) identifier: u32,
    /// The runnable callbacks first, then the idle request callbacks, as the next idle period runs them.
    #[snapshot("callbacks")]
    pub(crate) callbacks: Vec<SavedIdleCallback>,
}

#[derive(Snapshot)]
pub(crate) struct SavedIdleCallback {
    #[snapshot("handle")]
    pub(crate) handle: u32,
    #[snapshot("callback")]
    pub(crate) callback: CallbackFunction,
    #[snapshot("timeout")]
    pub(crate) timeout: Option<SavedTimeoutSteps>,
}

impl SavedIdleCallbacks {
    pub(super) fn of(page: &PageWriter<'_>) -> Self {
        saved_idle_callbacks(page.vm, &window_of(page.realm))
    }

    pub(super) fn restore(self, page: &PageLoader<'_>) {
        if self.identifier == 0 && self.callbacks.is_empty() {
            return;
        }
        page.in_stage(Stage::Timers, move |page| {
            restore_idle_callbacks(page.vm, &window_of(page.realm), self)
        });
    }
}
