/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of element accesses: checks of the elements kind, bounds and
//! holes, and loads and stores of elements.

use super::Codegen;
use super::InputValue;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::asm::StoreAddress;
use crate::code::Repr;
use crate::ir::ElementOffset;
use crate::ir::ElementsKind;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypedArrayElement;
use crate::ir::value;
use crate::regalloc::Location;

/// Clamping uses the scratch register for the value, so the address needs a separate temp.
pub(super) fn store_takes_temp(kind: ElementsKind) -> bool {
    kind == ElementsKind::TypedArray(TypedArrayElement::Uint8Clamped)
}

pub(super) fn scale(element: TypedArrayElement) -> Scale {
    match element {
        TypedArrayElement::Uint8 | TypedArrayElement::Uint8Clamped | TypedArrayElement::Int8 => Scale::One,
        TypedArrayElement::Uint16 | TypedArrayElement::Int16 => Scale::Two,
        TypedArrayElement::Int32 | TypedArrayElement::Uint32 | TypedArrayElement::Float32 => Scale::Four,
        TypedArrayElement::Float64 => Scale::Eight,
    }
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// The `TypedArrayBase::Kind` value of `element`.
    pub(super) fn typed_array_kind_value(&self, element: TypedArrayElement) -> u8 {
        let layout = &self.runtime.layout;
        match element {
            TypedArrayElement::Uint8 => layout.typed_array_kind_uint8,
            TypedArrayElement::Uint8Clamped => layout.typed_array_kind_uint8_clamped,
            TypedArrayElement::Int8 => layout.typed_array_kind_int8,
            TypedArrayElement::Uint16 => layout.typed_array_kind_uint16,
            TypedArrayElement::Int16 => layout.typed_array_kind_int16,
            TypedArrayElement::Int32 => layout.typed_array_kind_int32,
            TypedArrayElement::Uint32 => layout.typed_array_kind_uint32,
            TypedArrayElement::Float32 => layout.typed_array_kind_float32,
            TypedArrayElement::Float64 => layout.typed_array_kind_float64,
        }
    }

    /// Continues where the object at `object` is a typed array, of any
    /// kind, and branches to `fail` otherwise.
    fn branch_unless_typed_array(&mut self, object: Gpr, fail: Label) {
        self.branch_on_object_flags(
            Condition::Zero,
            object,
            self.runtime.layout.object_flag_is_typed_array,
            fail,
        );
    }

    /// Continues where the elements of the object at `object` are of `kind`,
    /// and branches to `fail` otherwise.
    pub(super) fn branch_unless_elements_kind(&mut self, object: Gpr, kind: ElementsKind, fail: Label) {
        let layout = self.runtime.layout;
        if let ElementsKind::TypedArray(element) = kind {
            self.branch_unless_typed_array(object, fail);
            self.masm.branch8_memory_imm(
                Condition::NotEqual,
                &Address::new(object, layout.typed_array_kind as i32),
                self.typed_array_kind_value(element),
                fail,
            );
            return;
        }
        self.branch_on_object_flags(
            Condition::NonZero,
            object,
            layout.object_flag_is_typed_array | layout.object_flag_may_interfere,
            fail,
        );
        let storage = Address::new(object, layout.object_indexed_storage_kind as i32);
        let ok = self.masm.new_short_label();
        self.masm
            .branch8_memory_imm(Condition::Equal, &storage, layout.indexed_storage_kind_packed, ok);
        if kind == ElementsKind::Holey {
            self.masm
                .branch8_memory_imm(Condition::Equal, &storage, layout.indexed_storage_kind_holey, ok);
        }

        // A hoisted check can run before the loop tests its length. Treat an empty array as packed
        // with zero capacity. A plain object can use the elements pointer for a named property.
        self.masm
            .branch8_memory_imm(Condition::NotEqual, &storage, layout.indexed_storage_kind_none, fail);
        self.branch_on_object_flags(Condition::Zero, object, layout.object_flag_has_magical_length, fail);
        self.masm.bind(ok);
    }

    pub(super) fn emit_check_elements(&mut self, node: NodeId, kind: ElementsKind) {
        let exit = self.exit_site(node);
        self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, exit);
        self.branch_unless_elements_kind(self.input(node, 1), kind, exit);
    }

    /// A `CheckTypedArray` node.
    pub(super) fn emit_check_typed_array(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, exit);
        self.branch_unless_typed_array(self.input(node, 1), exit);
    }

    /// A `CheckArray` node. The magical length flag is set when an array is
    /// created and never changes, regardless of its elements storage kind.
    pub(super) fn emit_check_array(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let object = self.input(node, 1);
        self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, exit);
        self.branch_on_object_flags(
            Condition::Zero,
            object,
            self.runtime.layout.object_flag_has_magical_length,
            exit,
        );
    }

    /// A branch on `BranchCondition::ElementsKind`: to `target` where it
    /// holds, or where it does not, with `invert`.
    pub(super) fn emit_branch_on_elements_kind(
        &mut self,
        node: NodeId,
        kind: ElementsKind,
        target: Label,
        invert: bool,
    ) {
        let object = self.input(node, 1);
        if invert {
            self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, target);
            self.branch_unless_elements_kind(object, kind, target);
            return;
        }
        let other = self.masm.new_label();
        self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, other);
        self.branch_unless_elements_kind(object, kind, other);
        self.masm.jump(target);
        self.masm.bind(other);
    }

    /// A `LoadTypedArrayLength` node.
    pub(super) fn emit_load_typed_array_length(&mut self, node: NodeId) {
        let (object, output) = (self.input(node, 0), self.output(node));
        let offset = self.runtime.layout.typed_array_indexable_length as i32;
        self.masm.load32(output, &Address::new(object, offset));
    }

    pub(super) fn emit_check_bounds(&mut self, node: NodeId, condition: Condition, swapped: Condition) {
        let exit = self.exit_site(node);
        self.branch_on_bounds(node, condition, swapped, exit);
    }

    /// An unsigned bounds comparison, with either operand possibly constant.
    pub(super) fn branch_on_bounds(&mut self, node: NodeId, condition: Condition, swapped: Condition, target: Label) {
        match (self.input_value(node, 0), self.input_value(node, 1)) {
            (InputValue::Register(index), InputValue::Register(count)) => {
                self.masm.branch32(condition, index, count, target);
            }
            (InputValue::Register(index), InputValue::Constant(count)) => {
                self.masm.branch32_imm(condition, index, count as i32, target);
            }
            (InputValue::Constant(index), InputValue::Register(count)) => {
                self.masm.branch32_imm(swapped, count, index as i32, target);
            }
            (InputValue::Constant(index), InputValue::Constant(count)) => {
                let scratch = self.pinned.scratch;
                self.masm.move_imm32(scratch, index as u32);
                self.masm.branch32_imm(condition, scratch, count as i32, target);
            }
        }
    }

    /// A `CheckBothBounds` node.
    pub(super) fn emit_check_both_bounds(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let (first, second) = (self.input(node, 1), self.input(node, 2));
        match self.input_value(node, 0) {
            InputValue::Register(index) => self.masm.branch32_unless_below_both(index, first, second, exit),
            InputValue::Constant(index) => {
                for count in [first, second] {
                    self.masm
                        .branch32_imm(Condition::BelowOrEqual, count, index as i32, exit);
                }
            }
        }
    }

    /// A `CheckNotHole` node.
    pub(super) fn emit_check_not_hole(&mut self, node: NodeId, index: usize) {
        // An int32 or object is never a hole. If the next node checks for one of these tags,
        // distinguish holes from other failures only on the way out. The tag check clobbers
        // only scratch before branching, so both exits still have their inputs if no moves
        // intervene. Keep the two stress exit sites in their original order.
        if self.stress.exit_countdown == 0
            && let Some(&next) = self.graph.block(self.block).body.get(index + 1)
            && matches!(self.graph.node(next).op, Op::CheckInt32 | Op::CheckObject)
            && self.graph.node(next).inputs[0] == self.graph.node(node).inputs[0]
            && self.allocation.node(next).moves_before.is_empty()
        {
            self.deferred_hole_checks.push((node, next, self.masm.new_label()));
            return;
        }
        self.branch_if_hole(node);
    }

    fn branch_if_hole(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        let value = self.input(node, 0);
        self.masm
            .branch64_imm(Condition::Equal, value, value::EMPTY as i64, exit);
    }

    pub(super) fn emit_deferred_hole_checks(&mut self) {
        for (hole, check, label) in self.deferred_hole_checks.take() {
            self.annotate(super::CodeAnnotation::Deferred(hole));
            self.masm.bind(label);
            self.branch_if_hole(hole);
            let exit = self.exit_site(check);
            self.masm.jump(exit);
        }
    }

    /// The address of the element, folding constant indices into offsets.
    /// `temp` may hold the elements pointer, but no other input.
    fn indexed_address(
        &mut self,
        storage: Gpr,
        index: InputValue,
        scale: Scale,
        displacement: i32,
        temp: Gpr,
    ) -> Address {
        match index {
            InputValue::Register(index) => M::address_with_extended_index32(storage, index, scale, displacement),
            InputValue::Constant(index) => {
                let offset = (i64::from(index as u32) << scale.log2()) + i64::from(displacement);
                if let Ok(offset) = i32::try_from(offset) {
                    Address::new(storage, offset)
                } else {
                    self.masm.add64_imm(temp, storage, offset);
                    Address::new(temp, 0)
                }
            }
        }
    }

    fn element_address(&mut self, node: NodeId, temp: Gpr, kind: ElementsKind) -> Address {
        let scale = match kind {
            ElementsKind::Packed | ElementsKind::Holey => Scale::Eight,
            ElementsKind::TypedArray(element) => scale(element),
        };
        let (scale, displacement) = match self.graph.node(node).op {
            Op::LoadElementAtOffset { offset, .. } | Op::StoreElementAtOffset { offset, .. } => match offset {
                ElementOffset::Bytes => (Scale::One, 0),
                ElementOffset::IndexPlusBytes(bytes) => (scale, bytes),
            },
            _ => (scale, 0),
        };
        self.indexed_address(
            self.input(node, 0),
            self.input_value(node, 1),
            scale,
            displacement,
            temp,
        )
    }

    /// Check both bounds before reading the element. As in `LoadElementsCapacity`,
    /// missing storage has capacity zero, so every index fails there.
    pub(super) fn emit_load_element_at_checked(&mut self, node: NodeId, position: usize) {
        let exit = self.exit_site(node);
        let layout = self.runtime.layout;
        let (object, index, output) = (self.input(node, 0), self.input_value(node, 1), self.output(node));
        let check = |masm: &mut M::In<'_>, count: Address| match index {
            InputValue::Register(index) => masm.branch32_memory(Condition::BelowOrEqual, &count, index, exit),
            InputValue::Constant(index) => {
                masm.branch32_memory_imm(Condition::BelowOrEqual, &count, index as i32, exit);
            }
        };
        check(
            &mut self.masm,
            Address::new(object, layout.object_indexed_array_like_size as i32),
        );
        self.masm
            .load64(output, &Address::new(object, layout.object_indexed_elements as i32));
        self.masm.branch_test64(Condition::Zero, output, u64::MAX, exit);
        check(&mut self.masm, Address::new(output, layout.indexed_elements_capacity));
        let address = self.indexed_address(output, index, Scale::Eight, 0, output);
        self.emit_tagged_load(node, position, &address);
    }

    /// A `LoadElementAt` node.
    pub(super) fn emit_load_element_at(&mut self, node: NodeId, position: usize, kind: ElementsKind) {
        let ElementsKind::TypedArray(element) = kind else {
            let output = self.output(node);
            let address = self.element_address(node, output, kind);
            self.emit_tagged_load(node, position, &address);
            return;
        };
        let scratch = self.pinned.scratch;
        let address = self.element_address(node, scratch, kind);
        if kind.loaded_repr() == Repr::Float64 {
            let output = self.float_output(node);
            match element {
                TypedArrayElement::Uint32 => {
                    self.masm.load32(scratch, &address);
                    self.masm.convert_int64_to_double(output, scratch);
                }
                TypedArrayElement::Float32 => self.masm.load_float_as_double(output, &address),
                _ => self.masm.load_double(output, &address),
            }
            return;
        }
        let output = self.output(node);
        match element {
            TypedArrayElement::Uint8 | TypedArrayElement::Uint8Clamped => self.masm.load8(output, &address),
            TypedArrayElement::Int8 => self.masm.load8_sign_extend(output, &address),
            TypedArrayElement::Uint16 => self.masm.load16(output, &address),
            TypedArrayElement::Int16 => self.masm.load16_sign_extend(output, &address),
            _ => self.masm.load32(output, &address),
        }
    }

    pub(super) fn emit_store_boxed_double_element(&mut self, node: NodeId) {
        let slot = self.element_address(node, self.pinned.scratch, ElementsKind::Packed);
        self.store_boxed_double_in_cell(slot, node, 2);
    }

    /// A `StoreElementAt` node.
    pub(super) fn emit_store_element_at(&mut self, node: NodeId, kind: ElementsKind) {
        let scratch = self.pinned.scratch;
        // The write barrier of a tagged store can use the scratch register in its address.
        let temp = if store_takes_temp(kind) {
            self.temp(node, 0)
        } else {
            scratch
        };
        let slot = self.element_address(node, temp, kind);
        let ElementsKind::TypedArray(element) = kind else {
            self.store_input_in_cell(&slot, node, 2);
            return;
        };
        let address = StoreAddress::outside_heap(slot);
        if kind.stored_repr() == Repr::Float64 {
            let source = match self.allocation.inputs(node)[2] {
                Location::Constant(bits, _) => {
                    let number = f64::from_bits(bits);
                    // Leave NaN payloads to the target's conversion, as for a register store.
                    if element == TypedArrayElement::Float32 && !number.is_nan() {
                        return self.masm.store_imm32(&address, (number as f32).to_bits());
                    }
                    if bits == 0 {
                        return self.masm.store_imm64(&address, 0);
                    }
                    let source = Self::lowering_fpr(0);
                    self.masm.move_double_imm(source, number);
                    source
                }
                _ => self.float_input(node, 2),
            };
            if element == TypedArrayElement::Float32 {
                self.masm.store_double_as_float(&address, source);
            } else {
                self.masm.store_double(&address, source);
            }
            return;
        }
        if let InputValue::Constant(bits) = self.input_value(node, 2) {
            let integer = (bits as u32).cast_signed();
            match element {
                TypedArrayElement::Uint8Clamped => self.masm.store_imm8(&address, integer.clamp(0, 255) as u8),
                TypedArrayElement::Uint8 | TypedArrayElement::Int8 => self.masm.store_imm8(&address, integer as u8),
                TypedArrayElement::Uint16 | TypedArrayElement::Int16 => {
                    self.masm.store_imm16(&address, integer as u16);
                }
                _ => self.masm.store_imm32(&address, integer.cast_unsigned()),
            }
            return;
        }
        let source = self.input(node, 2);
        match element {
            TypedArrayElement::Uint8Clamped => {
                let store = self.masm.new_short_label();
                self.masm.move32(scratch, source);
                self.masm.branch32_imm(Condition::BelowOrEqual, scratch, 255, store);
                // Out of range, a negative value stores zero. A positive
                // value stores 255, the low byte of -1.
                self.masm.shr32_imm(scratch, scratch, 31);
                self.masm.sub32_imm(scratch, scratch, 1);
                self.masm.bind(store);
                self.masm.store8(&address, scratch);
            }
            TypedArrayElement::Uint8 | TypedArrayElement::Int8 => self.masm.store8(&address, source),
            TypedArrayElement::Uint16 | TypedArrayElement::Int16 => self.masm.store16(&address, source),
            _ => self.masm.store32(&address, source),
        }
    }
}
