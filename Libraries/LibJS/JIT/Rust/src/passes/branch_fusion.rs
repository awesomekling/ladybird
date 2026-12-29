/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Branch fusion: a branch on a comparison that nothing else uses compares
//! the comparison's inputs itself, so code generation emits a compare and a
//! conditional jump instead of materializing a boolean and testing it.
//!
//! A comparison that only branches use, wherever they are, fuses with each
//! of them if at most one of its inputs is no constant: comparisons are pure
//! and their inputs dominate every branch on their result, so each branch
//! compares the same values again. That input then lives up to the last
//! branch, where the boolean lived, so no more values are live at any point
//! than before.
//!
//! A block that only branches on a phi of booleans (where an instruction's
//! paths join, like those of a comparison) hands the branch to its
//! predecessors first: each branches on its own boolean, or jumps where it
//! is a constant or a branch before it decides it, so that its comparison
//! fuses with the branch there. So does a block that only branches on a
//! boolean from before its one predecessor jumps to it, like one that follows
//! an inlined call. A truthiness test on a tagged phi can also move to
//! its predecessors if at most one still needs the test.

use super::edit;
use super::simplify::constant_truthiness;
use crate::ir::Block;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

/// Count uses by nodes, and by each distinct frame state once. Fusion
/// only needs to know whether any frame state needs the value.
pub(super) fn count_uses<'w>(graph: &Graph, work: &'w Zone) -> ZoneVec<'w, u32> {
    let mut uses = ZoneVec::from_elem_in(0u32, graph.nodes.len(), work);
    let seen = work.alloc_slice_fill(graph.frame_states.len(), false);
    for block in &graph.blocks {
        for node in block.nodes() {
            let data = graph.node(node);
            for &input in &data.inputs {
                uses[input.index()] += 1;
            }
            if let Some(frame) = data.frame_state
                && !seen[frame.index()]
            {
                // Several exits in an inlined call can share the caller's
                // frame state. Stop at the first frame already counted.
                for id in graph.frame_state_chain(frame) {
                    if seen[id.index()] {
                        break;
                    }
                    seen[id.index()] = true;
                    for &(_, value) in &graph.frame_state(id).values {
                        uses[value.index()] += 1;
                    }
                }
                for object in graph.virtual_objects(frame, work) {
                    for &value in &graph.node(object).inputs {
                        uses[value.index()] += 1;
                    }
                }
            }
        }
    }
    uses
}

/// How many branches on booleans test each node.
fn count_boolean_branch_uses<'w>(graph: &Graph, work: &'w Zone) -> ZoneVec<'w, u32> {
    let mut uses = ZoneVec::from_elem_in(0u32, graph.nodes.len(), work);
    for block in &graph.blocks {
        let Some(control) = block.control else {
            continue;
        };
        if let Op::Branch {
            condition: BranchCondition::Bool,
            ..
        } = graph.node(control).op
        {
            uses[graph.node(control).inputs[0].index()] += 1;
        }
    }
    uses
}

/// The truth of `condition` in `block`, if constant or a branch decides it there:
/// a branch on it that one side reaches `block` from, through blocks of one
/// predecessor each (like the true side of an `||`, which tests the same
/// boolean again where the paths join).
fn decided_truth(graph: &Graph, block: BlockId, condition: NodeId) -> Option<bool> {
    if let Some(bits) = graph.constant_value(condition) {
        return constant_truthiness(bits, graph.node(condition).repr?);
    }
    let mut block = block;
    // NB: Blocks of one predecessor each form a cycle only where no entry
    //     reaches them, so a walk longer than the blocks gives up.
    for _ in 0..graph.blocks.len() {
        let [predecessor] = graph.block(block).predecessors.as_slice() else {
            return None;
        };
        let control = graph.control(*predecessor);
        if let Op::Branch {
            condition: BranchCondition::Bool | BranchCondition::Truthy,
            if_true,
            if_false,
        } = control.op
            && control.inputs[0] == condition
            && if_true != if_false
        {
            return Some(if_true == block);
        }
        block = *predecessor;
    }
    None
}

