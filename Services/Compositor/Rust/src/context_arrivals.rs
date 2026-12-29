/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What comes ahead of a context that it needs. The Browser creates the contexts of pages, and each WebContent process
//! creates the contexts nested in them, without waiting for the compositor. Messages of several connections come in any
//! order, so one can name a context that is yet to be created. Each is kept here until then.

use crate::host::WebContentClientId;
use libcompositing_rust::display_list::commands::CompositorContextId;
use std::collections::HashMap;

/// The display ticks that a client asked for on behalf of a context that is yet to be created.
pub struct AwaitedTicks<Reply> {
    /// The most frames per second that the render clock takes, if it asked for a tick.
    pub clock_tick: Option<f64>,
    pub worker_display_tick: Option<Reply>,
}

struct Client<Reply> {
    /// The upper half of the ID of each context that the client may create, or none for one that may create none.
    context_id_namespace: Option<u32>,
    /// The latest creation of page contexts that the Browser is done with, and the one that the messages of the client
    /// wait for.
    done_creation_id: u64,
    awaited_creation_id: u64,
    ticks: HashMap<CompositorContextId, AwaitedTicks<Reply>>,
}

pub struct ContextArrivals<Reply> {
    clients: HashMap<WebContentClientId, Client<Reply>>,
    /// The parents that contexts were given before they were created, by the context nested in each.
    awaited_parents: HashMap<CompositorContextId, CompositorContextId>,
}

impl<Reply> Default for ContextArrivals<Reply> {
    fn default() -> Self {
        Self {
            clients: HashMap::new(),
            awaited_parents: HashMap::new(),
        }
    }
}

impl<Reply> ContextArrivals<Reply> {
    /// A namespace of 0, or one that no context ID has room for, lets the client create no context.
    pub fn add_client(&mut self, client: WebContentClientId, context_id_namespace: u64) {
        let client_state = Client {
            context_id_namespace: u32::try_from(context_id_namespace).ok().filter(|&id| id != 0),
            done_creation_id: 0,
            awaited_creation_id: 0,
            ticks: HashMap::new(),
        };
        self.clients.insert(client, client_state);
    }

    pub fn forget_client(&mut self, client: WebContentClientId) {
        self.clients.remove(&client);
    }

    /// Whether the client may create a context with the ID. No two clients may create the same one, and none may create
    /// that of a page, whose upper half is 0.
    pub fn may_create_context(&self, client: WebContentClientId, context_id: CompositorContextId) -> bool {
        self.clients
            .get(&client)
            .and_then(|client| client.context_id_namespace)
            .is_some_and(|namespace| context_id.0 >> 32 == u64::from(namespace))
    }

    /// The messages that the client sends after this wait until the Browser is done with the creation.
    pub fn await_creation(&mut self, client: WebContentClientId, creation_id: u64) {
        if let Some(client) = self.clients.get_mut(&client) {
            client.awaited_creation_id = client.awaited_creation_id.max(creation_id);
        }
    }

    pub fn is_awaiting_creation(&self, client: WebContentClientId) -> bool {
        self.clients
            .get(&client)
            .is_some_and(|client| client.awaited_creation_id > client.done_creation_id)
    }

    /// Answers whether messages of the client waited for this, and no longer do.
    pub fn creation_is_done(&mut self, client: WebContentClientId, creation_id: u64) -> bool {
        let was_awaiting_creation = self.is_awaiting_creation(client);
        if let Some(client) = self.clients.get_mut(&client) {
            client.done_creation_id = client.done_creation_id.max(creation_id);
        }
        was_awaiting_creation && !self.is_awaiting_creation(client)
    }

    /// The ticks that the client awaits for the context, to add one to. None for a client that is gone.
    pub fn ticks_awaited_for(
        &mut self,
        client: WebContentClientId,
        context_id: CompositorContextId,
    ) -> Option<&mut AwaitedTicks<Reply>> {
        let ticks = &mut self.clients.get_mut(&client)?.ticks;
        Some(ticks.entry(context_id).or_insert(AwaitedTicks {
            clock_tick: None,
            worker_display_tick: None,
        }))
    }

    /// Takes the ticks that the client, which owns the context now, asked for ahead of it.
    pub fn take_awaited_ticks(
        &mut self,
        client: WebContentClientId,
        context_id: CompositorContextId,
    ) -> Option<AwaitedTicks<Reply>> {
        self.clients.get_mut(&client)?.ticks.remove(&context_id)
    }

    pub fn await_parent(&mut self, context_id: CompositorContextId, parent_context_id: CompositorContextId) {
        self.awaited_parents.insert(context_id, parent_context_id);
    }

    pub fn stop_awaiting_parent(&mut self, context_id: CompositorContextId) {
        self.awaited_parents.remove(&context_id);
    }

