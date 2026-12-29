/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Bounds check elimination: bounds checks of indices whose ranges are
//! known to be within the count go away.
//! Checks of both ends of a power-of-two group, like the four components
//! of a pixel starting at i * 4, can instead check the base once against
//! the count rounded down to whole groups.
//!
//! The ranges come from loop induction variables and from int32 arithmetic
//! on them. An induction variable is a loop header phi that starts at a
//! value of known range and grows by a constant step on every iteration,
//! where the back edge is only taken while the grown value compares below a
//! constant bound, like the counters of loops that test at their bottom
//! (`do { ... } while (++i != 1024)`). Its values then lie between its
//! start and the bound. Even without a known bound, a checked increment
//! preserves the lower bound of the start, and a checked decrement the
//! upper bound. Arithmetic on values of known ranges has a known
//! range where it cannot overflow. The results of checked arithmetic
//! also exclude overflowing values, since they exit.
//!
//! The pass runs after loop invariant code motion, which gives every loop
//! one entry: a header phi's first input comes from outside the loop, and
//! its others over back edges. Merges of values from outside the loop, like
//! the starts of a counter that the function entry and an on-stack
//! replacement entry bring, are in the range of all their inputs.
//!
//! The counter an on-stack replacement entry finds in the frame could be
//! anything. Where the entry checks it to be an int32, it is checked to be
//! below the loop's bound there too, once, unless such a check exited there
//! before: the loop keeps it below the bound anyway. Those checks are only
//! added where a bounds check, a rewritten shift or a simplified arithmetic
//! operation relies on them, including through the counts of
//! the bounds checks that bound its operands.
//!
//! With the same ranges, `((x << k) + c) >> k` becomes `x + (c >> k)` where
//! nothing overflows and `c` is a multiple of 2^k, like the index arithmetic
//! of asm.js heap accesses.
//!
//! Additions, subtractions and multiplications whose operands' ranges keep
//! the result an int32 (and, for multiplications, from being -0) stop
//! checking for that, like `(a & 0x3fff) * (b >> 14)` and the `i + 1` after
//! an access at `i`. Besides the ranges above, the ranges of operands come
//! from masks and shifts of any int32, from the elements of small integer
//! typed arrays, and from the bounds checks of
//! accesses (and the branches on an index being in bounds) that dominate
//! the operation: an index is below the elements' count there.
//! Signed comparisons also bound their inputs. For example, on the true
//! arm of i < n, i cannot be INT32_MAX.
//! Even when a product might overflow, ranges can still rule out -0.

use ak::Zone;
use ak::ZoneVec;

use super::dominators::Dominators;
use super::edit::Replacements;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::ElementOffset;
use crate::ir::ElementsKind;
use crate::ir::Graph;
use crate::ir::Node;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypedArrayElement;
use ak::ZoneBitSet;
use ak::ZoneMap;

/// The inclusive range of an int32 value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    min: i64,
    max: i64,
}

impl Range {
    /// Every int32.
    const INT32: Self = Self {
        min: i32::MIN as i64,
        max: i32::MAX as i64,
    };

    fn new(min: i64, max: i64) -> Option<Self> {
        (i64::from(i32::MIN) <= min && min <= max && max <= i64::from(i32::MAX)).then_some(Self { min, max })
    }

    fn intersection(self, other: Self) -> Option<Self> {
        Self::new(self.min.max(other.min), self.max.min(other.max))
    }

    fn contains(self, value: i64) -> bool {
        self.min <= value && value <= self.max
    }

    /// Mathematical bounds before checking for overflow. Even a product
    /// of two int32s fits in i64.
    fn arithmetic(self, op: BinaryOp, rhs: Self) -> (i64, i64) {
        match op {
            BinaryOp::Add => (self.min + rhs.min, self.max + rhs.max),
            BinaryOp::Sub => (self.min - rhs.max, self.max - rhs.min),
            BinaryOp::Mul => {
                let products = [
                    self.min * rhs.min,
                    self.min * rhs.max,
                    self.max * rhs.min,
                    self.max * rhs.max,
                ];
                (*products.iter().min().unwrap(), *products.iter().max().unwrap())
            }
            _ => unreachable!("only additions, subtractions and multiplications have arithmetic bounds"),
        }
    }
}

/// Ranges that follow from the operation alone. The filter for arithmetic
/// worth analyzing must recognize the same inputs as the range analysis.
fn fixed_range(op: &Op) -> Option<Range> {
    let (min, max) = op.fixed_int32_range()?;
    Some(Range {
        min: i64::from(min),
        max: i64::from(max),
    })
}

/// A loop accessing a fixed number of elements from a variable byte offset.
struct LoopAccess {
    header: BlockId,
    check: NodeId,
    base: NodeId,
    shift: NodeId,
    counter: NodeId,
    limit: i32,
}

struct Counter {
    step: i64,
    exits_on_overflow: bool,
    /// The comparison with a constant on the back edge of an increasing counter.
    bound: Option<(Comparison, i64)>,
}

struct Ranges<'a, 'd> {
    graph: &'a Graph<'a>,
    dominators: &'a Dominators<'d>,
    /// The block of each phi.
    phi_blocks: &'a ZoneMap<'a, NodeId, BlockId>,
    /// The ranges of entering counters that checks added where they enter
    /// would give them.
    assumed: &'a ZoneMap<'a, NodeId, Range>,
    known: ZoneMap<'a, NodeId, Option<Range>>,
}

impl Ranges<'_, '_> {
    fn of(&mut self, value: NodeId) -> Option<Range> {
        // A constant needs no entry in the range cache.
        if self.graph.node(value).repr != Some(Repr::Int32) {
            return None;
        }
        if let Some(constant) = self.constant(value) {
            return Range::new(constant, constant);
        }
        if let Some(range) = self.assumed.get(&value) {
            return Some(*range);
        }
        if let Some(range) = self.known.get(&value) {
            return *range;
        }
        // NB: Cycles through phis that are no induction variables have no
        //     range; a phi in progress has none until it is done.
        self.known.insert(value, None);
        let range = self.compute(value);
        self.known.insert(value, range);
        range
    }

