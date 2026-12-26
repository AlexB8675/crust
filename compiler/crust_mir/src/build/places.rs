//! Finds the memory that expressions stand for, and builds what pointers need.

use crust_hir::{BinaryOp, ExprId, ExprKind, UnaryOp};
use crust_source::Span;
use crust_typeck::{Adjustment, Member, Type, TypeId};

use super::{Builder, slot_of};
use crate::mir::*;

impl Builder<'_> {
    /// Finds the place that an expression stands for, after running what leads there. A value that has no
    /// place gets a temporary slot.
    pub(super) fn place(&mut self, id: ExprId) -> Place {
        match self.body.exprs[id].kind {
            ExprKind::Local(local) => slot_of(local).into(),
            ExprKind::Static(global) => {
                self.global(GlobalId::Static(global), self.typed.statics[global].pointer, self.span(id))
            }
            ExprKind::Const(constant) if self.constant(id).is_none() => {
                self.global(GlobalId::Const(constant), self.typed.consts[constant].pointer, self.span(id))
            }
            ExprKind::Deref(pointer) => {
                let pointer = self.operand(pointer);
                self.pointed_to(pointer)
            }
            // If it never finishes, nothing more is built, and any place will do.
            ExprKind::Index { base, index } => self.element(id, base, index).unwrap_or(Slot::RETURN.into()),
            ExprKind::Field { base, .. } => {
                let base = self.member_place(base);
                match self.body_types.members.get(&id) {
                    Some(Member::Field(index)) if self.current.is_some() => {
                        self.project(base, Projection::Field(*index))
                    }
                    // `base` never finishes, so any place will do.
                    _ => base,
                }
            }
            _ => {
                let slot = self.temporary(self.type_of(id));
                self.expr_into(Some(slot.into()), id);
                slot.into()
            }
        }
    }

    /// The memory of a constant or a global variable. Its address, which has the type `pointer`, is stored first.
    fn global(&mut self, id: GlobalId, pointer: TypeId, span: Span) -> Place {
        let address = self.store(Rvalue::AddressOfGlobal(id), pointer, span);
        self.pointed_to(address)
    }

    /// Whether an expression is a constant that is in memory, or a part of one.
    pub(super) fn is_in_constant(&self, id: ExprId) -> bool {
        match self.body.exprs[id].kind {
            ExprKind::Const(_) => self.constant(id).is_none(),
            ExprKind::Field { base, .. } => {
                self.body_types.adjustment(base).derefs == 0 && self.is_in_constant(base)
            }
            ExprKind::Index { base, .. } => {
                matches!(self.types.get(self.type_of(base)), Type::Array { .. }) && self.is_in_constant(base)
            }
            _ => false,
        }
    }

    /// The place whose field or method is used: `base`, or what it leads to after some pointers.
    pub(super) fn member_place(&mut self, base: ExprId) -> Place {
        let derefs = self.body_types.adjustment(base).derefs;
        if derefs == 0 {
            let place = self.place(base);
            // Changing one field needs a value in all of them.
            self.mark_read(base);
            return place;
        }
        let pointer = self.operand(base);
        let first = self.pointed_to(pointer);
        (1..derefs).fold(first, |place, _| self.pointed_to(Operand::Copy(place)))
    }

    /// The type of that place.
    pub(super) fn member_type(&self, base: ExprId) -> TypeId {
        let derefs = self.body_types.adjustment(base).derefs;
        (0..derefs).fold(self.type_of(base), |ty, _| match self.types.get(ty) {
            Type::Pointer { to, .. } => to,
            _ => unreachable!("only pointers are followed"),
        })
    }

    /// What a method gets for `self`. `may_write` says whether its other arguments could change that.
    pub(super) fn receiver(&mut self, base: ExprId, may_write: bool) -> Operand {
        let (mut place, span) = (self.member_place(base), self.span(base));
        let Adjustment { derefs, address } = self.body_types.adjustment(base);
        if let Some(pointer) = address
            && matches!(self.types.get(pointer), Type::Pointer { mutable: true, .. })
            && derefs == 0
            && self.is_in_constant(base)
        {
            // The method can change its copy, but not the constant.
            place = self.temporary_with(Rvalue::Use(Operand::Copy(place)), self.type_of(base), span).into();
        }
        let value = match address {
            None => Operand::Copy(place),
            Some(ty) => match self.address_of_place(place) {
                Rvalue::Use(pointer) => pointer,
                address => return self.store(address, ty, span),
            },
        };
        self.keep(value, span, may_write)
    }

    /// Like `keep`, for a place itself: what is in it may change, but not where it is. For that, the last pointer
    /// on the way there is copied.
    pub(super) fn keep_place(&mut self, place: Place, span: Span, may_write: bool) -> Place {
        let Path { start, len } = place.path;
        let steps = place.path.steps(&self.projections);
        let Some(last) = steps.iter().rposition(|step| *step == Projection::Deref) else { return place };
        let before = if last == 0 { Path::default() } else { Path { start, len: last as u32 } };
        let after = start as usize + last..start as usize + len as usize;
        let pointer = Operand::Copy(Place { slot: place.slot, path: before });
        match self.keep(pointer, span, may_write) {
            Operand::Copy(kept) if Operand::Copy(kept) != pointer => {
                after.fold(kept, |place, step| self.project(place, self.projections[step]))
            }
            _ => place,
        }
    }

    pub(super) fn pointed_to(&mut self, pointer: Operand) -> Place {
        match pointer {
            Operand::Copy(place) if self.current.is_some() => self.project(place, Projection::Deref),
            // The code can't be reached, so nothing is built, and any place will do.
            _ => Slot::RETURN.into(),
        }
    }

    /// The place one step further.
    pub(super) fn project(&mut self, place: Place, step: Projection) -> Place {
        let Path { mut start, len } = place.path;
        let (from, to) = (start as usize, start as usize + len as usize);
        if to != self.projections.len() {
            // Something else comes after the steps so far, so they are repeated at the end.
            start = self.projections.len() as u32;
            self.projections.extend_from_within(from..to);
        }
        self.projections.push(step);
        Place { slot: place.slot, path: Path { start, len: len + 1 } }
    }

    pub(super) fn place_type(&self, place: Place) -> TypeId {
        let steps = place.path.steps(&self.projections).iter();
        steps.fold(self.slots[place.slot].ty, |ty, step| step.leads_to(ty, self.types))
    }

    /// Marks that the source uses a variable, if `id` is one.
    pub(super) fn mark_read(&mut self, id: ExprId) {
        if let ExprKind::Local(local) = self.body.exprs[id].kind {
            self.statement(StatementKind::Read(slot_of(local)), self.span(id));
        }
    }

    /// Marks that the source has assigned to a variable, if `id` is one.
    pub(super) fn mark_change(&mut self, id: ExprId, span: Span) {
        if let ExprKind::Local(local) = self.body.exprs[id].kind {
            self.statement(StatementKind::Change(slot_of(local)), span);
        }
    }

    pub(super) fn address_of(&mut self, id: ExprId) -> Rvalue {
        let place = self.place(id);
        self.mark_read(id);
        self.address_of_place(place)
    }

    pub(super) fn address_of_place(&mut self, place: Place) -> Rvalue {
        let Path { start, len } = place.path;
        if let Some(Projection::Deref) = place.path.steps(&self.projections).last() {
            // `&*p` is `p`.
            let path = if len == 1 { Path::default() } else { Path { start, len: len - 1 } };
            return Rvalue::Use(Operand::Copy(Place { slot: place.slot, path }));
        }
        // Code that can't be reached has no places of its own.
        if self.current.is_some() && !place.path.follows_pointer(&self.projections) {
            self.slots[place.slot].address_taken = true;
        }
        Rvalue::AddressOf(place)
    }

    /// Builds `left op right`, with a pointer on the left side.
    pub(super) fn pointer_arithmetic(
        &mut self,
        op: BinaryOp,
        left: Operand,
        right: Operand,
        span: Span,
    ) -> Rvalue {
        let right_type = self.operand_type(right);
        match (op, self.types.get(right_type)) {
            (BinaryOp::Add, _) => Rvalue::Offset { pointer: left, by: self.as_signed(right) },
            (BinaryOp::Sub, Type::Pointer { .. }) => Rvalue::Distance(left, right),
            (BinaryOp::Sub, _) => {
                let by = match self.as_signed(right) {
                    // Both of these can wrap, but then the pointer is far out of bounds anyway.
                    Operand::Int(value, TypeId::ISIZE) => {
                        Operand::Int((value as i64).wrapping_neg().into(), TypeId::ISIZE)
                    }
                    _ => self.store(Rvalue::Unary(UnaryOp::Neg, right), right_type, span),
                };
                Rvalue::Offset { pointer: left, by }
            }
            _ => Rvalue::Binary(op, left, right),
        }
    }

    /// Gives small constants the same type, whatever type they have in the source.
    fn as_signed(&self, count: Operand) -> Operand {
        match count {
            Operand::Int(value, _) if (0..1 << 32).contains(&value) => Operand::Int(value, TypeId::ISIZE),
            _ => count,
        }
    }
}
