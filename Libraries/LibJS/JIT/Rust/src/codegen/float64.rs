/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of number ops: unboxing and boxing of numbers, double
//! arithmetic and comparisons, conversions, and `Math` functions of
//! doubles. `Repr::Float64` values are in floating point registers.

use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::DoubleCondition;
use crate::asm::DoubleOperand;
use crate::asm::Fpr;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::StoreAddress;
use crate::codegen::CodeAnnotation;
use crate::codegen::Codegen;
use crate::ir::BinaryOp;
use crate::ir::Comparison;
use crate::ir::Float64Function;
use crate::ir::Float64UnaryOp;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use crate::regalloc::FPR_BASE;
use crate::regalloc::Location;
use crate::regalloc::Move;

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// `UnboxDouble`: the double of a tagged double, its bits.
    pub(in crate::codegen) fn emit_unbox_double(&mut self, node: NodeId) {
        let (input, output) = (self.input(node, 0), self.float_output(node));
        self.masm.move_gpr_to_double(output, input);
    }

    /// `CheckNumber`: the double of a tagged number, which exits for other
    /// values.
    pub(in crate::codegen) fn emit_check_number(&mut self, node: NodeId, index: usize) {
        let (input, output) = (self.input(node, 0), self.float_output(node));
        let paired = self.paired_number.take();
        let other = self.masm.new_label();
        let done = paired.map_or_else(|| self.masm.new_short_label(), |(_, done)| done);
        let mut ordered = done;
        // Every non-double is a NaN as a double. Ordered doubles skip the int32 conversion,
        // int32 values fall through it, and only the other NaNs need the deferred check.
        let load = self.pending_tagged_load.take();
        if let Some(address) = load {
            self.masm.load_double(output, &address);
        } else if paired.is_none() {
            self.masm.move_gpr_to_double(output, input);
            // Comparing the operands to each other checks both for NaN.
            // If either is unordered, check and convert them individually.
            if let Some(&next) = self.graph.block(self.block).body.get(index + 1)
                && self.graph.node(next).op == Op::CheckNumber
                && self.graph.node(next).frame_state == self.graph.node(node).frame_state
                && self.stress.exit_countdown == 0
                && self.allocation.node(node).spill_slot.is_none()
                && self.allocation.node(next).moves_before.is_empty()
                && self.float_output(next) != output
            {
                let both = self.masm.new_short_label();
                let rhs = self.float_output(next);
                self.masm.move_gpr_to_double(rhs, self.input(next, 0));
                self.masm.branch_double(DoubleCondition::Ordered, output, rhs, both);
                // If only the first is ordered, the second is definitely a NaN.
                ordered = self.masm.new_short_label();
                self.paired_number = Some((ordered, both));
            }
        }
        self.masm
            .branch_double(DoubleCondition::Ordered, output, output, ordered);
        if let Some((convert, _)) = paired {
            self.masm.bind(convert);
        }
        if load.is_some() {
            self.masm.move_double_to_gpr(input, output);
        }
        self.branch_on_tag(Condition::NotEqual, input, value::INT32_TAG, self.pinned.scratch, other);
        self.masm.convert_int32_to_double(output, input);
        self.masm.bind(done);
        self.deferred_number_conversions.push((node, other, done));
    }

    /// Rotating the sign bit to the bottom puts all doubles up to and
    /// including the canonical NaN before every non-double tag. Even
    /// the cell tag with the same magnitude bits sorts after the NaN.
    pub(in crate::codegen) fn branch_on_double(&mut self, value: Gpr, invert: bool, target: Label) {
        let scratch = self.pinned.scratch;
        let condition = if invert {
            Condition::Above
        } else {
            Condition::BelowOrEqual
        };
        self.masm.ror64_imm(scratch, value, 63);
        self.masm
            .branch64_imm(condition, scratch, value::CANONICAL_NAN.rotate_left(1) as i64, target);
    }

    pub(super) fn input_has_no_fraction(&self, node: NodeId, index: usize) -> bool {
        use Float64UnaryOp::*;
        matches!(
            self.graph.node(self.graph.node(node).inputs[index]).op,
            Op::Float64Unary {
                op: Floor | Ceil | Round | Trunc | Sign
            } | Op::Int32ToFloat64
                | Op::Uint32ToFloat64
        )
    }

    /// `BoxFloat64`: the tagged number of a double.
    pub(in crate::codegen) fn emit_box_float64(&mut self, node: NodeId) {
        let (input, output) = (self.float_input(node, 0), self.output(node));
        self.box_double(output, input, self.input_has_no_fraction(node, 0), None);
    }

    /// `Float64Unary`: `op` of a double. Floor, ceil and trunc are machine
    /// instructions, fround converts to a float and back, and f16round
    /// rounds to a half. Round corrects ties after rounding to nearest.
    /// Sign compares the input with zero.
    pub(in crate::codegen) fn emit_float64_unary(&mut self, node: NodeId, op: Float64UnaryOp) {
        let (input, output) = (self.float_input(node, 0), self.float_output(node));
        match op {
            Float64UnaryOp::Abs => self.masm.abs_double(output, input),
            Float64UnaryOp::Negate => self.masm.neg_double(output, input),
            Float64UnaryOp::Sqrt => self.masm.sqrt_double(output, input),
            Float64UnaryOp::Floor => self.masm.floor_double(output, input),
            Float64UnaryOp::Ceil => self.masm.ceil_double(output, input),
            Float64UnaryOp::Trunc => self.masm.trunc_double(output, input),
            Float64UnaryOp::Fround => self.masm.round_double_to_float(output, input),
            Float64UnaryOp::F16round => self.masm.round_double_to_half(output, input),
            Float64UnaryOp::Sign => {
                let zero = Self::lowering_fpr(0);
                let (negative, done) = (self.masm.new_short_label(), self.masm.new_short_label());
                self.masm.move_double_imm(zero, 0.0);
                self.masm.move_double(output, input);
                // NB: NaN and the zeros are their own sign, which the output
                //     holds already. The output is written again only after
                //     the last read of the input, so they may share a
                //     register.
                self.masm
                    .branch_double(DoubleCondition::EqualOrUnordered, input, zero, done);
                self.masm
                    .branch_double(DoubleCondition::LessThan, input, zero, negative);
                self.masm.move_double_imm(output, 1.0);
                self.masm.jump(done);
                self.masm.bind(negative);
                self.masm.move_double_imm(output, -1.0);
                self.masm.bind(done);
            }
            Float64UnaryOp::Round => {
                let fraction = Self::lowering_fpr(0);
                let done = self.masm.new_short_label();
                // Rounding to nearest preserves the sign of zero, including for -0.5. Math.round
                // differs only on ties rounded down. The difference is exact for finite inputs
                // and is NaN for infinities and NaN, which keep their rounded value.
                self.masm.round_double_to_nearest(output, input);
                self.masm.sub_double(fraction, input, output);
                self.masm
                    .branch_double(DoubleCondition::LessThanOrUnordered, fraction, 0.5, done);
                self.masm.add_double(output, output, 1.0);
                self.masm.bind(done);
            }
        }
    }

    /// `CallFloat64Function`: calls the runtime's function of doubles. The
    /// registers C calls take their first doubles in (and return the first
    /// in) are lowering registers, which hold no values. A fourth argument
    /// register may hold an input, so it is written after every other input
    /// was read. `Random` draws its number in the code (see
    /// `emit_math_random()`).
    pub(in crate::codegen) fn emit_call_float64_function(
        &mut self,
        node: NodeId,
        function: Float64Function,
    ) -> Result<(), CompileFailure> {
        let address = (self.runtime.float64_functions.0)(function);
        if address == 0 {
            return Err(CompileFailure::MissingRuntimeHelper { opcode: None });
        }
        if function == Float64Function::Random {
            self.emit_math_random(node, address);
            return Ok(());
        }
        for index in 0..function.argument_count() {
            let argument = M::ARGUMENT_FPRS[index];
            assert!(index + 1 == function.argument_count() || argument == Self::lowering_fpr(index));
            self.emit_move(&Move {
                from: self.allocation.inputs(node)[index],
                to: Location::Register(FPR_BASE + argument.0),
            });
        }
        self.masm.call_absolute(address);
        let output = self.float_output(node);
        self.masm.move_double(output, M::ARGUMENT_FPRS[0]);
        Ok(())
    }

    /// `CallFloat64Function` of `Random`: draws the next number of the
    /// XorShift128+ generator of the realm of the native function in input
    /// 0, like `XorShift128PlusRNG::get()` of the runtime does. A generator
    /// whose state is all zeros is not seeded yet: the runtime's function at
    /// `address` seeds it and draws its first number. The node counts as a
    /// call, so no value lives in the argument registers across it.
    fn emit_math_random(&mut self, node: NodeId, address: u64) {
        let layout = &self.runtime.layout;
        let state = layout.realm_random_number_generator_state as i32;
        let [function, realm, low, high, sum] = [0, 1, 2, 3, 4].map(|index| M::ARGUMENT_GPRS[index]);
        let output = self.float_output(node);
        let (seeded, done) = (self.masm.new_short_label(), self.masm.new_short_label());

        self.emit_move(&Move {
            from: self.allocation.inputs(node)[0],
            to: Location::Register(function.0),
        });
        let realm_of_function = Address::new(function, layout.native_function_realm as i32);
        self.emit_load_compressed_cell(realm, &realm_of_function);
        self.masm.load64(low, &Address::new(realm, state));
        self.masm.load64(high, &Address::new(realm, state + 8));
        self.masm.or64(sum, low, high);
        self.masm.branch64_imm(Condition::NotEqual, sum, 0, seeded);
        self.masm.call_absolute(address);
        self.masm.move_double(output, M::ARGUMENT_FPRS[0]);
        self.masm.jump(done);

        self.masm.bind(seeded);

        // NB: The function is not needed from here on, so its register is free.
        let temp = function;
        self.masm
            .store64(&StoreAddress::without_cells(Address::new(realm, state)), high);
        self.masm.add64(sum, high, low);
        self.masm.shl64_imm(temp, low, 23);
        self.masm.xor64(low, low, temp);
        self.masm.shr64_imm(temp, low, 18);
        self.masm.xor64(low, low, temp);
        self.masm.shr64_imm(temp, high, 5);
        self.masm.xor64(temp, temp, high);
        self.masm.xor64(low, low, temp);
        self.masm
            .store64(&StoreAddress::without_cells(Address::new(realm, state + 8)), low);
        self.masm.add64(sum, sum, low);
        // NB: The number is the low 53 bits, scaled to be less than 1.
        self.masm.and64_imm(sum, sum, (1 << 53) - 1);
        self.masm.convert_int64_to_double(output, sum);
        self.masm.mul_double(output, output, 1.0 / (1u64 << 53) as f64);
        self.masm.bind(done);
    }

    /// The right input of arithmetic and comparisons of doubles.
    pub(super) fn double_rhs(&self, node: NodeId) -> DoubleOperand {
        match self.allocation.inputs(node)[1] {
            Location::Constant(bits, _) => DoubleOperand::Constant(f64::from_bits(bits)),
            _ => DoubleOperand::Register(self.float_input(node, 1)),
        }
    }

    /// Binary arithmetic on doubles, including min and max.
    pub(in crate::codegen) fn emit_float64_binary(&mut self, node: NodeId, op: &Op) {
        let (lhs, output) = (self.float_input(node, 0), self.float_output(node));
        let rhs = self.double_rhs(node);
        match op {
            Op::Float64Binary { op: BinaryOp::Add } => self.masm.add_double(output, lhs, rhs),
            Op::Float64Binary { op: BinaryOp::Sub } => self.masm.sub_double(output, lhs, rhs),
            Op::Float64Binary { op: BinaryOp::Mul } => self.masm.mul_double(output, lhs, rhs),
            Op::Float64Binary { op: BinaryOp::Div } => self.masm.div_double(output, lhs, rhs),
            Op::Float64Min => self.masm.min_double(output, lhs, rhs),
            Op::Float64Max => self.masm.max_double(output, lhs, rhs),
            _ => unreachable!("only binary double operations"),
        }
    }

    /// Scaling by an integral power of two is exact here. If the division
    /// underflows the quotient truncates to zero anyway. The product is
    /// the dividend with its low bits cleared toward zero.
    pub(in crate::codegen) fn emit_float64_mod_power_of_two(&mut self, node: NodeId, divisor: u32) {
        debug_assert!(divisor.is_power_of_two());
        let (input, output) = (self.float_input(node, 0), self.float_output(node));
        let temp = Self::lowering_fpr(0);
        if divisor == 1 {
            self.masm.trunc_double(temp, input);
        } else {
            let divisor = f64::from(divisor);
            self.masm.mul_double(temp, input, divisor.recip());
            self.masm.trunc_double(temp, temp);
            self.masm.mul_double(temp, temp, divisor);
        }
        self.masm.sub_double(output, input, temp);

        // A zero remainder has the dividend's sign. Multiplying an infinite
        // or NaN dividend by zero also gives the required NaN.
        let done = self.masm.new_short_label();
        self.masm.branch_double(DoubleCondition::NotEqual, output, 0.0, done);
        self.masm.mul_double(output, input, 0.0);
        self.masm.bind(done);
    }

    /// `Float64Compare`: `comparison` of two doubles, as a boolean. Only
    /// the inequalities hold for NaN.
    pub(in crate::codegen) fn emit_float64_compare(&mut self, node: NodeId, comparison: Comparison) {
        let (lhs, rhs, output) = (self.float_input(node, 0), self.double_rhs(node), self.output(node));
        self.masm
            .compare_double_set(double_condition(comparison), output, lhs, rhs);
    }

    fn number_to_int32_input(&self, node: NodeId) -> Fpr {
        if self.graph.node(node).op == Op::CheckNumberToInt32 {
            // The deferred conversion needs the double and uses lowering register 0.
            Self::lowering_fpr(1)
        } else {
            self.float_input(node, 0)
        }
    }

    /// Truncate scaled numbers whose range rules out overflow and the slow path.
    fn try_truncate_scaled_number(&mut self, value: NodeId, input: Fpr, output: Gpr) -> bool {
        let node = self.graph.node(value);
        let Op::Float64Binary { op } = node.op else {
            return false;
        };
        let Op::Constant(bits) = self.graph.node(node.inputs[1]).op else {
            return false;
        };
        let scale = f64::from_bits(bits);
        match self.graph.node(node.inputs[0]).op {
            // Exclude -1, which could turn INT32_MIN into 2^31.
            Op::Int32ToFloat64
                if (op == BinaryOp::Mul && scale.abs() < 1.0) || (op == BinaryOp::Div && scale.abs() > 1.0) =>
            {
                self.masm.truncate_double_to_int32(output, input);
            }
            // Math.random() is below 1. Scaling by 2^32 is exact, so even at that
            // upper bound the truncated result fits in the low 32 bits.
            Op::CallFloat64Function {
                function: Float64Function::Random,
            } if op == BinaryOp::Mul && (0.0..=(1u64 << 32) as f64).contains(&scale) => {
                self.masm.truncate_double_to_int64(output, input);
            }
            _ => return false,
        }
        true
    }

    /// ToInt32 of a double or a tagged number. Doubles in the int64 range
    /// truncate to an int64 whose low half it is.
    pub(in crate::codegen) fn emit_number_to_int32(&mut self, node: NodeId) {
        let (input, output) = (self.number_to_int32_input(node), self.output(node));
        let conversion = self.graph.node(node);
        let tagged_input = conversion.op == Op::CheckNumberToInt32;
        if !tagged_input && self.try_truncate_scaled_number(conversion.inputs[0], input, output) {
            return;
        }
        let done = self.masm.new_short_label();
        if tagged_input {
            let exit = self.exit_site(node);
            let tagged = self.input(node, 0);
            self.masm.move32(output, tagged);
            self.branch_on_tag(Condition::Equal, tagged, value::INT32_TAG, self.pinned.scratch, done);
            // The remaining numbers are ordered doubles and the canonical NaN.
            let convert = self.masm.new_short_label();
            self.masm.move_gpr_to_double(input, tagged);
            self.masm.branch_double(DoubleCondition::Ordered, input, input, convert);
            self.masm
                .branch64_imm(Condition::NotEqual, tagged, value::CANONICAL_NAN as i64, exit);
            self.masm.bind(convert);
        }
        let large = self.masm.new_label();
        if self.masm.branch_double_to_int32_modular(output, input, large) {
            self.deferred_number_conversions.push((node, large, done));
        }
        self.masm.bind(done);
    }

    pub(in crate::codegen) fn emit_deferred_number_conversions(&mut self) {
        for (node, slow, done) in self.deferred_number_conversions.take() {
            self.annotate(CodeAnnotation::Deferred(node));
            self.masm.bind(slow);
            if self.graph.node(node).op == Op::CheckNumber {
                // The only NaN that is a number is already in the output.
                let exit = self.exit_site(node);
                self.masm.branch64_imm(
                    Condition::NotEqual,
                    self.input(node, 0),
                    value::CANONICAL_NAN as i64,
                    exit,
                );
            } else {
                self.emit_large_conversion(node);
            }
            self.masm.jump(done);
        }
    }

    /// Converts a double out of the int64 range, for which x - floor(x / 2^32) * 2^32
    /// is exact (it is an integer, and every step is), and in [0, 2^32). NaN and
    /// infinities truncate to a number whose low half is 0.
    fn emit_large_conversion(&mut self, node: NodeId) {
        let (input, output) = (self.number_to_int32_input(node), self.output(node));
        let multiple = Self::lowering_fpr(0);
        self.masm.mul_double(multiple, input, 2f64.powi(-32));
        self.masm.floor_double(multiple, multiple);
        self.masm.mul_double(multiple, multiple, 2f64.powi(32));
        self.masm.sub_double(multiple, input, multiple);
        self.masm.truncate_double_to_int64(output, multiple);
        self.masm.move32(output, output);
    }

    /// ToUint8Clamp ( argument ), https://tc39.es/ecma262/#sec-touint8clamp
    /// NB: The input has already undergone ToNumber. Bounds checks also
    ///     handle infinities, before converting the finite value to an integer.
    pub(in crate::codegen) fn emit_float64_to_uint8_clamped(&mut self, node: NodeId) {
        let (input, output) = (self.float_input(node, 0), self.output(node));
        let temp = Self::lowering_fpr(0);
        let done = self.masm.new_short_label();
        // 1. Let number be ? ToNumber(argument).
        // 2. If number is NaN, return +0𝔽.
        // 3. Let mv be the extended mathematical value of number.
        // 4. Let clamped be the result of clamping mv between 0 and 255.
        self.masm.move_imm32(output, 0);
        self.masm
            .branch_double(DoubleCondition::LessThanOrEqualOrUnordered, input, 0.0, done);
        self.masm.move_imm32(output, 255);
        self.masm
            .branch_double(DoubleCondition::GreaterThanOrEqual, input, 255.0, done);
        // 5-9. Round to the nearest integer, ties to even.
        self.masm.round_double_to_nearest(temp, input);
        self.masm.truncate_double_to_int64(output, temp);
        self.masm.bind(done);
    }

    /// `Uint32ToFloat64`: the double of the bits of an int32, as an unsigned
    /// integer.
    pub(in crate::codegen) fn emit_uint32_to_float64(&mut self, node: NodeId) {
        let (input, output) = (self.input(node, 0), self.float_output(node));
        // Every Repr::Int32 is already zero-extended, so this is a signed 64-bit conversion.
        self.masm.convert_int64_to_double(output, input);
    }
}

/// The condition of a comparison of doubles: false if either is NaN, but
/// for the inequalities.
pub(in crate::codegen) fn double_condition(comparison: Comparison) -> DoubleCondition {
    match comparison {
        Comparison::LessThan => DoubleCondition::LessThan,
        Comparison::LessThanEquals => DoubleCondition::LessThanOrEqual,
        Comparison::GreaterThan => DoubleCondition::GreaterThan,
        Comparison::GreaterThanEquals => DoubleCondition::GreaterThanOrEqual,
        Comparison::StrictlyEquals | Comparison::LooselyEquals => DoubleCondition::Equal,
        Comparison::StrictlyInequals | Comparison::LooselyInequals => DoubleCondition::NotEqualOrUnordered,
        Comparison::Below | Comparison::BelowOrEqual | Comparison::Above | Comparison::AboveOrEqual => {
            unreachable!("doubles compare signed")
        }
    }
}
