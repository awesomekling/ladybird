/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Exit unboxing: frame states take unboxed values instead of their boxings.
//!
//! Unboxed operations box their results for the interpreter's slots, but
//! where only exits read a boxing, it is computed (and kept in a register or
//! spilled) on the fast path for nothing: exits box int32, double and
//! boolean values themselves. Frame states then take the unboxed value,
//! which dominates its boxing and thus the exit, and dead code elimination
//! removes the boxing.

use super::edit::Replacements;
use crate::ir::BinaryOp;
use crate::ir::Block;
use crate::ir::ElementsKind;
use crate::ir::Graph;
use crate::ir::Node;
use crate::ir::Op;
use crate::ir::value;
use ak::Zone;
use ak::ZoneVec;

fn can_unbox_for_exit(op: &Op) -> bool {
    // Widening a signed int32 to a double is exact. An exit can box
    // the integer directly, just as BoxFloat64 would.
    matches!(op, Op::BoxInt32 | Op::BoxFloat64 | Op::BoxBool | Op::Int32ToFloat64)
}

/// A store to a replaced object may have been the last use of a
/// boxing outside frame states. Virtual object properties are exit
/// values too, so both can refer to its input instead.
pub(super) fn unbox_virtual_properties(graph: &mut Graph, work: &Zone) {
    let used = work.alloc_slice_fill(graph.nodes.len(), false);
    for node in graph.blocks.iter().flat_map(Block::nodes) {
        for &input in &graph.node(node).inputs {
            used[input.index()] = true;
        }
    }
    let mut replacements = Replacements::new(graph, work);
    for block in &graph.blocks {
        for &node in &block.body {
            let data = graph.node(node);
            if !used[node.index()] && can_unbox_for_exit(&data.op) {
                replacements.replace(node, data.inputs[0]);
            }
        }
    }
    replacements.apply(graph);
}

/// Only one input can make an increment, decrement or absolute value
/// overflow. Materialize that constant at the exit so the original input
/// need not stay live across the operation.
fn input_on_overflow(graph: &Graph, node: &Node) -> Option<i32> {
    match node.op {
        Op::Int32AbsChecked => Some(i32::MIN),
        Op::Int32Binary {
            op: op @ (BinaryOp::Add | BinaryOp::Sub),
        } => match (op, graph.int32_constant(node.inputs[1])?) {
            (BinaryOp::Add, 1) | (BinaryOp::Sub, -1) => Some(i32::MAX),
            (BinaryOp::Sub, 1) | (BinaryOp::Add, -1) => Some(i32::MIN),
            _ => None,
        },
        _ => None,
    }
}

pub fn run(graph: &mut Graph, work: &Zone) {
    // NB: Boxings that other nodes use stay in frame states, where they
    //     cost nothing more than the unboxed value would.
    let used = work.alloc_slice_fill(graph.nodes.len(), false);
    let mut overflows = ZoneVec::new_in(work);
    let mut stores = ZoneVec::new_in(work);
    for block in &graph.blocks {
        let mut last_box = None;
        for node in block.nodes() {
            let data = graph.node(node);
            if let Some(frame) = data.frame_state {
                if !graph.stress_exits
                    && let Some(limit) = input_on_overflow(graph, data)
                {
                    overflows.push((node, frame, data.inputs[0], limit));
                }
            } else {
                match data.op {
                    Op::BoxFloat64 => last_box = Some(node),
                    Op::StoreElementAt {
                        kind: ElementsKind::Packed | ElementsKind::Holey,
                    } if last_box == Some(data.inputs[2]) => {
                        // Only the stored value can be a boxing. Let one store in the
                        // same block do the boxing unless another node also needs it.
                        last_box = None;
                        stores.push(node);
                        continue;
                    }
                    _ => {}
                }
            }
            for input in &data.inputs {
                used[input.index()] = true;
            }
        }
    }
    for &store in &stores {
        let boxed = graph.node(store).inputs[2];
        if !used[boxed.index()] {
            let number = graph.node(boxed).inputs[0];
            let data = &mut graph.nodes[store.index()];
            data.op = Op::StoreBoxedDoubleElement;
            data.inputs[2] = number;
        }
    }

    let nodes = &graph.nodes;
    for frame_state in &mut graph.frame_states {
        for (_, value) in &mut frame_state.values {
            if !used[value.index()] && can_unbox_for_exit(&nodes[value.index()].op) {
                *value = nodes[value.index()].inputs[0];
            }
        }
    }

    for (node, frame, input, limit) in overflows.iter().copied() {
        // A CheckInt32 proves the tagged input held this same integer.
        // Its own exit still needs the actual value if that check fails.
        let checked = graph.node(input);
        let tagged = (checked.op == Op::CheckInt32).then(|| checked.inputs[0]);
        let is_input = |value| value == input || Some(value) == tagged;
        let state = graph.frame_state(frame);
        if !state.values.iter().any(|&(_, value)| is_input(value)) {
            continue;
        }
        // Other checks sharing this state can exit for other inputs.
        let mut copy = state.clone();
        let constant = graph.constant(value::int32(limit));
        for (_, value) in &mut copy.values {
            if is_input(*value) {
                *value = constant;
            }
        }
        graph.nodes[node.index()].frame_state = Some(graph.add_frame_state(copy));
    }
}