    fn constant(&self, value: NodeId) -> Option<i64> {
        self.graph.int32_constant(value).map(i64::from)
    }

    fn compute(&mut self, value: NodeId) -> Option<Range> {
        let node = self.graph.node(value);
        // NB: A value past its bounds check is below the count, and other
        //     refinements keep the range of what they refine.
        if bounds_index(&node.op) {
            let index = self.of(node.inputs[0]);
            return self.below_count(index, node.inputs[1]);
        }
        if let Some(refined) = node.op.refined_input() {
            return self.of(node.inputs[refined]);
        }
        match node.op {
            Op::Phi if self.is_merge(value) => {
                let mut range: Option<Range> = None;
                for input in node.inputs.iter().copied() {
                    let input = self.of(input)?;
                    range = Some(match range {
                        None => input,
                        Some(range) => Range::new(range.min.min(input.min), range.max.max(input.max))?,
                    });
                }
                range
            }
            Op::Phi => self.induction_variable(value),
            Op::Int32Binary { op } | Op::Int32WrappingBinary { op } => {
                let (lhs, rhs) = (node.inputs[0], node.inputs[1]);
                match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                        let lhs = self.of(lhs).unwrap_or(Range::INT32);
                        let rhs = self.of(rhs).unwrap_or(Range::INT32);
                        let (min, max) = lhs.arithmetic(op, rhs);
                        // Checked operations exit on overflow. For example, x - 4
                        // can produce at most INT32_MAX - 4, even for an unknown x.
                        if matches!(node.op, Op::Int32Binary { .. }) {
                            Range::new(min.max(Range::INT32.min), max.min(Range::INT32.max))
                        } else {
                            Range::new(min, max)
                        }
                    }
                    BinaryOp::LeftShift => {
                        let (lhs, shift) = (self.of(lhs)?, self.constant(rhs)? & 31);
                        Range::new(lhs.min << shift, lhs.max << shift)
                    }
                    BinaryOp::RightShift => {
                        let shift = self.constant(rhs)? & 31;
                        let lhs = self.of(lhs).unwrap_or(Range::INT32);
                        Range::new(lhs.min >> shift, lhs.max >> shift)
                    }
                    // NB: Shifting any int32 right as an unsigned number by
                    //     at least one leaves a non-negative int32.
                    BinaryOp::UnsignedRightShift => {
                        let shift = self.constant(rhs)? & 31;
                        match self.of(lhs) {
                            Some(lhs) if lhs.min >= 0 => Range::new(lhs.min >> shift, lhs.max >> shift),
                            _ if shift > 0 => Range::new(0, i64::from(u32::MAX) >> shift),
                            _ => None,
                        }
                    }
                    BinaryOp::BitwiseAnd => {
                        let mask = self.constant(rhs).filter(|mask| *mask >= 0)?;
                        match self.of(lhs) {
                            Some(lhs) if lhs.min >= 0 => Range::new(0, lhs.max.min(mask)),
                            _ => Range::new(0, mask),
                        }
                    }
                    _ => None,
                }
            }
            // NB: The smaller of two values as unsigned numbers is at most
            //     the one that is not negative.
            Op::Uint32Min => {
                let (lhs, rhs) = (self.of(node.inputs[0]), self.of(node.inputs[1]));
                [lhs, rhs]
                    .into_iter()
                    .flatten()
                    .filter(|range| range.min >= 0)
                    .map(|range| range.max)
                    .min()
                    .and_then(|max| Range::new(0, max))
            }
            _ => fixed_range(&node.op),
        }
    }

    /// The range of `index` (of range `range`, if it has one) where it is
    /// below `count` as unsigned numbers, which a bounds check made it. A
    /// count of unknown range leaves the range of the index.
    fn below_count(&mut self, range: Option<Range>, count: NodeId) -> Option<Range> {
        let count = match self.constant(count) {
            Some(count) => Range::new(count, count)?,
            None => match self.of(count).filter(|count| count.min >= 0) {
                Some(count) => count,
                None => return range,
            },
        };
        let below = Range::new(0, count.max - 1)?;
        match range {
            Some(range) => range.intersection(below),
            None => Some(below),
        }
    }

    /// The input to a left shift by the given effective amount.
    fn shifted_input(&self, scaled: NodeId, amount: i64) -> Option<NodeId> {
        let node = self.graph.node(scaled);
        match node.op {
            Op::Int32Binary {
                op: BinaryOp::LeftShift,
            }
            | Op::Int32WrappingBinary {
                op: BinaryOp::LeftShift,
            } if self.constant(node.inputs[1])? & 31 == amount => Some(node.inputs[0]),
            _ => None,
        }
    }

    /// For `((x << k) + c) >> k` and `(x << k) >> k` where nothing can
    /// overflow and `c` is a multiple of 2^k: `x` and `c >> k`, which it is.
    fn unscaled(&mut self, shift: NodeId) -> Option<(NodeId, i64)> {
        let node = self.graph.node(shift);
        let amount = self.constant(node.inputs[1])? & 31;
        let shifted = self.graph.node(node.inputs[0]);
        let (scaled, offset) = match shifted.op {
            Op::Int32Binary { op: BinaryOp::Add } | Op::Int32WrappingBinary { op: BinaryOp::Add } => {
                (shifted.inputs[0], self.constant(shifted.inputs[1])?)
            }
            _ => (node.inputs[0], 0),
        };
        if offset % (1 << amount) != 0 {
            return None;
        }
        let input = self.shifted_input(scaled, amount)?;
        // NB: Known ranges of the shifted value and the sum mean neither
        //     overflowed.
        self.of(scaled)?;
        self.of(node.inputs[0])?;
        Some((input, offset >> amount))
    }

    /// Split an in-bounds index into a zero-extended base and a byte offset.
    fn element_offset(&mut self, index: NodeId, range: Range, size: u8) -> Option<(NodeId, i32)> {
        let index = self.graph.unrefined(index);
        let (base, offset) = match self.graph.node(index).op {
            Op::Int32Binary {
                op: BinaryOp::RightShift,
            } => self.unscaled(index)?,
            _ => base_and_offset(self.graph, index),
        };
        // Even for wrapping arithmetic, index - offset is exactly the
        // zero-extended base if it fits in u32. It cannot exceed u32::MAX
        // since index and the encodable offset both fit in i32.
        if offset == 0 || range.min < offset {
            return None;
        }
        Some((base, i32::try_from(offset * i64::from(size)).ok()?))
    }

    /// For `(base + (i << k)) >> k`, checking that `base >> k` is
    /// unsigned below `count - max(i)` covers every iteration. Even
    /// for unaligned bases the byte sum is then in `[0, count * 2^k)`,
    /// so neither the shift nor the addition can overflow int32.
    fn loop_access(&mut self, header: BlockId, check: NodeId, count: i64) -> Option<LoopAccess> {
        let graph = self.graph;
        let index = graph.node(graph.node(check).inputs[0]);
        if !matches!(
            index.op,
            Op::Int32Binary {
                op: BinaryOp::RightShift
            }
        ) {
            return None;
        }
        let shift = graph.unrefined(index.inputs[1]);
        let amount = self.constant(shift)? & 31;
        let sum = graph.node(index.inputs[0]);
        if count <= 0 || count << amount > 1 << 31 || !matches!(sum.op, Op::Int32WrappingBinary { op: BinaryOp::Add }) {
            return None;
        }
        let base = sum.inputs[0];
        let counter = self.shifted_input(sum.inputs[1], amount)?;
        if self.phi_blocks.get(&counter) != Some(&header) {
            return None;
        }
        self.counter(counter)?;
        let range = self.of(counter)?;
        if range.min < 0 || range.max >= count {
            return None;
        }
        let entry = graph.block(header).predecessors[0];
        if *graph.successors(entry) != [header]
            || !(self.phi_blocks.get(&base) == Some(&entry) || graph.block(entry).body.contains(&base))
        {
            return None;
        }
        Some(LoopAccess {
            header,
            check,
            base,
            shift,
            counter,
            limit: (count - range.max) as i32,
        })
    }

    /// Whether `predecessor` reaches `block` over a back edge.
    fn is_back_edge(&self, predecessor: BlockId, block: BlockId) -> bool {
        self.dominators.dominates(block, predecessor)
    }

    /// Whether `phi` merges values that no back edge brings.
    fn is_merge(&self, phi: NodeId) -> bool {
        self.phi_blocks.get(&phi).is_some_and(|block| {
            self.graph
                .block(*block)
                .predecessors
                .iter()
                .all(|predecessor| !self.is_back_edge(*predecessor, *block))
        })
    }

    /// How the loop header phi `phi` changes from one iteration to the next.
    fn counter(&self, phi: NodeId) -> Option<Counter> {
        let block = *self.phi_blocks.get(&phi)?;
        let inputs = &self.graph.node(phi).inputs;
        let predecessors = &self.graph.block(block).predecessors;
        if inputs.len() != 2 || self.is_back_edge(predecessors[0], block) || !self.is_back_edge(predecessors[1], block)
        {
            return None;
        }
        let (step, exits_on_overflow) = self.graph.int32_step(phi, inputs[1])?;
        let bound = if step > 0 {
            self.back_edge_condition(predecessors[1], phi, self.graph.unrefined(inputs[1]), step)
        } else {
            None
        };
        Some(Counter {
            step,
            exits_on_overflow,
            bound,
        })
    }

    /// The range of the loop header phi `phi`, if it is an induction variable.
    fn induction_variable(&mut self, phi: NodeId) -> Option<Range> {
        let counter = self.counter(phi)?;
        let step = counter.step;
        let start = self.of(self.graph.node(phi).inputs[0])?;
        // A checked update cannot wrap past the start of the counter.
        let Some((comparison, bound)) = counter.bound else {
            if !counter.exits_on_overflow {
                return None;
            }
            return if step > 0 {
                Range::new(start.min, Range::INT32.max)
            } else {
                Range::new(Range::INT32.min, start.max)
            };
        };
        // NB: The phi's values are its start, and grown values for which the
        //     back edge was taken.
        let last = match comparison {
            Comparison::LessThan => bound - 1,
            Comparison::LessThanEquals => bound,
            // NB: A loop until the grown value equals the bound only stops
            //     there if it steps on it.
            Comparison::StrictlyInequals | Comparison::LooselyInequals
                if start.max < bound && (step == 1 || (start.min == start.max && (bound - start.min) % step == 0)) =>
            {
                bound - step
            }
            _ => return None,
        };
        let max = start.max.max(last);
        // A wrapping increment must not overflow even on the last iteration.
        if !counter.exits_on_overflow {
            Range::new(max, max + step)?;
        }
        Range::new(start.min, max)
    }

    /// The comparison and constant bound of the grown value `next` under
    /// which the back edge from `source` is taken: `source` only jumps to
    /// the header, after a branch on the counter before or after its step.
    fn back_edge_condition(&self, source: BlockId, phi: NodeId, next: NodeId, step: i64) -> Option<(Comparison, i64)> {
        if !matches!(self.graph.control(source).op, Op::Jump { .. }) {
            return None;
        }
        let [branch_block] = self.graph.block(source).predecessors[..] else {
            return None;
        };
        let branch = self.graph.int32_branch(branch_block)?;
        let bound = self.constant(branch.rhs)?;
        let comparison = if branch.if_true == source {
            branch.comparison
        } else if branch.if_false == source {
            match branch.comparison {
                Comparison::GreaterThanEquals => Comparison::LessThan,
                Comparison::GreaterThan => Comparison::LessThanEquals,
                Comparison::StrictlyEquals => Comparison::StrictlyInequals,
                Comparison::LooselyEquals => Comparison::LooselyInequals,
                _ => return None,
            }
        } else {
            return None;
        };
        if branch.lhs == next {
            return Some((comparison, bound));
        }
        // A loop testing i < limit at its head takes the back edge with
        // i + step < limit + step. Include the final, failing iteration
        // in the range of the phi. The update must not wrap.
        if branch.lhs == phi
            && matches!(comparison, Comparison::LessThan | Comparison::LessThanEquals)
            && bound + step <= Range::INT32.max
        {
            return Some((comparison, bound + step));
        }
        None
    }
}

