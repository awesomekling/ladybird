/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcompositing_rust::css_pixels::{CssPixelPoint, CssPixels};
use libcompositing_rust::scrolling::scroll_snap_selection::SnapSelectionStrategyType;
use libcompositing_rust::scrolling::{
    AsyncScrollNodeStableID, AsyncScrollTree, KeyCode, KeyEvent, KeyModifier, KeyboardScrollState,
};
use libcore_rust::anonymous_buffer::{AnonymousBuffer, WritableSharedMemoryMapping};
use libgfx_rust::FloatPoint;
use std::sync::atomic::{AtomicU64, Ordering};

/// The generation that WebContent last gave the keyboard scroll state of a context, in memory it shares.
pub struct SharedGeneration(WritableSharedMemoryMapping);

impl SharedGeneration {
    /// None for memory that does not hold a generation.
    pub fn map(buffer: &AnonymousBuffer) -> Option<Self> {
        let mapping = buffer.map_read_write().ok()?;
        let holds_generation =
            buffer.size() >= size_of::<u64>() as u64 && mapping.as_mut_ptr().cast::<u64>().is_aligned();
        holds_generation.then_some(Self(mapping))
    }

    fn get(&self) -> u64 {
        // SAFETY: The memory holds an aligned u64, and stays mapped for as long as this. WebContent only writes it as a
        //         whole, and what it writes can only be wrong for its own page.
        unsafe { AtomicU64::from_ptr(self.0.as_mut_ptr().cast()) }.load(Ordering::Acquire)
    }
}

pub struct KeyboardScrollController {
    state: KeyboardScrollState,
    /// None before WebContent shares it, which it does before it publishes a state with a target.
    shared_generation: Option<SharedGeneration>,
    visual_context_tree_structural_epoch_of_state: u64,
    held_keys: Vec<KeyCode>,
}

pub struct KeyStep {
    // Where the scroller chain the key scrolls starts.
    pub keyboard_scroll_target: AsyncScrollNodeStableID,
    pub delta: FloatPoint,
    pub scrolls_to_extent: bool,
    // Whether the step is a page, whose distance comes from the scrollport of the box it scrolls.
    pub is_page_step: bool,
    pub snap_selection_intent: SnapSelectionStrategyType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRelease {
    Ignored,
    ReleasedWhileOtherKeysAreHeld,
    ReleasedLastHeldKey,
}

impl Default for KeyboardScrollController {
    fn default() -> Self {
        Self {
            state: KeyboardScrollState {
                generation: 0,
                target: None,
                page_scroll_distance: 0.0,
                arrow_scroll_distance: 0.0,
            },
            shared_generation: None,
            visual_context_tree_structural_epoch_of_state: 0,
            held_keys: Vec::new(),
        }
    }
}

impl KeyboardScrollController {
    pub fn share_generation(&mut self, generation: SharedGeneration) {
        self.shared_generation = Some(generation);
    }

    pub fn invalidate_state(&mut self, generation: u64) {
        if generation < self.state.generation {
            return;
        }
        self.state.generation = generation;
        self.state.target = None;
    }

    // Returns whether the state is not older than the one already adopted.
    pub fn adopt_state(&mut self, state: KeyboardScrollState, visual_context_tree_structural_epoch: u64) -> bool {
        if state.generation < self.state.generation {
            return false;
        }
        self.state = state;
        self.visual_context_tree_structural_epoch_of_state = visual_context_tree_structural_epoch;
        true
    }

    pub fn forget_target(&mut self) {
        self.state.target = None;
    }
    pub fn has_target(&self) -> bool {
        self.state.target.is_some()
    }

    /// Whether a key can scroll the target. It cannot once WebContent gave the state another generation, as when script
    /// adds a listener that has to see the key first, whether or not the message about that has arrived.
    pub fn can_scroll_target(&self) -> bool {
        self.has_target()
            && self
                .shared_generation
                .as_ref()
                .is_none_or(|generation| generation.get() == self.state.generation)
    }

    pub fn state_matches_visual_context_tree_epoch(&self, visual_context_tree_structural_epoch: u64) -> bool {
        self.visual_context_tree_structural_epoch_of_state == visual_context_tree_structural_epoch
    }

