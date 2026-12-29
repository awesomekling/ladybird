/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Fuse adjacent instructions where the first is used only by the second.
//! Do this after refinement removal, since refinements are uses too.
//!
//! A check of an index against the smaller of two bounds compares the index
//! with each of them. Finding the smaller one would take another comparison.
//!
//! The bounds of packed and holey elements are of this form (see
//! `element_storage_and_bound()`). The passes before this one see a single
//! bound, which leaves loops with a single comparison where it is invariant.
//! Where neither count is reused, a checked load can compare to both in
//! memory and use the same elements pointer for the capacity and the load.
//!
//! A branch on the result of a bitwise AND can test the bits directly,
//! without computing the masked value into a register.
//!
//! A wrapping add of a value shifted left by 1, 2 or 3 bits is one
//! instruction on both targets. A checked add must still detect overflow.
//!
//! ToInt32 of a tagged number takes the low bits of an int32 directly.

use super::branch_fusion::count_uses;
use super::edit;
use crate::ir::BinaryOp;
use crate::ir::BranchCondition;
use crate::ir::ElementsKind;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use ak::Zone;
use ak::ZoneBitSet;

fn fuse_bounds(graph: &mut Graph, bound: NodeId, check: NodeId) -> bool {
    let op = match graph.node(check).op {
        Op::CheckBounds => Op::CheckBothBounds,
        Op::Branch {
            condition: BranchCondition::IndexInBounds,
            if_true,
            if_false,
        } => Op::Branch {
            condition: BranchCondition::IndexInBothBounds,
            if_true,
            if_false,
        },
        _ => return false,
    };
    let [index, count] = graph.node(check).inputs[..] else {
        unreachable!("a bounds check has two inputs");
    };
    if count != bound {
        return false;
    }
    let [first, second] = graph.node(bound).inputs[..] else {
        unreachable!("a minimum has two inputs");
    };
    let data = &mut graph.nodes[check.index()];
    data.op = op;
    data.inputs.assign(&[index, first, second]);
    true
}

/// The two loads before a fused bounds check and the element load after it.
/// No instruction may separate them: the storage or counts could change.
fn fuse_checked_load(graph: &mut Graph, length: NodeId, capacity: NodeId, check: NodeId, load: NodeId) -> bool {
    let Op::LoadElementAt {
        kind: ElementsKind::Packed | ElementsKind::Holey,
    } = graph.node(load).op
    else {
        return false;
    };
    let [object, index] = graph.node(load).inputs[..] else {
        unreachable!("an ordinary element load has two inputs");
    };
    if graph.node(check).inputs[..] != [index, length, capacity]
        || graph.node(length).op != Op::LoadElementsLength
        || graph.node(capacity).op != Op::LoadElementsCapacity
        || graph.node(length).inputs[0] != object
        || graph.node(capacity).inputs[0] != object
        || graph.speculatively_hoisted.contains(&check)
    {
        return false;
    }
    let frame_state = graph.node(check).frame_state;
    let data = &mut graph.nodes[load.index()];
    data.op = Op::LoadElementAtChecked;
    data.frame_state = frame_state;
    true
}

fn fuse_bit_test(graph: &mut Graph, and: NodeId, branch: NodeId) -> bool {
    let control = graph.node(branch);
    let Op::Branch {
        condition: BranchCondition::Int32(comparison),
        if_true,
        if_false,
    } = control.op
    else {
        return false;
    };
    let Some(zero) = comparison.equality() else {
        return false;
    };
    if control.inputs[0] != and || graph.int32_constant(control.inputs[1]) != Some(0) {
        return false;
    }
    let [value, mask] = graph.node(and).inputs[..] else {
        unreachable!("an AND has two inputs");
    };
    let data = &mut graph.nodes[branch.index()];
    data.op = Op::Branch {
        condition: BranchCondition::Int32Test { zero },
        if_true,
        if_false,
    };
    data.inputs.assign(&[value, mask]);
    true
}

fn fuse_scaled_add(graph: &mut Graph, scaled: NodeId, add: NodeId) -> bool {
    let inputs = &graph.node(scaled).inputs;
    let Some(amount) = graph.int32_constant(inputs[1]) else {
        return false;
    };
    let shift = (amount & 31) as u8;
    if !(1..=3).contains(&shift) {
        return false;
    }
    let index = inputs[0];
    let data = &mut graph.nodes[add.index()];
    let base = match data.inputs[..] {
        [lhs, rhs] if lhs == scaled => rhs,
        [lhs, rhs] if rhs == scaled => lhs,
        _ => return false,
    };
    data.op = Op::Int32ScaledAdd { shift };
    data.inputs.assign(&[index, base]);
    true
}

fn fuse_number_conversion(graph: &mut Graph, check: NodeId, conversion: NodeId) -> bool {
    // A speculative check must still report a Hoisted exit at the original node.
    if graph.node(conversion).inputs[0] != check || graph.speculatively_hoisted.contains(&check) {
        return false;
    }
    let input = graph.node(check).inputs[0];
    let frame_state = graph.node(check).frame_state;
    let data = &mut graph.nodes[conversion.index()];
    data.op = Op::CheckNumberToInt32;
    data.inputs[0] = input;
    data.frame_state = frame_state;
    true
}

pub fn run(graph: &mut Graph, work: &Zone) {
    // Count uses (including frame states) only for graphs with a candidate.
    let mut tables = None;
    for index in 0..graph.blocks.len() {
        // Only fuse adjacent instructions so that no value lives longer than before.
        for position in 0..graph.blocks[index].body.len() {
            let block = &graph.blocks[index];
            let input = block.body[position];
            let Some(user) = block.body.get(position + 1).copied().or(block.control) else {
                continue;
            };
            let fuse = match (&graph.node(input).op, &graph.node(user).op) {
                (Op::Uint32Min, _) => fuse_bounds,
                (Op::CheckNumber, Op::Float64ToInt32) => fuse_number_conversion,
                (
                    Op::Int32Binary {
                        op: BinaryOp::LeftShift,
                    },
                    Op::Int32WrappingBinary { op: BinaryOp::Add },
                ) => fuse_scaled_add,
                (
                    Op::Int32Binary {
                        op: BinaryOp::BitwiseAnd,
                    },
                    Op::Branch {
                        condition: BranchCondition::Int32(_),
                        ..
                    },
                ) => fuse_bit_test,
                _ => continue,
            };
            let (uses, removed) =
                tables.get_or_insert_with(|| (count_uses(graph, work), ZoneBitSet::new_in(graph.nodes.len(), work)));
            if uses[input.index()] == 1 && fuse(graph, input, user) {
                removed.insert(input.index());
                let body = &graph.blocks[index].body;
                if graph.node(user).op == Op::CheckBothBounds
                    && let [.., length, capacity] = body[..position]
                    && let Some(&load) = body.get(position + 2)
                    && uses[length.index()] == 1
                    && uses[capacity.index()] == 1
                    && fuse_checked_load(graph, length, capacity, user, load)
                {
                    removed.insert(length.index());
                    removed.insert(capacity.index());
                    removed.insert(user.index());
                }
            }
        }
    }
    if let Some((_, removed)) = tables {
        edit::remove_body_nodes(graph, &removed);
    }
}
