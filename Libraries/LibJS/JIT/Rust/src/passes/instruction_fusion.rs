/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Fuse instructions with their only user, including uses in frame states.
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
//! instruction on both targets. An additional constant fits in the same
//! instruction on x86-64. A checked add must still detect overflow.
//!
//! An aligned byte offset shifted down by the element size and scaled
//! back up by a typed array access is the byte offset itself.
//!
//! Complementary shifts joined by bitwise OR or XOR form a rotation.
//!
//! ToInt32 of a tagged number takes the low bits of an int32 directly.

use super::branch_fusion::count_uses;
use super::edit;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::ElementOffset;
use crate::ir::ElementsKind;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

/// The comparison of swapped operands that has the same result.
fn mirrored(comparison: Comparison) -> Comparison {
    match comparison {
        Comparison::LessThan => Comparison::GreaterThan,
        Comparison::LessThanEquals => Comparison::GreaterThanEquals,
        Comparison::GreaterThan => Comparison::LessThan,
        Comparison::GreaterThanEquals => Comparison::LessThanEquals,
        Comparison::Below => Comparison::Above,
        Comparison::BelowOrEqual => Comparison::AboveOrEqual,
        Comparison::Above => Comparison::Below,
        Comparison::AboveOrEqual => Comparison::BelowOrEqual,
        Comparison::StrictlyEquals
        | Comparison::StrictlyInequals
        | Comparison::LooselyEquals
        | Comparison::LooselyInequals => comparison,
    }
}

/// Put a comparison's constant on the right, where it can be an
/// immediate. This applies both to branches and to boolean results.
fn put_constant_last(graph: &mut Graph, id: NodeId) {
    let [lhs, rhs] = graph.node(id).inputs[..] else {
        return;
    };
    if graph.constant_value(lhs).is_none() || graph.constant_value(rhs).is_some() {
        return;
    }
    let node = &mut graph.nodes[id.index()];
    match &mut node.op {
        Op::Int32Compare { comparison }
        | Op::Float64Compare { comparison }
        | Op::Branch {
            condition: BranchCondition::Int32(comparison) | BranchCondition::Float64(comparison),
            ..
        } => *comparison = mirrored(*comparison),
        Op::TaggedEquals { .. }
        | Op::Branch {
            condition: BranchCondition::TaggedEquals { .. },
            ..
        } => {}
        _ => return,
    }
    node.inputs.swap(0, 1);
}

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

/// The length, storage and capacity loads before a fused bounds check and the element load after it.
/// No instruction may separate them: the storage or counts could change.
fn fuse_checked_load(
    graph: &mut Graph,
    length: NodeId,
    storage: NodeId,
    capacity: NodeId,
    check: NodeId,
    load: NodeId,
) -> bool {
    let Op::LoadElementAt {
        kind: ElementsKind::Packed | ElementsKind::Holey,
    } = graph.node(load).op
    else {
        return false;
    };
    let [data, index, object] = graph.node(load).inputs[..] else {
        unreachable!("an element load has three inputs");
    };
    if storage != data
        || graph.node(storage).op != Op::LoadElementsStorage
        || graph.node(storage).inputs[0] != object
        || graph.node(check).inputs[..] != [index, length, capacity]
        || graph.node(length).op != Op::LoadElementsLength
        || graph.node(capacity).op != Op::LoadElementsCapacity
        || graph.node(length).inputs[0] != object
        || graph.node(capacity).inputs[..] != [storage, object]
        || graph.speculatively_hoisted.contains(&check)
    {
        return false;
    }
    let frame_state = graph.node(check).frame_state;
    let data = &mut graph.nodes[load.index()];
    data.op = Op::LoadElementAtChecked;
    data.inputs.assign(&[object, index]);
    data.frame_state = frame_state;
    true
}

/// Does `value` have at least `bits` trailing zeros? Only look through a
/// few levels of address arithmetic. Wrapping preserves the low bits.
fn aligned(graph: &Graph, value: NodeId, bits: u32, depth: u8) -> bool {
    if depth == 0 {
        return false;
    }
    let aligned_constant = |constant: i32| constant.trailing_zeros() >= bits;
    let node = graph.node(value);
    let aligned_input = |input| aligned(graph, input, bits, depth - 1);
    match node.op {
        Op::Constant(_) => graph.int32_constant(value).is_some_and(aligned_constant),
        Op::Int32ScaledAdd { shift, offset } => {
            aligned_constant(offset)
                && (u32::from(shift) >= bits || aligned_input(node.inputs[0]))
                && aligned_input(node.inputs[1])
        }
        Op::Int32Binary { op } | Op::Int32WrappingBinary { op } => match op {
            BinaryOp::LeftShift => graph
                .int32_constant(node.inputs[1])
                .is_some_and(|n| (n & 31) as u32 >= bits),
            BinaryOp::Mul | BinaryOp::BitwiseAnd => graph.int32_constant(node.inputs[1]).is_some_and(aligned_constant),
            BinaryOp::Add | BinaryOp::Sub => aligned_input(node.inputs[0]) && aligned_input(node.inputs[1]),
            _ => false,
        },
        _ => false,
    }
}

