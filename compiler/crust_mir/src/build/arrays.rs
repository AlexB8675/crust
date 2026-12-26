//! Builds what works on several values at once: arrays, slices and text, with the checks that their parts exist.

use crust_hir::{BinaryOp, ExprId};
use crust_source::{Id, Span};
use crust_typeck::{Builtin, Type, TypeId};

use super::Builder;
use crate::mir::*;

/// Values that lie next to each other in memory.
#[derive(Clone, Copy)]
enum Values {
    Array {
        place: Place,
        len: u64,
    },
    /// A slice or a text.
    Slice(Operand),
    /// Nobody knows how many values there are.
    Pointer(Operand),
}

pub(super) fn usize(value: u64) -> Operand {
    Operand::Int(value.into(), TypeId::USIZE)
}

impl Builder<'_> {
    /// Runs what leads to the values that `[…]` works on, or returns `None` if that never finishes. `may_write`
    /// says whether something that runs before they are used could change the way there.
    fn values(&mut self, base: ExprId, may_write: bool) -> Option<Values> {
        let span = self.span(base);
        let values = match self.types.get(self.type_of(base)) {
            Type::Array { len, .. } => {
                let place = self.place(base);
                // Using or changing one value needs all of them to be there.
                self.mark_read(base);
                Values::Array { place: self.keep_place(place, span, may_write), len }
            }
            Type::Pointer { to, .. } => {
                let pointer = self.operand_before(base, may_write);
                match self.types.get(to) {
                    Type::Array { len, .. } => Values::Array { place: self.pointed_to(pointer), len },
                    _ => Values::Pointer(pointer),
                }
            }
            Type::Slice { .. } | Type::Str => Values::Slice(self.operand_before(base, may_write)),
            _ => {
                self.expr_into(None, base);
                return None;
            }
        };
        self.current.map(|_| values)
    }

    /// The pointer to the first of the values that a `for` goes through, which has the type `ty`, and how many there
    /// are. Both are read once. Returns `None` if that never finishes.
    pub(super) fn all_values(&mut self, id: ExprId, ty: TypeId) -> Option<(Operand, Operand)> {
        let span = self.span(id);
        let values = self.values(id, false)?;
        let pointer = self.first_pointer(values, ty, span);
        let len = self.len(values, span).expect("type checking wants to know how many there are");
        Some((pointer, len))
    }

    /// The array that a `for` takes copies from. It is copied itself if the loop could change it. Returns `None` if that
    /// never finishes.
    pub(super) fn unchanged_array(&mut self, id: ExprId, may_write: bool) -> Option<Place> {
        let place = self.place(id);
        self.mark_read(id);
        self.current?;
        let can_change = may_write && !self.is_in_constant(id);
        match self.keep(Operand::Copy(place), self.span(id), can_change) {
            Operand::Copy(kept) => Some(kept),
            _ => unreachable!("a place stays one"),
        }
    }

    /// The place of `base[index]`, or `None` if one of the two never finishes.
    pub(super) fn element(&mut self, id: ExprId, base: ExprId, index: ExprId) -> Option<Place> {
        let span = self.span(id);
        let values = self.values(base, self.may_write[index.index()])?;
        let index = self.operand(index);
        self.current?;
        let (pointer, ty) = match values {
            Values::Array { place, len } => return Some(self.array_element(place, len, index, span)),
            Values::Slice(slice) => {
                self.check_index(index, values, span);
                let ty = self.types.pointer_in(self.operand_type(slice));
                (self.store(Rvalue::Pointer(slice), ty, span), ty)
            }
            Values::Pointer(pointer) => (pointer, self.operand_type(pointer)),
        };
        let element = self.store(Rvalue::Offset { pointer, by: index }, ty, span);
        Some(self.pointed_to(element))
    }

    fn array_element(&mut self, array: Place, len: u64, index: Operand, span: Span) -> Place {
        if let Operand::Int(constant, _) = index
            && constant < len.into()
            && let Ok(constant) = u32::try_from(constant)
        {
            return self.project(array, Projection::Element(constant));
        }
        // The place is used later, when a variable with the index could already have another value.
        let slot = match self.keep(index, span, true) {
            Operand::Copy(Place { slot, path }) if path.is_empty() => slot,
            index => self.temporary_with(Rvalue::Use(index), TypeId::USIZE, span),
        };
        self.check_index(Operand::Copy(slot.into()), Values::Array { place: array, len }, span);
        self.project(array, Projection::Index(slot))
    }

    /// How many values there are, if that is known.
    fn len(&mut self, values: Values, span: Span) -> Option<Operand> {
        match values {
            Values::Array { len, .. } => Some(usize(len)),
            Values::Slice(slice) => Some(self.store(Rvalue::Len(slice), TypeId::USIZE, span)),
            Values::Pointer(_) => None,
        }
    }

    /// Checks that there is a value with this index, unless the program has no checks.
    fn check_index(&mut self, index: Operand, values: Values, span: Span) {
        if self.options.checks
            && let Some(len) = self.len(values, span)
        {
            let exists = self.store(Rvalue::Binary(BinaryOp::Lt, index, len), TypeId::BOOL, span);
            self.panic_unless(exists, PanicKind::Index { index, len }, span);
        }
    }

    /// Builds `&base[from..to]`.
    pub(super) fn slice(
        &mut self,
        id: ExprId,
        base: ExprId,
        from: Option<ExprId>,
        to: Option<ExprId>,
    ) -> Option<Rvalue> {
        let span = self.span(id);
        let [from_writes, to_writes] =
            [from, to].map(|end| end.is_some_and(|end| self.may_write[end.index()]));
        let values = self.values(base, from_writes || to_writes)?;
        let from = from.map(|from| self.operand_before(from, to_writes));
        let to = to.map(|to| self.operand(to));
        self.current?;

        let len = self.len(values, span);
        let start = from.unwrap_or(usize(0));
        let end = to.or(len).expect("type checking wants an end for what has no length");
        self.check_order(start, end, PanicKind::SliceOrder { from: start, to: end }, span);
        if let (Some(end), Some(len)) = (to, len) {
            self.check_order(end, len, PanicKind::SliceEnd { end, len }, span);
        }
        let ty = self.body_types.exprs[id];
        if self.options.checks
            && let (TypeId::STR, Values::Slice(text), Some(len)) = (ty, values, len)
        {
            for at in [from, to].into_iter().flatten().filter(|at| *at != usize(0)) {
                let is_start = self.store(Rvalue::IsCharStart { text, at }, TypeId::BOOL, span);
                self.panic_unless(is_start, PanicKind::InsideCharacter { at, len }, span);
            }
        }

        let ty = self.types.pointer_in(ty);
        let mut pointer = self.first_pointer(values, ty, span);
        if start != usize(0) {
            pointer = self.store(Rvalue::Offset { pointer, by: start }, ty, span);
        }
        let len = match (start, end) {
            (Operand::Int(0, _), _) => end,
            (Operand::Int(start, _), Operand::Int(end, _)) if start <= end => {
                Operand::Int(end - start, TypeId::USIZE)
            }
            _ => self.store(Rvalue::Binary(BinaryOp::Sub, end, start), TypeId::USIZE, span),
        };
        Some(Rvalue::Slice { pointer, len })
    }

    /// Checks that one end of a slice doesn't come after another, unless that is already known or the program has no
    /// checks.
    fn check_order(&mut self, first: Operand, second: Operand, panic: PanicKind, span: Span) {
        let is_known = match (first, second) {
            (Operand::Int(0, _), _) => true,
            (Operand::Int(first, _), Operand::Int(second, _)) => first <= second,
            _ => false,
        };
        if self.options.checks && !is_known {
            let fits = self.store(Rvalue::Binary(BinaryOp::Le, first, second), TypeId::BOOL, span);
            self.panic_unless(fits, panic, span);
        }
    }

    /// The pointer to the first of these values, which has the type `ty`.
    fn first_pointer(&mut self, values: Values, ty: TypeId, span: Span) -> Operand {
        let pointer = match values {
            Values::Array { place, .. } => match self.address_of_place(place) {
                Rvalue::Use(pointer) => Rvalue::Cast(pointer, ty),
                address => address,
            },
            Values::Slice(slice) => Rvalue::Pointer(slice),
            Values::Pointer(pointer) => return pointer,
        };
        self.store(pointer, ty, span)
    }

    /// The slice of all values in the array that a pointer leads to.
    pub(super) fn whole_array(&self, pointer: Operand, pointer_type: TypeId) -> Rvalue {
        let Type::Pointer { to, .. } = self.types.get(pointer_type) else {
            unreachable!("only pointers become slices")
        };
        let Type::Array { len, .. } = self.types.get(to) else { unreachable!("only arrays become slices") };
        Rvalue::Slice { pointer, len: usize(len) }
    }

    /// Builds a call of a function that the language gives to arrays, slices and text. Returns `None` if
    /// something in it never finishes.
    pub(super) fn builtin(
        &mut self,
        id: ExprId,
        builtin: Builtin,
        base: ExprId,
        args: &[ExprId],
    ) -> Option<Rvalue> {
        let (span, ty) = (self.span(id), self.type_of(id));
        if let (Builtin::Len, Type::Array { len, .. }) = (builtin, self.types.get(self.member_type(base))) {
            // The array itself isn't needed, which matters for a large constant.
            self.expr_into(None, base);
            return self.current.map(|_| Rvalue::Use(usize(len)));
        }
        let place = self.member_place(base);
        self.current?;
        let values = match self.types.get(self.place_type(place)) {
            Type::Array { len, .. } => Values::Array { place, len },
            _ => Values::Slice(Operand::Copy(place)),
        };
        Some(match (builtin, values) {
            (Builtin::Len, _) => Rvalue::Len(Operand::Copy(place)),
            (Builtin::AsBytes, _) => Rvalue::Cast(Operand::Copy(place), ty),
            (Builtin::AsPtr, _) => Rvalue::Use(self.first_pointer(values, ty, span)),
            (Builtin::GetUnchecked, _) => {
                let pointer = self.first_pointer(values, ty, span);
                let by = self.operand(args[0]);
                self.current?;
                Rvalue::Offset { pointer, by }
            }
        })
    }
}