/// Walk back from all simplified operations to the entering counters
/// whose ranges we assumed. These are the only counters that need guards.
fn dependencies<'w>(
    graph: &Graph,
    assumed: &ZoneMap<NodeId, Range>,
    pending: &mut ZoneVec<NodeId>,
    work: &'w Zone,
) -> ZoneBitSet<'w> {
    let mut visited = ZoneBitSet::new_in(graph.nodes.len(), work);
    while let Some(value) = pending.pop() {
        if visited.contains(value.index()) {
            continue;
        }
        visited.insert(value.index());
        if !assumed.contains_key(&value) {
            pending.extend(graph.node(value).inputs.iter().copied());
        }
    }
    visited
}

/// Split an index of the form x + k or x - k into the base and the
/// signed offset. Use i64 so the offset for x - i32::MIN fits too.
fn base_and_offset(graph: &Graph, index: NodeId) -> (NodeId, i64) {
    let node = graph.node(index);
    match node.op {
        Op::Int32Binary { op } | Op::Int32WrappingBinary { op }
            if matches!(op, BinaryOp::Add | BinaryOp::Sub)
                && let Some(offset) = graph.int32_constant(node.inputs[1]) =>
        {
            let offset = i64::from(offset);
            (
                graph.unrefined(node.inputs[0]),
                if op == BinaryOp::Add { offset } else { -offset },
            )
        }
        _ => (index, 0),
    }
}