    pub fn step_for_key(&self, event: &KeyEvent, async_scroll_tree: &AsyncScrollTree) -> Option<KeyStep> {
        assert!(self.state.target.is_some());
        let modifiers_without_keypad = event.modifiers.0 & !KeyModifier::Mod_Keypad.0;
        let scrolls_to_start = event.key == KeyCode::Key_Home
            || (event.key == KeyCode::Key_Up && modifiers_without_keypad == KeyModifier::Mod_PlatformCtrl.0);
        let scrolls_to_end = event.key == KeyCode::Key_End
            || (event.key == KeyCode::Key_Down && modifiers_without_keypad == KeyModifier::Mod_PlatformCtrl.0);
        let scrolls_to_extent = scrolls_to_start || scrolls_to_end;
        let is_arrow = !scrolls_to_extent
            && matches!(
                event.key,
                KeyCode::Key_Up | KeyCode::Key_Down | KeyCode::Key_Left | KeyCode::Key_Right
            );
        let delta = if scrolls_to_extent {
            async_scroll_tree.device_offset_from_css_pixels(CssPixelPoint {
                x: CssPixels::default(),
                y: if scrolls_to_start {
                    -CssPixels::from_raw(i32::MAX)
                } else {
                    CssPixels::from_raw(i32::MAX)
                },
            })
        } else {
            let mut distance = if is_arrow {
                self.state.arrow_scroll_distance
            } else {
                self.state.page_scroll_distance
            };
            if !distance.is_finite() || distance <= 0.0 {
                return None;
            }
            if matches!(event.key, KeyCode::Key_PageUp | KeyCode::Key_Up | KeyCode::Key_Left)
                || (event.key == KeyCode::Key_Space && !(event.modifiers & KeyModifier::Mod_Shift).is_empty())
            {
                distance = -distance;
            }
            let is_horizontal = matches!(event.key, KeyCode::Key_Left | KeyCode::Key_Right);
            if is_horizontal {
                FloatPoint { x: distance, y: 0.0 }
            } else {
                FloatPoint { x: 0.0, y: distance }
            }
        };

        let mut snap_selection_intent = SnapSelectionStrategyType::EndPositionAndDirection;
        if scrolls_to_extent {
            snap_selection_intent = SnapSelectionStrategyType::EndPosition;
        } else if is_arrow {
            snap_selection_intent = SnapSelectionStrategyType::Direction;
        }

        Some(KeyStep {
            keyboard_scroll_target: self.state.target.unwrap(),
            delta,
            scrolls_to_extent,
            is_page_step: !scrolls_to_extent && !is_arrow,
            snap_selection_intent,
        })
    }

    pub fn hold_key(&mut self, key: KeyCode) {
        if !self.held_keys.contains(&key) {
            self.held_keys.push(key);
        }
    }

    pub fn release_key(&mut self, event: &KeyEvent) -> KeyRelease {
        if event.repeat {
            return KeyRelease::Ignored;
        }
        let Some(index) = self.held_keys.iter().position(|&key| key == event.key) else {
            return KeyRelease::Ignored;
        };
        self.held_keys.remove(index);
        if self.held_keys.is_empty() {
            return KeyRelease::ReleasedLastHeldKey;
        }
        KeyRelease::ReleasedWhileOtherKeysAreHeld
    }

    // Returns whether any key was held.
    pub fn release_all_keys(&mut self) -> bool {
        if self.held_keys.is_empty() {
            return false;
        }
        self.held_keys.clear();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libcompositing_rust::display_list::commands::UniqueNodeId;
    use libcompositing_rust::scrolling::AsyncScrollNodeKind;

    fn state_of_generation(generation: u64) -> KeyboardScrollState {
        KeyboardScrollState {
            generation,
            target: Some(AsyncScrollNodeStableID {
                node_id: UniqueNodeId(1),
                kind: AsyncScrollNodeKind::Viewport,
                pseudo_element_type: 0,
            }),
            page_scroll_distance: 100.0,
            arrow_scroll_distance: 10.0,
        }
    }

    #[test]
    fn a_state_scrolls_nothing_once_its_generation_is_over() {
        let shared = AnonymousBuffer::create(size_of::<u64>()).unwrap();
        let web_content = shared.map_read_write().unwrap();
        let publish = |generation: u64| web_content.copy_from(0, &generation.to_ne_bytes()).unwrap();

        let mut controller = KeyboardScrollController::default();
        controller.share_generation(SharedGeneration::map(&shared).unwrap());
        assert!(!controller.can_scroll_target());

        publish(1);
        controller.adopt_state(state_of_generation(1), 0);
        assert!(controller.can_scroll_target());

        // WebContent invalidates the state, and a key comes before the message that says so.
        publish(2);
        assert!(!controller.can_scroll_target());
        // Nor does a state that was on its way scroll for it.
        controller.adopt_state(state_of_generation(1), 0);
        assert!(!controller.can_scroll_target());
        controller.invalidate_state(2);
        assert!(!controller.can_scroll_target());

        controller.adopt_state(state_of_generation(2), 0);
        assert!(controller.can_scroll_target());
    }

    #[test]
    fn memory_too_small_for_a_generation_is_refused() {
        assert!(SharedGeneration::map(&AnonymousBuffer::empty()).is_none());
        assert!(SharedGeneration::map(&AnonymousBuffer::create(4).unwrap()).is_none());
    }
}