/// A block that only branches on a single-use phi hands the branch to
/// each predecessor, on its own input of the phi. Where that decides the
/// branch, the predecessor jumps to the target directly. A block without
/// phis can hand its branch to its sole predecessor.
fn thread_truth_tests(graph: &mut Graph, uses: &[u32], work: &Zone) -> bool {
    let block_count = graph.blocks.len();
    // NB: A block whose jump becomes a branch gets the two blocks of its edges. It then jumps nowhere, so it gets
    //     no more.
    let mut new_blocks: ZoneVec<Option<[BlockId; 2]>> = ZoneVec::from_elem_in(None, block_count, work);
    let mut threaded = ZoneBitSet::new_in(block_count, work);
    let mut incoming = ZoneVec::new_in(work);
    // Work backwards: threading a branch across a jump can expose a branch on a boolean phi.
    for block in (0..block_count).rev() {
        let data = &graph.blocks[block];
        let Some(control) = data.control else {
            continue;
        };
        let Op::Branch {
            condition: test @ (BranchCondition::Bool | BranchCondition::Truthy),
            if_true,
            if_false,
        } = graph.node(control).op
        else {
            continue;
        };
        let condition = graph.node(control).inputs[0];
        let inputs = match data.phis.as_slice() {
            [phi] if *phi == condition && uses[phi.index()] == 1 => graph.node(*phi).inputs.as_slice(),
            [] if data.predecessors.len() == 1 => core::slice::from_ref(&condition),
            _ => continue,
        };
        let block_id = BlockId::from_index(block);
        let jumps_here = |predecessor: &BlockId| {
            graph.control(*predecessor).op == Op::Jump { target: block_id } && predecessor.index() < block
        };
        if !data.body.is_empty()
            || data.is_loop_header
            || if_true.index() <= block
            || if_false.index() <= block
            || !data.predecessors.iter().all(jumps_here)
        {
            continue;
        }
        incoming.clear();
        for (&predecessor, &input) in data.predecessors.iter().zip(inputs) {
            incoming.push((predecessor, input, decided_truth(graph, predecessor, input)));
        }
        // Do not duplicate the type dispatch and helper of a tagged test.
        if test == BranchCondition::Truthy && incoming.iter().filter(|(_, _, truth)| truth.is_none()).nth(1).is_some() {
            continue;
        }
        for &(predecessor, input, truth) in &incoming {
            let predecessor_control = graph.control_id(predecessor);
            if let Some(truth) = truth {
                let target = if truth { if_true } else { if_false };
                edit::make_jump(graph, predecessor_control, target);
                add_predecessor(graph, target, predecessor, block_id);
                continue;
            }
            // A single predecessor can take over the branch and both of its edges.
            if incoming.len() == 1 {
                graph.blocks[predecessor.index()].control = Some(control);
                graph.nodes[control.index()].inputs.assign(&[input]);
                for target in [if_true, if_false] {
                    add_predecessor(graph, target, predecessor, block_id);
                }
                continue;
            }
            let is_cold = graph.block(predecessor).is_cold;
            let edges = [if_true, if_false].map(|target| {
                let edge = graph.add_block(Block {
                    predecessors: graph.list(&[predecessor]),
                    is_cold,
                    ..graph.new_block()
                });
                let jump = graph.add(Op::Jump { target }, &[], None);
                graph.blocks[edge.index()].control = Some(jump);
                add_predecessor(graph, target, edge, block_id);
                edge
            });
            let data = &mut graph.nodes[predecessor_control.index()];
            data.op = Op::Branch {
                condition: test,
                if_true: edges[0],
                if_false: edges[1],
            };
            data.inputs.assign(&[input]);
            assert!(
                new_blocks[predecessor.index()].is_none(),
                "a block gets the blocks of one branch"
            );
            new_blocks[predecessor.index()] = Some(edges);
        }
        // NB: Nothing reaches the block anymore.
        for target in [if_true, if_false] {
            remove_predecessor(graph, target, block_id);
        }
        threaded.insert(block);
    }
    if threaded.is_empty() {
        return false;
    }
    // NB: The new blocks follow their predecessor, before their targets. Keep the edges of a predecessor that
    //     was itself threaded, since its predecessors now go to those edges.
    let mut order = ZoneVec::with_capacity_in(graph.blocks.len(), work);
    for (block, edges) in new_blocks.into_iter().enumerate() {
        if !threaded.contains(block) {
            order.push(BlockId::from_index(block));
        }
        if let Some(edges) = edges {
            order.extend(edges);
        }
    }
    graph.reorder_blocks(&order, work);
    // NB: Where every predecessor jumps to the same target, nothing reaches
    //     the other target anymore.
    edit::remove_unreachable_blocks(graph, work);
    true
}