/// The number of elements in a power-of-two group indexed by i * size.
fn group_size(graph: &Graph, index: NodeId) -> Option<u32> {
    let node = graph.node(index);
    let (Op::Int32Binary { op } | Op::Int32WrappingBinary { op }) = node.op else {
        return None;
    };
    let size = match op {
        BinaryOp::Mul => graph.int32_constant(node.inputs[1])?.unsigned_abs(),
        BinaryOp::LeftShift => 1u32 << (graph.int32_constant(node.inputs[1])? & 31),
        _ => return None,
    };
    (size > 1 && size.is_power_of_two()).then_some(size)
}

#[derive(Clone, Copy)]
struct CheckedIndex {
    block: BlockId,
    base: NodeId,
    range: Range,
    /// The already computed `base >> shift`, if one of the checks used it.
    shifted: Option<(NodeId, u8)>,
}

impl CheckedIndex {
    fn dominates(&self, graph: &Graph, dominators: &mut Dominators, block: BlockId) -> bool {
        if self.block == block {
            return true;
        }
        dominators.ensure_numbered(graph);
        dominators.dominates(self.block, block)
    }

    /// (base + k) >> s is (base >> s) + (k >> s) when k is a multiple
    /// of 2^s and the addition cannot wrap.
    fn shifted_offset(
        &self,
        graph: &Graph,
        dominators: &mut Dominators,
        block: BlockId,
        node: &Node,
    ) -> Option<(NodeId, i64)> {
        let (shifted, amount) = self.shifted?;
        let (base, offset) = base_and_offset(graph, node.inputs[0]);
        if base != self.base
            || graph.int32_constant(node.inputs[1])? & 31 != i32::from(amount)
            || offset % (1 << amount) != 0
            || !self.dominates(graph, dominators, block)
        {
            return None;
        }
        Range::new(self.range.min + offset, self.range.max + offset)?;
        Some((shifted, offset >> amount))
    }
}

/// Keep the most recent base. Dominating checks of i and i+3 cover
/// the i+1 and i+2 often accessed after them.
///
/// An in-bounds `x + k` puts x in [-k, count - 1 - k]. This holds even
/// for a wrapping addition if the whole interval fits in an int32:
/// subtracting k from the checked index then cannot wrap.
fn already_checked(
    graph: &Graph,
    dominators: &mut Dominators,
    previous: &mut Option<CheckedIndex>,
    block: BlockId,
    index: NodeId,
    count: i32,
) -> bool {
    let node = graph.node(index);
    // For heap[(x + k) >> s], express the bound in bytes. While the
    // byte interval fits in a nonnegative int32, both kinds of right
    // shift pass exactly for 0 <= x + k < count * 2^s.
    let (unshifted, count, amount) = match node.op {
        Op::Int32Binary { op } | Op::Int32WrappingBinary { op }
            if matches!(op, BinaryOp::RightShift | BinaryOp::UnsignedRightShift)
                && let Some(shift) = graph.int32_constant(node.inputs[1]) =>
        {
            let amount = (shift & 31) as u8;
            let bytes = i64::from(count) << amount;
            if bytes > Range::INT32.max + 1 {
                return false;
            }
            (graph.unrefined(node.inputs[0]), bytes, amount)
        }
        _ => (index, i64::from(count), 0),
    };
    let (base, offset) = base_and_offset(graph, unshifted);
    let Some(mut range) = Range::new(-offset, count - 1 - offset) else {
        return false;
    };
    let mut shifted = (amount != 0 && offset == 0).then_some((index, amount));
    if let Some(last) = *previous
        && last.base == base
        && let Some(narrower) = last.range.intersection(range)
        && last.dominates(graph, dominators, block)
    {
        if narrower == last.range {
            return true;
        }
        range = narrower;
        shifted = shifted.or(last.shifted);
    }
    *previous = Some(CheckedIndex {
        block,
        base,
        range,
        shifted,
    });
    false
}

/// Whether `op` makes its input 0 below its input 1 as unsigned numbers:
/// a bounds check, or the refinement of a branch on that where it holds.
fn bounds_index(op: &Op) -> bool {
    matches!(
        op,
        Op::CheckBounds
            | Op::Refine {
                condition: BranchCondition::IndexInBounds,
                holds: true,
            }
    )
}