/// Fold a shift or a constant addition into the address of an element.
fn fuse_element_offset(graph: &mut Graph, index: NodeId, access: NodeId) -> bool {
    let node = graph.node(access);
    if node.inputs[1] != index {
        return false;
    }
    let (Op::LoadElementAt { kind } | Op::StoreElementAt { kind }) = node.op else {
        return false;
    };
    let index = graph.node(index);
    let Some(amount) = graph.int32_constant(index.inputs[1]) else {
        return false;
    };
    let base = index.inputs[0];
    let offset = if matches!(index.op, Op::Int32WrappingBinary { op: BinaryOp::Add }) {
        // Indices are zero-extended. Adding a positive offset cannot wrap
        // as a u32 if the base is nonnegative, or all the low bits the
        // offset uses are zero in the base.
        if amount <= 0
            || !(graph.is_non_negative_int32(base) || aligned(graph, base, i32::BITS - amount.leading_zeros(), 4))
        {
            return false;
        }
        let size = match kind {
            ElementsKind::Packed | ElementsKind::Holey => 8,
            ElementsKind::TypedArray(element) => i32::from(element.size()),
        };
        let Some(bytes) = amount.checked_mul(size) else {
            return false;
        };
        ElementOffset::IndexPlusBytes(bytes)
    } else {
        // A typed array index is in bounds, hence nonnegative (the indexable
        // length is at most 2^31). A matching right shift loses no high bits
        // when scaled back up and, with an aligned offset, no low bits either.
        let ElementsKind::TypedArray(element) = kind else {
            return false;
        };
        let bits = element.size().ilog2();
        if bits == 0 || (amount & 31) as u32 != bits || !aligned(graph, base, bits, 4) {
            return false;
        }
        ElementOffset::Bytes
    };
    graph.nodes[access.index()].fold_element_offset(base, offset);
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

fn other_input(graph: &Graph, user: NodeId, input: NodeId) -> Option<NodeId> {
    match graph.node(user).inputs[..] {
        [lhs, rhs] if lhs == input => Some(rhs),
        [lhs, rhs] if rhs == input => Some(lhs),
        _ => None,
    }
}

/// (x << n) >> n sign-extends the low 32 - n bits of x.
fn fuse_sign_extension(graph: &mut Graph, left: NodeId, right: NodeId) -> bool {
    let count = |node| graph.int32_constant(graph.node(node).inputs[1]).map(|n| n & 31);
    if graph.node(right).inputs[0] != left {
        return false;
    }
    let op = match (count(left), count(right)) {
        (Some(24), Some(24)) => Op::Int32SignExtend8,
        (Some(16), Some(16)) => Op::Int32SignExtend16,
        _ => return false,
    };
    let value = graph.node(left).inputs[0];
    let data = &mut graph.nodes[right.index()];
    data.op = op;
    data.inputs.assign(&[value]);
    true
}

fn fuse_scaled_add(graph: &mut Graph, input: NodeId, add: NodeId) -> bool {
    let Some(other) = other_input(graph, add, input) else {
        return false;
    };
    let node = graph.node(input);
    let (index, term) = (node.inputs[0], node.inputs[1]);
    let (shift, offset, base) = if matches!(
        node.op,
        Op::Int32Binary {
            op: BinaryOp::LeftShift
        }
    ) {
        let Some(shift @ 1..=3) = graph.int32_constant(term).map(|amount| (amount & 31) as u8) else {
            return false;
        };
        (shift, 0, other)
    } else {
        // (index + offset) + base or (index + base) + offset.
        let (shift, offset) = match node.op {
            Op::Int32ScaledAdd { shift, offset } => (shift, offset),
            Op::Int32WrappingBinary { op: BinaryOp::Add } => (0, 0),
            _ => unreachable!("only a left shift or a wrapping add can be folded"),
        };
        if let Some(constant) = graph.int32_constant(term) {
            (shift, offset.wrapping_add(constant), other)
        } else if let Some(constant) = graph.int32_constant(other) {
            (shift, offset.wrapping_add(constant), term)
        } else {
            return false;
        }
    };
    let data = &mut graph.nodes[add.index()];
    data.op = Op::Int32ScaledAdd { shift, offset };
    data.inputs.assign(&[index, base]);
    true
}

/// Complementary shifts have disjoint bits, so both OR and XOR of the
/// two are rotations. Look through a few terms of the same operation,
/// as in (x >>> a) ^ (x >>> b) ^ (x << (32 - a)).
fn fuse_rotation(graph: &mut Graph, shift: NodeId, user: NodeId, uses: &[u32], removed: &mut ZoneBitSet) -> bool {
    let left = Op::Int32Binary {
        op: BinaryOp::LeftShift,
    };
    let right = Op::Int32WrappingBinary {
        op: BinaryOp::UnsignedRightShift,
    };
    let data = graph.node(shift);
    let Some(count) = graph.int32_constant(data.inputs[1]) else {
        return false;
    };
    let word = data.inputs[0];
    let complement = 32 - (count & 31);
    let (other, amount) = if data.op == left {
        (right, complement)
    } else {
        (left, count & 31)
    };
    let matches = |id: NodeId| {
        let term = graph.node(id);
        term.op == other
            && uses[id.index()] == 1
            && term.inputs[0] == word
            && graph
                .int32_constant(term.inputs[1])
                .is_some_and(|c| c & 31 == complement)
    };
    let Some(root) = other_input(graph, user, shift) else {
        return false;
    };
    // Bound the work on long chains. Each intermediate result must be
    // private to the chain, including at exits.
    const MAX_DEPTH: usize = 4;
    let mut term = root;
    for _ in 0..MAX_DEPTH {
        let node = graph.node(term);
        if node.op != graph.node(user).op || uses[term.index()] != 1 {
            break;
        }
        if matches(node.inputs[1]) {
            term = node.inputs[1];
            break;
        }
        term = node.inputs[0];
    }
    if !matches(term) {
        return false;
    }
    // For two shifts, replace the OR or XOR itself. In a chain, replace
    // the earlier shift and let the last OR or XOR take the previous one's inputs.
    let rotate = if root == term {
        user
    } else {
        let inputs = &graph.node(root).inputs;
        let inputs = [inputs[0], inputs[1]];
        graph.nodes[user.index()].inputs.assign(&inputs);
        term
    };
    removed.insert(root.index());
    let data = &mut graph.nodes[rotate.index()];
    data.op = Op::Int32RotateRight { amount: amount as u8 };
    data.inputs.assign(&[word]);
    true
}

fn fuse_named_store(graph: &mut Graph, boxed: NodeId, store: NodeId) -> bool {
    let number = graph.node(boxed).inputs[0];
    let data = &mut graph.nodes[store.index()];
    let Op::StoreNamed {
        offset,
        holds_data: true,
    } = data.op
    else {
        return false;
    };
    if data.inputs[1] != boxed {
        return false;
    }
    data.op = Op::StoreBoxedDoubleNamed { offset };
    data.inputs[1] = number;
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

/// Allocate an object with the shape that its first property additions
/// give it. Nothing can see the object or exit between these operations.
/// The stores are then ordinary initializers, which the allocation can
/// absorb when the values are constants.
fn fold_initial_additions(graph: &mut Graph, block: BlockId, position: usize, object: NodeId) {
    let Op::AllocateObject {
        property_count: mut count,
        reserve,
        ..
    } = graph.node(object).op
    else {
        unreachable!();
    };
    if count == reserve {
        return;
    }
    let (block, start) = graph.after_allocation(block, position);
    for &id in &graph.blocks[block.index()].body[start..] {
        let node = &graph.nodes[id.index()];
        if node.op == Op::CellAddress && node.inputs[0] == object {
            continue;
        }
        let Op::AddNamed {
            offset,
            shape,
            property_count,
        } = node.op
        else {
            break;
        };
        if node.inputs[0] != object || offset != count || property_count > reserve {
            break;
        }
        graph.nodes[object.index()].op = Op::AllocateObject {
            shape,
            property_count,
            reserve,
        };
        graph.nodes[id.index()].op = Op::InitializeNamed { offset };
        count = property_count;
    }
}

/// Share the storage of two accesses to existing properties. Leave the
/// owner on every access. Only the first pair needs to insert a load.
fn share_named_storage(graph: &mut Graph, first: NodeId, second: NodeId) -> Option<NodeId> {
    let [object, .., address] = graph.node(first).inputs[..] else {
        return None;
    };
    let [other, .., cell] = graph.node(second).inputs[..] else {
        return None;
    };
    if object != other || graph.node(cell).repr != Some(Repr::Pointer) {
        return None;
    }
    let storage = graph.node(address);
    if storage.op == Op::LoadNamedStorage && storage.inputs[1] == cell {
        *graph.nodes[second.index()].inputs.last_mut().unwrap() = address;
        return None;
    }
    if address != cell {
        return None;
    }
    let load = graph.add(Op::LoadNamedStorage, &[object, cell], Some(Repr::Pointer));
    for access in [first, second] {
        *graph.nodes[access.index()].inputs.last_mut().unwrap() = load;
    }
    Some(load)
}

pub fn run(graph: &mut Graph, work: &Zone) {
    // Count uses (including frame states) only for graphs with a candidate.
    let mut tables = None;
    let mut body = ZoneVec::new_in(work);
    for index in 0..graph.blocks.len() {
        let mut copied = 0;
        let mut last_named = None;
        if let Some(control) = graph.blocks[index].control {
            put_constant_last(graph, control);
        }
        // Start from adjacent instructions. A rotation can also fold a shift earlier in a chain.
        for position in 0..graph.blocks[index].body.len() {
            let block = &graph.blocks[index];
            let input = block.body[position];
            let Some(user) = block.body.get(position + 1).copied().or(block.control) else {
                continue;
            };
            let fuse = match (&graph.node(input).op, &graph.node(user).op) {
                (Op::LoadNamed { .. } | Op::StoreNamed { .. } | Op::StoreBoxedDoubleNamed { .. }, _) => {
                    // A read-modify-write often has checks and arithmetic in
                    // between. Nothing may move or replace the storage.
                    if let Some(first) = last_named.replace(position)
                        && block.body[first + 1..position].iter().all(|&id| {
                            let properties = graph.node(id).op.properties();
                            !properties.is_call && properties.has_no_effects()
                        })
                        && let Some(storage) = share_named_storage(graph, block.body[first], input)
                    {
                        body.extend_from_slice(&graph.blocks[index].body[copied..first]);
                        body.push(storage);
                        copied = first;
                    }
                    continue;
                }
                (Op::AllocateObject { .. }, _) => {
                    fold_initial_additions(graph, BlockId::from_index(index), position, input);
                    continue;
                }
                (Op::Int32Compare { .. } | Op::Float64Compare { .. } | Op::TaggedEquals { .. }, _) => {
                    put_constant_last(graph, input);
                    continue;
                }
                (
                    Op::Int32Binary {
                        op: BinaryOp::LeftShift,
                    }
                    | Op::Int32WrappingBinary {
                        op: BinaryOp::UnsignedRightShift,
                    },
                    Op::Int32Binary {
                        op: BinaryOp::BitwiseOr | BinaryOp::BitwiseXor,
                    },
                ) => {
                    let (uses, removed) = tables
                        .get_or_insert_with(|| (count_uses(graph, work), ZoneBitSet::new_in(graph.nodes.len(), work)));
                    if uses[input.index()] == 1 && fuse_rotation(graph, input, user, uses, removed) {
                        removed.insert(input.index());
                    }
                    continue;
                }
                (
                    Op::Int32Binary {
                        op: BinaryOp::LeftShift,
                    },
                    Op::Int32Binary {
                        op: BinaryOp::RightShift,
                    },
                ) => fuse_sign_extension,
                (
                    Op::Int32Binary {
                        op: BinaryOp::RightShift,
                    }
                    | Op::Int32WrappingBinary {
                        op: BinaryOp::UnsignedRightShift | BinaryOp::Add,
                    },
                    Op::LoadElementAt { .. } | Op::StoreElementAt { .. },
                ) => fuse_element_offset,
                (Op::Uint32Min, _) => fuse_bounds,
                (Op::BoxFloat64, Op::StoreNamed { .. }) => fuse_named_store,
                (Op::CheckNumber, Op::Float64ToInt32) => fuse_number_conversion,
                (
                    Op::Int32Binary {
                        op: BinaryOp::LeftShift,
                    }
                    | Op::Int32WrappingBinary { op: BinaryOp::Add }
                    | Op::Int32ScaledAdd { .. },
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
                    && let [.., length, storage, capacity] = body[..position]
                    && let Some(&load) = body.get(position + 2)
                    && uses[storage.index()] == 2
                    && uses[length.index()] == 1
                    && uses[capacity.index()] == 1
                    && fuse_checked_load(graph, length, storage, capacity, user, load)
                {
                    removed.insert(length.index());
                    removed.insert(capacity.index());
                    removed.insert(storage.index());
                    removed.insert(user.index());
                }
            }
        }
        if !body.is_empty() {
            let original = &mut graph.blocks[index].body;
            body.extend_from_slice(&original[copied..]);
            original.assign(&body);
            body.clear();
        }
    }
    if let Some((_, removed)) = tables {
        edit::remove_body_nodes(graph, &removed);
    }
}