    /// Takes the contexts that were nested in the context before it was created.
    pub fn take_contexts_awaiting_parent(
        &mut self,
        parent_context_id: CompositorContextId,
    ) -> Vec<CompositorContextId> {
        let mut context_ids: Vec<_> = self
            .awaited_parents
            .extract_if(|_, awaited_parent_context_id| *awaited_parent_context_id == parent_context_id)
            .map(|(context_id, _)| context_id)
            .collect();
        context_ids.sort_unstable_by_key(|context_id| context_id.0);
        context_ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: WebContentClientId = WebContentClientId(1);
    const OTHER_CLIENT: WebContentClientId = WebContentClientId(2);

    fn context_id(namespace: u64, number: u64) -> CompositorContextId {
        CompositorContextId(namespace << 32 | number)
    }

    fn arrivals() -> ContextArrivals<&'static str> {
        let mut arrivals = ContextArrivals::default();
        arrivals.add_client(CLIENT, 2);
        arrivals.add_client(OTHER_CLIENT, 3);
        arrivals
    }

    #[test]
    fn a_client_creates_contexts_with_ids_of_its_namespace_only() {
        let mut arrivals = arrivals();
        assert!(arrivals.may_create_context(CLIENT, context_id(2, 1)));
        assert!(!arrivals.may_create_context(CLIENT, context_id(3, 1)));
        assert!(arrivals.may_create_context(OTHER_CLIENT, context_id(3, 1)));
        // The context of a page is the Browser's to create.
        assert!(!arrivals.may_create_context(CLIENT, CompositorContextId(2)));

        const WORKER: WebContentClientId = WebContentClientId(3);
        arrivals.add_client(WORKER, 0);
        assert!(!arrivals.may_create_context(WORKER, context_id(0, 1)));
        arrivals.add_client(WORKER, 1 << 32);
        assert!(!arrivals.may_create_context(WORKER, context_id(0, 1)));
        assert!(!arrivals.may_create_context(WebContentClientId(4), context_id(2, 1)));
    }

    #[test]
    fn messages_wait_until_the_browser_is_done_with_the_creation_they_come_after() {
        let mut arrivals = arrivals();
        assert!(!arrivals.is_awaiting_creation(CLIENT));
        arrivals.await_creation(CLIENT, 2);
        assert!(arrivals.is_awaiting_creation(CLIENT));
        assert!(!arrivals.is_awaiting_creation(OTHER_CLIENT));

        assert!(!arrivals.creation_is_done(CLIENT, 1));
        assert!(arrivals.is_awaiting_creation(CLIENT));
        assert!(!arrivals.creation_is_done(OTHER_CLIENT, 2));
        assert!(arrivals.creation_is_done(CLIENT, 2));
        assert!(!arrivals.is_awaiting_creation(CLIENT));

        // The Browser can be done first.
        assert!(!arrivals.creation_is_done(CLIENT, 3));
        arrivals.await_creation(CLIENT, 3);
        assert!(!arrivals.is_awaiting_creation(CLIENT));

        arrivals.await_creation(CLIENT, 4);
        arrivals.forget_client(CLIENT);
        assert!(!arrivals.is_awaiting_creation(CLIENT));
    }

    #[test]
    fn ticks_asked_for_ahead_of_a_context_go_to_the_client_that_owns_it() {
        let mut arrivals = arrivals();
        let context = context_id(2, 1);
        arrivals.ticks_awaited_for(OTHER_CLIENT, context).unwrap().clock_tick = Some(30.0);
        arrivals.ticks_awaited_for(CLIENT, context).unwrap().clock_tick = Some(60.0);
        arrivals.ticks_awaited_for(CLIENT, context).unwrap().worker_display_tick = Some("reply");

        let ticks = arrivals.take_awaited_ticks(CLIENT, context).unwrap();
        assert_eq!(ticks.clock_tick, Some(60.0));
        assert_eq!(ticks.worker_display_tick, Some("reply"));
        assert!(arrivals.take_awaited_ticks(CLIENT, context).is_none());

        arrivals.forget_client(CLIENT);
        assert!(arrivals.ticks_awaited_for(CLIENT, context).is_none());
    }

    #[test]
    fn a_context_awaits_the_last_parent_it_was_given() {
        let mut arrivals = arrivals();
        let parent = context_id(3, 1);
        arrivals.await_parent(context_id(2, 2), parent);
        arrivals.await_parent(context_id(2, 1), parent);
        arrivals.await_parent(context_id(2, 3), parent);
        arrivals.await_parent(context_id(2, 3), context_id(3, 2));
        arrivals.await_parent(context_id(2, 4), parent);
        arrivals.stop_awaiting_parent(context_id(2, 4));

        assert_eq!(
            arrivals.take_contexts_awaiting_parent(parent),
            [context_id(2, 1), context_id(2, 2)]
        );
        assert_eq!(arrivals.take_contexts_awaiting_parent(parent), []);
        assert_eq!(
            arrivals.take_contexts_awaiting_parent(context_id(3, 2)),
            [context_id(2, 3)]
        );
    }
}