/// The blocks that only on-stack replacement entries reach.
fn osr_only_blocks<'w>(graph: &Graph, work: &'w Zone) -> ZoneBitSet<'w> {
    let reach = |starts: &mut dyn Iterator<Item = BlockId>| {
        let mut reached = ZoneBitSet::new_in(graph.blocks.len(), work);
        let mut pending = ZoneVec::from_iter_in(starts, work);
        while let Some(block) = pending.pop() {
            if reached.contains(block.index()) {
                continue;
            }
            reached.insert(block.index());
            pending.extend(graph.successors(block).iter().copied());
        }
        reached
    };
    let mut osr = reach(&mut graph.osr_entries.iter().map(|(_, block)| *block));
    osr.subtract(&reach(&mut core::iter::once(BlockId::from_index(0))));
    osr
}

/// The counters that on-stack replacement entries bring to induction
/// variables and check to be int32 values, with the bound each could be
/// checked against: the tightest of the loops it starts.
fn entering_counters<'w>(
    graph: &Graph,
    dominators: &Dominators,
    phi_blocks: &ZoneMap<NodeId, BlockId>,
    work: &'w Zone,
) -> ZoneMap<'w, NodeId, Range> {
    let mut entering = ZoneMap::new_in(work);
    if graph.osr_entries.is_empty() || phi_blocks.is_empty() {
        return entering;
    }
    let mut osr_only = ZoneBitSet::new_in(graph.nodes.len(), work);
    for block in osr_only_blocks(graph, work).iter() {
        for node in &graph.blocks[block].body {
            osr_only.insert(node.index());
        }
    }
    let none = ZoneMap::new_in(work);
    let ranges = Ranges {
        graph,
        dominators,
        phi_blocks,
        assumed: &none,
        known: ZoneMap::new_in(work),
    };
    let mut pending = ZoneVec::new_in(work);
    let mut seen = ZoneBitSet::new_in(graph.nodes.len(), work);
    for phi in phi_blocks.keys() {
        let Some((comparison, bound)) = ranges.counter(*phi).and_then(|counter| counter.bound) else {
            continue;
        };
        if bound <= 0
            || !matches!(
                comparison,
                Comparison::LessThan | Comparison::StrictlyInequals | Comparison::LooselyInequals
            )
        {
            continue;
        }
        // NB: Look through merges of the values the entries bring.
        pending.clear();
        pending.push(graph.node(*phi).inputs[0]);
        seen.clear();
        while let Some(value) = pending.pop() {
            let value = graph.unrefined(value);
            if seen.contains(value.index()) {
                continue;
            }
            seen.insert(value.index());
            let node = graph.node(value);
            if node.op == Op::Phi && ranges.is_merge(value) {
                pending.extend(node.inputs.iter().copied());
                continue;
            }
            let Some(frame_state) = node.frame_state else {
                continue;
            };
            let state = graph.frame_state(frame_state);
            let failed_before = graph
                .exit_sites
                .contains(&(state.executable, state.pc, ExitKind::OutOfBounds));
            if node.op == Op::CheckInt32 && !failed_before && osr_only.contains(value.index()) {
                let range = Range::new(0, bound - 1).expect("the bound is a positive int32");
                match entering.get_mut(&value) {
                    Some(assumed) => assumed.max = assumed.max.min(range.max),
                    None => {
                        entering.insert(value, range);
                    }
                }
            }
        }
    }
    entering
}

#[derive(Clone, Copy)]
enum Bound {
    /// An unsigned bounds check.
    Below(NodeId),
    /// A signed comparison, which can still admit negative indices.
    LessThan(NodeId),
    AtMost(i32),
    AtLeast(i32),
}

/// For each value, the bounds on it and the first position in each
/// block where they hold. A branch establishes its bound on entry.
type Bounds<'w> = ZoneMap<'w, NodeId, ZoneVec<'w, (BlockId, usize, Bound)>>;

/// A signed comparison narrows its left operand on each branch. Even if
/// the right operand is unknown, i < n implies that i + 1 fits in int32.
fn record_comparison<'w>(graph: &Graph, block: BlockId, bounded: &mut Bounds<'w>, work: &'w Zone) {
    let Some(branch) = graph.int32_branch(block) else {
        return;
    };
    let (if_true, if_false) = (branch.if_true, branch.if_false);
    // Split into lhs < rhs and lhs >= rhs (or <= and >).
    let (low, high, strict) = match branch.comparison {
        Comparison::LessThan => (if_true, if_false, true),
        Comparison::GreaterThanEquals => (if_false, if_true, true),
        Comparison::LessThanEquals => (if_true, if_false, false),
        Comparison::GreaterThan => (if_false, if_true, false),
        _ => return,
    };
    if low == high {
        return;
    }
    let mut record = |arm: BlockId, limit| {
        if graph.block(arm).predecessors.len() == 1 {
            bounded
                .entry(branch.lhs)
                .or_insert_with(|| ZoneVec::new_in(work))
                .push((arm, 0, limit));
        }
    };
    let rhs = graph.int32_constant(branch.rhs);
    if strict && rhs.is_none() {
        record(low, Bound::LessThan(branch.rhs));
    } else if let Some(max) = rhs.unwrap_or(i32::MAX).checked_sub(i32::from(strict))
        && max < i32::MAX
    {
        record(low, Bound::AtMost(max));
    }
    if let Some(min) = rhs.unwrap_or(i32::MIN).checked_add(i32::from(!strict))
        && min > i32::MIN
    {
        record(high, Bound::AtLeast(min));
    }
}

enum ArithmeticReduction {
    Wrapping,
    UncheckedAbs,
    CheckProductOverflow,
}

