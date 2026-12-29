/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Stores into cells that may be old, with the write barrier that tells the
//! next minor collection to look at them again (see `StoreAddress`).

use super::Codegen;
use super::InputValue;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::PortableMacroAssembler;
use crate::asm::StoreAddress;
use crate::asm::WriteBarrier;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use crate::relocation::CellConstant;
use crate::relocation::CompressedCell;

/// Says that a store takes the write barrier it needs.
#[derive(Clone, Copy)]
struct TakesBarrier;

impl WriteBarrier for TakesBarrier {}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Stores a value into a cell, including named properties, array elements and environment bindings. Use
    /// the address of the slot, so a minor collection only reads the changed part of a large storage cell.
    /// Clobbers the scratch register, which can be part of the address.
    fn store_value_in_cell(&mut self, slot: &Address, value: Gpr) {
        self.masm
            .store64(&StoreAddress::with_barrier(*slot, TakesBarrier), value);
        if self.runtime.card_table == 0 {
            return;
        }
        let done = self.masm.new_short_label();
        // NB: The cell pattern is a run of high bits, so an unsigned comparison tests all of them at once.
        //     Compare to the last non-cell to avoid embedding a constant that looks like a tagged cell.
        let pattern = self.runtime.shifted_is_cell_pattern;
        debug_assert_eq!(pattern.leading_ones() + pattern.trailing_zeros(), 64);
        self.masm
            .branch64_imm(Condition::BelowOrEqual, value, (pattern - 1) as i64, done);
        self.dirty_card(slot);
        self.masm.bind(done);
    }

    /// Like `store_value_in_cell()`, for a tagged input. A known cell always
    /// dirties the card and a boxed number or boolean never does.
    pub(super) fn store_input_in_cell(&mut self, slot: &Address, node: NodeId, index: usize) {
        let value = match self.input_value(node, index) {
            InputValue::Constant(value) => return self.store_constant_value_in_cell(slot, value),
            InputValue::Register(value) => value,
        };
        let node = self.graph.node(node);
        let is_cell = match node.op {
            Op::StoreEnvironmentBinding {
                value_is_number: true, ..
            } => Some(false),
            _ => self.needs_write_barrier(node.inputs[index]),
        };
        match is_cell {
            Some(false) => self
                .masm
                .store64(&StoreAddress::with_barrier(*slot, TakesBarrier), value),
            Some(true) => self.store_pointer_in_cell(slot, value),
            None => self.store_value_in_cell(slot, value),
        }
    }

    pub(super) fn store_boxed_double_in_cell(&mut self, slot: Address, node: NodeId, index: usize) {
        // A boxed number is never a cell.
        let address = StoreAddress::with_barrier(slot, TakesBarrier);
        let number = self.float_input(node, index);
        self.box_double(
            self.temp(node, 0),
            number,
            self.input_has_no_fraction(node, index),
            Some(&address),
        );
    }

    /// Whether this value needs a write barrier, if known.
    fn needs_write_barrier(&self, input: NodeId) -> Option<bool> {
        let classify = |id| match self.graph.node(id).op {
            Op::BoxInt32 | Op::BoxBool | Op::BoxFloat64 => Some(false),
            Op::BoxCell => Some(true),
            _ => self
                .graph
                .known_tag(id)
                .map(|tag| self.cell_encoding.is_cell_value(value::tagged(tag))),
        };
        // Look through a single choice, without walking a chain of phis.
        let node = self.graph.node(input);
        if node.op == Op::Phi
            && let [a, b] = node.inputs[..]
        {
            let first = classify(a)?;
            return (classify(b) == Some(first)).then_some(first);
        }
        classify(input)
    }

    /// Like `store_value_in_cell()`, for a constant value.
    pub(super) fn store_constant_value_in_cell(&mut self, slot: &Address, value: u64) {
        let address = StoreAddress::with_barrier(*slot, TakesBarrier);
        if self.cell_encoding.is_cell_value(value) {
            self.masm.store_cell64(&address, CellConstant::value(value));
            self.dirty_card(slot);
        } else {
            self.masm.store_imm64(&address, value);
        }
    }

    /// Stores a pointer into another cell or a tagged cell value, and dirties the card.
    /// Clobbers the scratch register.
    pub(super) fn store_pointer_in_cell(&mut self, field: &Address, pointer: Gpr) {
        self.masm
            .store64(&StoreAddress::with_barrier(*field, TakesBarrier), pointer);
        self.dirty_card(field);
    }

    /// Stores null into a field of a cell that holds a pointer.
    pub(super) fn store_null_pointer_in_cell(&mut self, field: &Address) {
        self.masm
            .store_imm64(&StoreAddress::with_barrier(*field, TakesBarrier), 0);
    }

    /// Stores the cell pointer `cell` to the compressed cell pointer field `field` of a cell, through `temp`, which may
    /// be `cell`. Clobbers the scratch register.
    pub(super) fn store_compressed_cell_in_cell(&mut self, field: &Address, cell: Gpr, temp: Gpr) {
        self.emit_store_compressed_cell(&StoreAddress::with_barrier(*field, TakesBarrier), cell, temp);
        self.dirty_card(field);
    }

    /// Like `store_compressed_cell_in_cell()`, for a cell the code embeds.
    pub(super) fn store_constant_compressed_cell_in_cell(&mut self, field: &Address, cell: CompressedCell) {
        self.masm
            .store_cell32(&StoreAddress::with_barrier(*field, TakesBarrier), cell);
        self.dirty_card(field);
    }

    /// Dirties the card of a store of a cell pointer, using only the scratch register.
    fn dirty_card(&mut self, slot: &Address) {
        if self.runtime.card_table == 0 {
            return;
        }
        let scratch = self.pinned.scratch;
        let slot = if slot.index.is_none() && slot.displacement == 0 {
            slot.base
        } else {
            self.masm.load_effective_address(scratch, slot);
            scratch
        };
        // NB: Every slot is in the heap region, whose base is card-aligned. Fold the base's card
        //     index into the address of the table so the barrier needs only one shift.
        let shift = self.runtime.card_shift;
        let table = self
            .runtime
            .card_table
            .wrapping_sub(self.runtime.heap_region_base >> shift);
        self.masm.shr64_imm(scratch, slot, shift);
        self.masm.store_imm8_in_table(table, scratch, 1);
    }
}
