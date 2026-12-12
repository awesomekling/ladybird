/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The entry trampoline: how native code enters JIT code.
//!
//! JIT code expects the VM in its pinned register when it is entered, and
//! neither keeps nor restores the pinned VM and scratch registers, which JIT
//! code that calls other JIT code needs to set up or keep for nothing. Native
//! code enters JIT code through the trampoline instead, which saves those
//! registers like the platform ABI wants, loads the VM, and calls the entry:
//! `JitResult trampoline(VM*, ExecutionContext* frame, entry)`, whose result
//! is the entry's.

use ak::Column;
use ak::Zone;

use super::STUB_CODE_LIMIT;
use super::STUB_ZONE_LIMIT;
use super::target_registers;
use crate::CompileFailure;
use crate::asm::FprSet;
use crate::asm::GprSet;
use crate::asm::PortableMacroAssembler;

/// Generates the entry trampoline.
pub fn generate_entry_trampoline<M: PortableMacroAssembler>(
    heap_base: u64,
    offset_mask: u64,
) -> Result<Column<u8>, CompileFailure> {
    let (_, pinned) = target_registers::<M>();
    let arguments = M::ARGUMENT_GPRS;
    let mut saved = GprSet::EMPTY.with(pinned.vm).with(pinned.scratch);
    if let Some(base) = pinned.heap_base {
        saved = saved.with(base);
    }
    let frame = M::frame(saved, FprSet::EMPTY, 0);
    let work = Zone::new(STUB_ZONE_LIMIT, c"JIT entry trampoline");
    let mut code = Column::new(STUB_CODE_LIMIT, c"JIT entry trampoline code");
    let mut masm = M::new(&mut code, &work);
    masm.emit_prologue(&frame);
    masm.move64(pinned.vm, arguments[0]);
    if let Some(base) = pinned.heap_base {
        // The aligned base has a free low byte. BZHI reads just that byte for the number of bits
        // to keep, and the addressing mode subtracts it again when adding the base to the offset.
        assert_eq!(heap_base & 0xff, 0);
        assert!(offset_mask.wrapping_add(1).is_power_of_two());
        masm.move_imm64(base, heap_base | u64::from(offset_mask.trailing_ones()));
    }
    masm.call_register(arguments[2]);
    masm.emit_epilogue(&frame);
    masm.ret();
    let mut cells = crate::asm::NoCells::default();
    masm.finish(&mut cells).map_err(super::assembly_failure)?;
    if cells.held {
        return Err(CompileFailure::CodeGeneration);
    }
    Ok(code)
}