/// Which checks can go away given the operand ranges, and the resulting range.
fn reduce_arithmetic(
    graph: &Graph,
    node: &Node,
    mut operand: impl FnMut(NodeId) -> Option<Range>,
) -> Option<(ArithmeticReduction, Range)> {
    let lhs = operand(node.inputs[0])?;
    let op = match node.op {
        Op::Int32AbsChecked => {
            let result = Range::new(0, lhs.min.abs().max(lhs.max.abs()))?;
            return Some((ArithmeticReduction::UncheckedAbs, result));
        }
        Op::Int32Binary { op } => op,
        _ => unreachable!("only int32 arithmetic is collected"),
    };
    let rhs = operand(node.inputs[1])?;
    // Only zero times a negative number produces -0. This rules out squares, too.
    let non_square_product = op == BinaryOp::Mul && node.inputs[0] != node.inputs[1];
    if non_square_product && ((lhs.min < 0 && rhs.contains(0)) || (rhs.min < 0 && lhs.contains(0))) {
        return None;
    }
    let (min, max) = lhs.arithmetic(op, rhs);
    if let Some(result) = Range::new(min, max) {
        return Some((ArithmeticReduction::Wrapping, result));
    }
    // Products of two registers normally check for -0 after the multiply.
    if non_square_product && graph.int32_constant(node.inputs[1]).is_none() {
        let result = Range::new(min.max(Range::INT32.min), max.min(Range::INT32.max))?;
        return Some((ArithmeticReduction::CheckProductOverflow, result));
    }
    None
}

/// Checks arrive in block order. Share one exit state per preheader.
fn hoist_loop_checks(graph: &mut Graph, loops: &[LoopAccess], guard_roots: &mut ZoneVec<NodeId>, work: &Zone) {
    for group in loops.chunk_by(|a, b| a.header == b.header) {
        let header = group[0].header;
        let entry = graph.block(header).predecessors[0];
        let Some(frame) = super::edit::frame_state_entering(graph, header, entry, work) else {
            continue;
        };
        if graph
            .exit_sites
            .contains(&(frame.executable, frame.pc, ExitKind::Hoisted))
        {
            continue;
        }
        let state = graph.add_frame_state(frame);
        for access in group {
            let shifted = graph.add(
                Op::Int32Binary {
                    op: BinaryOp::RightShift,
                },
                &[access.base, access.shift],
                Some(Repr::Int32),
            );
            let bound = graph.typed_constant(access.limit as u64, Repr::Int32);
            let guard = graph.add_node(Node {
                op: Op::CheckBounds,
                inputs: graph.list(&[shifted, bound]),
                repr: Some(Repr::Int32),
                frame_state: Some(state),
            });
            graph.speculatively_hoisted.push(guard);
            graph.blocks[entry.index()].body.extend_from_slice(&[shifted, guard]);

            // The checked index is (base >> k) + i on every iteration.
            guard_roots.push(access.counter);
            let sum = &mut graph.nodes[access.check.index()];
            sum.op = Op::Int32WrappingBinary { op: BinaryOp::Add };
            sum.inputs.assign(&[guard, access.counter]);
            sum.frame_state = None;
        }
    }
}

