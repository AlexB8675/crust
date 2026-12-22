//! The checks that operators need: overflow, shifts and division.

use crust_hir::BinaryOp;
use crust_source::Span;
use crust_typeck::{IntType, Type, TypeId};

use super::Builder;
use crate::mir::*;

impl Builder<'_> {
    fn int_type(&self, operand: Operand) -> Option<(IntType, TypeId)> {
        let id = self.operand_type(operand);
        match self.types.get(id) {
            Type::Int(ty) => Some((ty, id)),
            _ => None,
        }
    }

    /// Adds the checks for `left op right`, and returns the operation itself.
    pub(super) fn arithmetic(&mut self, op: BinaryOp, left: Operand, right: Operand, span: Span) -> Rvalue {
        use BinaryOp::*;
        let Some((ty, id)) = self.int_type(left) else {
            return Rvalue::Binary(op, left, right);
        };
        let right = match op {
            Add | Sub | Mul if self.options.overflow_checks => {
                let overflows = self.store(Rvalue::Overflows(op, left, right), self.common.bool, span);
                self.panic_if(overflows, PanicKind::Overflow(op), span);
                right
            }
            Div | Rem => {
                self.check_division(left, right, ty, id, span);
                right
            }
            Shl | Shr => self.shift_amount(right, ty, id, span),
            _ => right,
        };
        Rvalue::Binary(op, left, right)
    }

    /// Stores whether an operand equals a constant.
    fn equals(&mut self, operand: Operand, constant: i128, ty: TypeId, span: Span) -> Operand {
        let value = Rvalue::Binary(BinaryOp::Eq, operand, Operand::Int(constant, ty));
        self.store(value, self.common.bool, span)
    }

    /// Dividing by zero, and the smallest integer by -1, panic in every build.
    fn check_division(&mut self, left: Operand, right: Operand, ty: IntType, id: TypeId, span: Span) {
        let can_be = |value| !matches!(right, Operand::Int(constant, _) if constant != value);
        if can_be(0) {
            let is_zero = self.equals(right, 0, id, span);
            self.panic_if(is_zero, PanicKind::DivideByZero, span);
        }
        if ty.signed() && can_be(-1) {
            let is_smallest = self.equals(left, ty.min(), id, span);
            let is_minus_one = self.equals(right, -1, id, span);
            let both = Rvalue::Binary(BinaryOp::BitAnd, is_smallest, is_minus_one);
            let overflows = self.store(both, self.common.bool, span);
            self.panic_if(overflows, PanicKind::DivideOverflow, span);
        }
    }

    /// Converts a shift amount to the type of the value, after checking it or keeping only its low bits.
    fn shift_amount(&mut self, amount: Operand, ty: IntType, id: TypeId, span: Span) -> Operand {
        let bits = i128::from(ty.bits());
        if let Operand::Int(constant, _) = amount
            && (0..bits).contains(&constant)
        {
            return Operand::Int(constant, id);
        }
        if self.options.overflow_checks {
            // As a `u64`, a negative amount is larger than any width.
            let unsigned = self.convert(amount, self.common.u64, span);
            let limit = Operand::Int(bits, self.common.u64);
            let too_large = self.store(Rvalue::Binary(BinaryOp::Ge, unsigned, limit), self.common.bool, span);
            self.panic_if(too_large, PanicKind::ShiftTooLarge, span);
            return self.convert(amount, id, span);
        }
        let amount = self.convert(amount, id, span);
        self.store(Rvalue::Binary(BinaryOp::BitAnd, amount, Operand::Int(bits - 1, id)), id, span)
    }

    fn convert(&mut self, operand: Operand, to: TypeId, span: Span) -> Operand {
        if self.operand_type(operand) == to {
            return operand;
        }
        self.store(Rvalue::Cast(operand, to), to, span)
    }

    /// Negating the smallest integer doesn't fit.
    pub(super) fn check_negation(&mut self, operand: Operand, span: Span) {
        if self.options.overflow_checks
            && let Some((ty, id)) = self.int_type(operand)
        {
            let is_smallest = self.equals(operand, ty.min(), id, span);
            self.panic_if(is_smallest, PanicKind::NegOverflow, span);
        }
    }
}
