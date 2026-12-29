/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Lowering of the checks for Date objects and of the loads of their time
//! values.

use super::Codegen;
use crate::asm::{Address, Condition, Label, PortableMacroAssembler};
use crate::ir::{NodeId, value};

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// Date objects are the cells of one class, which has no subclasses.
    fn branch_unless_date(&mut self, node: NodeId, fail: Label) {
        self.branch_unless_input_has_tag(node, 0, value::OBJECT_TAG, fail);
        let scratch = self.pinned.scratch;
        self.emit_load_class(scratch, self.input(node, 1));
        self.masm.branch64_imm(
            Condition::NotEqual,
            scratch,
            self.runtime.layout.date_class as i64,
            fail,
        );
    }

    /// A `CheckDate` node.
    pub(super) fn emit_check_date(&mut self, node: NodeId) {
        let exit = self.exit_site(node);
        self.branch_unless_date(node, exit);
    }

    /// A branch on `BranchCondition::Date`: to `target` where it holds, or
    /// where it does not, with `invert`.
    pub(super) fn emit_branch_on_date(&mut self, node: NodeId, target: Label, invert: bool) {
        if invert {
            self.branch_unless_date(node, target);
            return;
        }
        let other = self.masm.new_label();
        self.branch_unless_date(node, other);
        self.masm.jump(target);
        self.masm.bind(other);
    }

    /// A `LoadDateValue` node.
    pub(super) fn emit_load_date_value(&mut self, node: NodeId) {
        let (date, output) = (self.input(node, 0), self.float_output(node));
        self.masm
            .load_double(output, &Address::new(date, self.runtime.layout.date_value as i32));
    }
}