pub fn run(graph: &mut Graph, work: &Zone, dominators: &mut Dominators) {
    let mut phi_blocks = ZoneMap::new_in(work);
    let mut checks = ZoneVec::new_in(work);
    let mut passing = ZoneVec::new_in(work);
    let mut shifts = ZoneVec::new_in(work);
    let mut scaled = ZoneVec::new_in(work);
    let mut arithmetic = ZoneVec::new_in(work);
    let mut bounded: Bounds = ZoneMap::new_in(work);
    let mut previous = None;
    let mut group = None;
    let mut members = ZoneVec::new_in(work);
    let mut limits = ZoneMap::new_in(work);
    // LICM can put several checks in a preheader, away from their accesses.
    let mut displaced = ZoneMap::new_in(work);
    for index in 0..graph.blocks.len() {
        let block_id = BlockId::from_index(index);
        // A group started in a previous block can only continue along
        // a straight-line path. A branch could skip the last access.
        if group.is_some()
            && (graph.blocks[index].predecessors != [BlockId::from_index(index - 1)]
                || !matches!(graph.control(BlockId::from_index(index - 1)).op, Op::Jump { .. }))
        {
            group = None;
        }
        record_comparison(graph, block_id, &mut bounded, work);
        for phi in &graph.blocks[index].phis {
            phi_blocks.insert(*phi, block_id);
        }
        let mut last_check: Option<(NodeId, NodeId, i32)> = None;
        for position in 0..graph.blocks[index].body.len() {
            let node = graph.blocks[index].body[position];
            let check = graph.node(node);
            if bounds_index(&check.op) {
                let input = graph.unrefined(check.inputs[0]);
                let bounds = bounded.entry(input).or_insert_with(|| ZoneVec::new_in(work));
                let limit = check.inputs[1];
                if check.op == Op::CheckBounds
                    && let Some(count) = graph.int32_constant(limit)
                {
                    let covered = already_checked(graph, dominators, &mut previous, block_id, input, count);
                    let shifted = scaled
                        .last()
                        .and_then(|&(shift, base, offset)| (shift == input).then_some((base, offset)));
                    let (base, offset) = shifted.unwrap_or_else(|| base_and_offset(graph, input));
                    // In one block, checking i < count - k (unsigned) covers
                    // both i and i + k. With 0 < k < count the addition cannot
                    // wrap on the passing path, even for wrapping arithmetic.
                    if let Some((first, index, limit)) = last_check
                        && base == index
                        && offset > 0
                        && offset < i64::from(count)
                    {
                        let needed = count - offset as i32;
                        if needed < limit {
                            let bound = graph.typed_constant(needed as u64, Repr::Int32);
                            graph.nodes[first.index()].inputs[1] = bound;
                            last_check = Some((first, base, needed));
                        }
                        passing.push(node);
                        displaced.insert(node, (base, offset));
                    } else if covered {
                        passing.push(node);
                        // Zero-extending both indices preserves their difference
                        // when the checked base is nonnegative.
                        if shifted.is_some() || offset != 0 && previous.is_some_and(|last| last.range.min >= 0) {
                            displaced.insert(node, (base, offset));
                        }
                    } else {
                        last_check = (count > 0).then_some((node, input, count));
                        checks.push((node, block_id, None));
                    }
                } else if check.op == Op::CheckBounds
                    && matches!(graph.node(limit).op, Op::Uint32Min | Op::LoadTypedArrayLength)
                {
                    if let Some(size) = group_size(graph, input) {
                        group = Some((node, input, limit, size));
                        members.clear();
                    } else if let Some((first, base, count, size)) = group
                        && count == limit
                        && let (start, offset) = base_and_offset(graph, input)
                        && start == base
                        && (1..i64::from(size)).contains(&offset)
                    {
                        members.push(node);
                        if offset == i64::from(size) - 1 {
                            // Both ends are checked. Round the count down to whole groups.
                            // The base is a multiple of size, so on success base + size - 1
                            // cannot wrap and must still be below the original count.
                            // Share at most one rounded limit per count.
                            let (width, limit) = limits.entry(count).or_insert_with(|| {
                                let mask = graph.typed_constant(u64::from(size.wrapping_neg()), Repr::Int32);
                                let op = Op::Int32Binary {
                                    op: BinaryOp::BitwiseAnd,
                                };
                                (size, graph.add(op, &[count, mask], Some(Repr::Int32)))
                            });
                            if size == *width {
                                graph.nodes[first.index()].inputs[1] = *limit;
                                passing.extend_from_slice(&members);
                            }
                            group = None;
                        }
                    } else if let Some(&(arm, _, Bound::LessThan(length))) = bounds.last()
                        && let count = graph.node(limit)
                        && count.op == Op::Uint32Min
                        && graph.unrefined(count.inputs[0]) == length
                        && graph.node(count.inputs[1]).op == Op::LoadElementsCapacity
                    {
                        // After a signed i < length, checking i against capacity
                        // unsigned suffices. Capacity fits in a nonnegative
                        // int32, so a passing index cannot be negative.
                        dominators.ensure_numbered(graph);
                        if dominators.dominates(arm, block_id) {
                            graph.nodes[node.index()].inputs[1] = count.inputs[1];
                        }
                    }
                }
                bounds.push((block_id, position + 1, Bound::Below(limit)));
                continue;
            }
            match check.op {
                Op::Int32Binary {
                    op: BinaryOp::RightShift,
                } => {
                    if let Some((value, offset)) =
                        previous.and_then(|last| last.shifted_offset(graph, dominators, block_id, check))
                    {
                        scaled.push((node, value, offset));
                    } else {
                        shifts.push(node);
                    }
                }
                Op::Int32Binary {
                    op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                }
                | Op::Int32AbsChecked => arithmetic.push((node, block_id, position)),
                // A byte store to a clamped array only needs to clamp once.
                Op::StoreElementAt {
                    kind: ElementsKind::TypedArray(TypedArrayElement::Uint8Clamped),
                } if fixed_range(&graph.node(check.inputs[2]).op)
                    .is_some_and(|range| range.min >= 0 && range.max <= 255) =>
                {
                    graph.nodes[node.index()].op = Op::StoreElementAt {
                        kind: ElementsKind::TypedArray(TypedArrayElement::Uint8),
                    };
                }
                Op::LoadElementAt {
                    kind: ElementsKind::TypedArray(element),
                }
                | Op::StoreElementAt {
                    kind: ElementsKind::TypedArray(element),
                } => {
                    let index = check.inputs[1];
                    if let Some(&(base, offset)) = displaced.get(&index)
                        && let Ok(bytes) = i32::try_from(offset * i64::from(element.size()))
                    {
                        graph.nodes[node.index()].fold_element_offset(base, ElementOffset::IndexPlusBytes(bytes));
                    } else if let Some((last, _, access)) = checks.last_mut()
                        && *last == index
                    {
                        // Most accesses use the preceding check. Remember
                        // one for when its index range becomes known.
                        *access = Some((node, element.size()));
                    }
                }
                _ => {}
            }
        }
    }
    // NB: Only checks against constant counts need range analysis. Only
    //     operations whose operands may have ranges (see `Ranges::compute()`)
    //     can stop checking for overflow.
    let may_have_range = |value: NodeId| {
        let value = graph.unrefined(value);
        graph.int32_constant(value).is_some()
            || bounded.contains_key(&value)
            || match graph.node(value).op {
                Op::Phi | Op::Int32Binary { .. } | Op::Int32WrappingBinary { .. } | Op::Uint32Min => true,
                // NB: The counters that on-stack replacement entries check.
                Op::CheckInt32 => !graph.osr_entries.is_empty(),
                _ => fixed_range(&graph.node(value).op).is_some(),
            }
    };
    arithmetic.retain(|(node, ..)| graph.node(*node).inputs.iter().all(|input| may_have_range(*input)));
    if checks.is_empty() && passing.is_empty() && shifts.is_empty() && arithmetic.is_empty() {
        return;
    }
    dominators.ensure_numbered(graph);
    let entering = entering_counters(graph, dominators, &phi_blocks, work);
    let mut ranges = Ranges {
        graph,
        dominators,
        phi_blocks: &phi_blocks,
        assumed: &entering,
        known: ZoneMap::new_in(work),
    };
    let implied = passing.len();
    let mut offsets = ZoneVec::new_in(work);
    let mut loops = ZoneVec::new_in(work);
    for &(check, block, access) in &checks {
        let node = graph.node(check);
        let (Some(count), Some(index)) = (ranges.constant(node.inputs[1]), ranges.of(node.inputs[0])) else {
            continue;
        };
        if index.min < 0 || index.max >= count {
            if graph.block(block).is_loop_header
                && let Some(access) = ranges.loop_access(block, check, count)
            {
                loops.push(access);
            }
            continue;
        }
        passing.push(check);
        if let Some((access, size)) = access
            && let Some((base, bytes)) = ranges.element_offset(node.inputs[0], index, size)
        {
            offsets.push((access, base, bytes));
        }
    }
    // Reusing an earlier checked index needs no additional OSR guard.
    let from_checks = scaled.len();
    scaled.extend(
        shifts
            .iter()
            .copied()
            .filter_map(|shift| ranges.unscaled(shift).map(|(value, offset)| (shift, value, offset))),
    );

    let mut reduced = ZoneVec::new_in(work);
    let mut guard_roots = ZoneVec::new_in(work);
    for (node, block, position) in arithmetic.iter().copied() {
        let node_data = graph.node(node);
        let start = guard_roots.len();
        // Each dominating check or comparison can narrow the range further.
        let reduction = reduce_arithmetic(graph, node_data, |input| {
            let mut range = ranges.of(input);
            // The low bits are zero even if a left shift wrapped, so
            // e.g. (i << 2) is at most INT32_MAX - 3. Use this at the
            // operation only. Ranges::unscaled needs a non-wrapping shift.
            if let Some(size) = group_size(graph, input) {
                let current = range.unwrap_or(Range::INT32);
                range = Range::new(current.min, current.max & -i64::from(size));
            }
            let dominating = bounded.get(&graph.unrefined(input)).into_iter().flatten().filter(
                |(check_block, check_position, _)| {
                    if *check_block == block {
                        *check_position <= position
                    } else {
                        dominators.dominates(*check_block, block)
                    }
                },
            );
            for (_, _, bound) in dominating {
                let current = range.unwrap_or(Range::INT32);
                let narrowed = match *bound {
                    Bound::Below(count) => ranges.below_count(range, count),
                    Bound::LessThan(_) => Range::new(current.min, current.max.min(Range::INT32.max - 1)),
                    Bound::AtMost(max) => Range::new(current.min, current.max.min(i64::from(max))),
                    Bound::AtLeast(min) => Range::new(current.min.max(i64::from(min)), current.max),
                };
                if narrowed.is_some() && narrowed != range {
                    // The simplification also relies on the range of this count.
                    if !entering.is_empty()
                        && let Bound::Below(count) = *bound
                    {
                        guard_roots.push(count);
                    }
                    range = narrowed;
                }
            }
            range
        });
        if let Some((reduction, result)) = reduction {
            // The input bounds hold at the definition, so every use of its
            // result can rely on the tighter range, including across blocks.
            ranges.known.insert(node, Some(result));
            reduced.push((node, reduction));
        } else {
            guard_roots.truncate(start);
        }
    }
    if passing.is_empty() && scaled.is_empty() && reduced.is_empty() && loops.is_empty() {
        return;
    }
    hoist_loop_checks(graph, &loops, &mut guard_roots, work);
    let mut guards = ZoneVec::new_in(work);
    if !entering.is_empty() {
        guard_roots.extend(passing[implied..].iter().map(|check| graph.node(*check).inputs[0]));
        guard_roots.extend(scaled[from_checks..].iter().map(|(shift, ..)| *shift));
        guard_roots.extend(reduced.iter().map(|(node, _)| *node));
        let used = dependencies(graph, &entering, &mut guard_roots, work);
        guards.extend(
            entering
                .iter()
                .filter(|(value, _)| used.contains(value.index()))
                .map(|(value, range)| (*value, range.max + 1)),
        );
    }

    for &(access, base, bytes) in &offsets {
        graph.nodes[access.index()].fold_element_offset(base, ElementOffset::IndexPlusBytes(bytes));
    }

    // Compute the limit next to its count, often outside the loop.
    if !limits.is_empty() {
        for block in &mut graph.blocks {
            for at in (0..block.body.len()).rev() {
                if let Some(&(_, limit)) = limits.get(&block.body[at]) {
                    block.body.insert(at + 1, limit);
                }
            }
        }
    }

    let mut replacements = Replacements::new(graph, work);
    let mut removed = ZoneBitSet::new_in(graph.nodes.len(), work);
    for check in passing.iter().copied() {
        replacements.replace(check, graph.node(check).inputs[0]);
        removed.insert(check.index());
    }
    let mut guard_nodes = ZoneVec::new_in(work);
    for (value, bound) in guards.iter().copied() {
        let count = graph.typed_constant(u64::from((bound as i32).cast_unsigned()), Repr::Int32);
        let frame_state = graph.node(value).frame_state;
        let guard = graph.add_node(Node {
            op: Op::CheckBounds,
            inputs: graph.list(&[value, count]),
            repr: Some(Repr::Int32),
            frame_state,
        });
        let block = graph
            .blocks
            .iter()
            .position(|block| block.body.contains(&value))
            .expect("values are in their blocks");
        let body = &mut graph.blocks[block].body;
        let position = body
            .iter()
            .position(|node| *node == value)
            .expect("the block has the value");
        body.insert(position + 1, guard);
        replacements.replace(value, guard);
        guard_nodes.push((guard, value));
    }
    for (shift, value, offset) in scaled.iter().copied() {
        if offset == 0 {
            replacements.replace(shift, value);
            removed.insert(shift.index());
        } else {
            let offset = graph.typed_constant(u64::from((offset as i32).cast_unsigned()), Repr::Int32);
            let sum = &mut graph.nodes[shift.index()];
            sum.op = Op::Int32WrappingBinary { op: BinaryOp::Add };
            sum.inputs.assign(&[value, offset]);
        }
    }
    for (node, reduction) in &reduced {
        match reduction {
            ArithmeticReduction::UncheckedAbs => {
                graph.nodes[node.index()].op = Op::Int32Abs;
                graph.nodes[node.index()].frame_state = None;
            }
            ArithmeticReduction::Wrapping => super::edit::make_wrapping(graph, *node),
            ArithmeticReduction::CheckProductOverflow => graph.nodes[node.index()].op = Op::Int32MulNoNegativeZero,
        }
    }
    replacements.apply(graph);
    // NB: The guards check the values they replace.
    for (guard, value) in guard_nodes.iter().copied() {
        graph.nodes[guard.index()].inputs[0] = value;
    }
    super::edit::remove_body_nodes(graph, &removed);
}