/// Removes `predecessor` from the predecessors of `target`, and its inputs
/// from the phis of `target`.
fn remove_predecessor(graph: &mut Graph, target: BlockId, predecessor: BlockId) {
    let index = graph
        .block(target)
        .predecessors
        .iter()
        .position(|block| *block == predecessor)
        .expect("the threaded block is a predecessor of its targets");
    graph.blocks[target.index()].predecessors.remove(index);
    for phi in &graph.blocks[target.index()].phis {
        graph.nodes[phi.index()].inputs.remove(index);
    }
}

/// Makes `predecessor` a predecessor of `target`, with the inputs to its
/// phis that `like` (a predecessor of it already) gives them.
fn add_predecessor(graph: &mut Graph, target: BlockId, predecessor: BlockId, like: BlockId) {
    let index = graph
        .block(target)
        .predecessors
        .iter()
        .position(|block| *block == like)
        .expect("the target is a successor of the threaded block");
    graph.blocks[target.index()].predecessors.push(predecessor);
    for phi in &graph.blocks[target.index()].phis {
        let input: NodeId = graph.nodes[phi.index()].inputs[index];
        graph.nodes[phi.index()].inputs.push(input);
    }
}

pub fn run(graph: &mut Graph, work: &Zone) {
    let can_fuse = graph.blocks.iter().any(|block| {
        block.control.is_some_and(|control| match graph.node(control).op {
            Op::Branch {
                condition: BranchCondition::Bool,
                ..
            } => true,
            Op::Branch {
                condition: BranchCondition::Truthy,
                ..
            } => block.body.is_empty() && block.phis.as_slice() == graph.node(control).inputs.as_slice(),
            _ => false,
        })
    });
    if !can_fuse {
        return;
    }
    // NB: Threading moves the uses of each phi's inputs to the branches.
    let mut uses = count_uses(graph, work);
    if thread_truth_tests(graph, &uses, work) {
        // NB: Fusion removes comparisons whose uses are all branches, so it
        //     counts them again, without the blocks threading dropped.
        uses = count_uses(graph, work);
    }
    let branch_uses = count_boolean_branch_uses(graph, work);
    let count = graph.nodes.len();
    let mut removed = ZoneBitSet::new_in(count, work);
    for block in 0..graph.blocks.len() {
        let control = graph.control_id(BlockId::from_index(block));
        let Op::Branch {
            condition: BranchCondition::Bool,
            if_true,
            if_false,
        } = graph.node(control).op
        else {
            continue;
        };
        let comparison = graph.node(control).inputs[0];
        // NB: Only branches may use the comparison, so that the boolean goes
        //     away. A comparison in the branch's block keeps its inputs alive
        //     no longer than to its end; elsewhere, it may keep one input
        //     alive in place of the boolean, but not two.
        let constant = |input: &NodeId| graph.constant_value(*input).is_some();
        let only_branches = uses[comparison.index()] == branch_uses[comparison.index()];
        let in_block = uses[comparison.index()] == 1 && graph.blocks[block].body.contains(&comparison);
        let variable_inputs = graph
            .node(comparison)
            .inputs
            .iter()
            .filter(|input| !constant(input))
            .count();
        if !only_branches || (!in_block && variable_inputs > 1) {
            continue;
        }
        let condition = match graph.node(comparison).op {
            Op::Int32Compare { comparison } => BranchCondition::Int32(comparison),
            Op::Float64Compare { comparison } => BranchCondition::Float64(comparison),
            Op::TaggedEquals { equal } => BranchCondition::TaggedEquals { equal },
            _ => continue,
        };
        let [lhs, rhs] = graph.node(comparison).inputs[..] else {
            unreachable!("comparisons have two inputs");
        };
        let data = &mut graph.nodes[control.index()];
        data.op = Op::Branch {
            condition,
            if_true,
            if_false,
        };
        data.inputs.assign(&[lhs, rhs]);
        removed.insert(comparison.index());
    }
    edit::remove_body_nodes(graph, &removed);
}
