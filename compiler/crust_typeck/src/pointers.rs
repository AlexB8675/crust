//! Checks expressions that make or use pointers.

use crust_hir::{BinaryOp, ExprId, ExprKind, LocalId};
use crust_resolve::StaticId;

use crate::check::{Because, Checker, Expected, Needs};
use crate::infer::{Kind, Look};
use crate::members::{Builtin, Member};
use crate::types::{IntType, MAX_TYPE_DEPTH, Type, TypeId, TypeStore};

#[derive(Clone, Copy)]
pub(crate) enum Variable {
    Local(LocalId),
    /// A global variable.
    Static(StaticId),
}

/// How an expression gets to the memory it stands for.
pub(crate) enum Access {
    Variable(Variable),
    /// Through the pointer or slice `pointer`, or through the last of several that start there, whose type is
    /// `last`.
    Pointer {
        pointer: ExprId,
        last: TypeId,
        mutable: bool,
    },
    /// It is a calculated value, which only lives until its statement ends.
    Temporary,
}

impl Checker<'_> {
    pub fn access(&mut self, place: ExprId) -> Access {
        match self.body.exprs[place].kind {
            ExprKind::Local(local) => Access::Variable(Variable::Local(local)),
            ExprKind::Static(id) => Access::Variable(Variable::Static(id)),
            ExprKind::Deref(pointer) => self.access_through(pointer, 1),
            ExprKind::Index { base, .. } => self.access_to_values(base),
            ExprKind::Field { base, .. } => self.access_through(base, self.derefs(base)),
            _ => Access::Temporary,
        }
    }

    /// How to get to what `base` leads to after following this many pointers.
    pub fn access_through(&mut self, base: ExprId, derefs: u32) -> Access {
        if derefs == 0 {
            return self.access(base);
        }
        let mut last = self.type_of(base);
        for _ in 1..derefs {
            last = self.pointer(last).map_or(TypeId::ERROR, |(to, _)| to);
        }
        let mutable = match self.infer.look(last) {
            Look::Known(Type::Pointer { mutable, .. } | Type::Slice { mutable, .. }) => mutable,
            // This is an error, and nothing more should be reported.
            _ => true,
        };
        Access::Pointer { pointer: base, last, mutable }
    }

    /// How to get to the values that `base[…]` stands for.
    pub fn access_to_values(&mut self, base: ExprId) -> Access {
        match self.infer.look(self.type_of(base)) {
            Look::Known(Type::Array { .. }) => self.access(base),
            _ => self.access_through(base, 1),
        }
    }

    /// Whether a variable is declared with `mut`.
    pub fn can_change(&self, variable: Variable) -> bool {
        match variable {
            Variable::Local(local) => self.body.locals[local].mutable,
            Variable::Static(id) => self.program.statics[id].mutable,
        }
    }

    /// Whether an address that is taken there can be used for changes.
    pub fn is_mutable(&self, access: Access) -> bool {
        match access {
            Access::Variable(variable) => self.can_change(variable),
            Access::Pointer { mutable, .. } => mutable,
            Access::Temporary => false,
        }
    }

    /// Reports a place that is assigned to but can't change. Whole variables of the function are left to a later
    /// stage, which knows whether this is their first value.
    pub fn check_can_change(&mut self, place: ExprId) {
        if self.type_of(place) == TypeId::ERROR {
            return;
        }
        let is_local = matches!(self.body.exprs[place].kind, ExprKind::Local(_));
        match self.access(place) {
            Access::Pointer { pointer, last, mutable: false } => {
                self.changed_through_const(place, "changed here".into(), pointer, last);
            }
            Access::Variable(variable) if !is_local && !self.can_change(variable) => {
                self.change_of_immutable(place, "changed here".into(), variable);
            }
            Access::Temporary => self.change_of_temporary(place),
            Access::Pointer { .. } | Access::Variable(_) => {}
        }
    }

    pub fn address_of(&mut self, id: ExprId, place: ExprId, expected: Option<Expected>) -> TypeId {
        let to = self.addressed(place, expected);
        // With the known type instead of a variable, its depth is known too.
        let to = self.infer.shallow(to);
        match to {
            TypeId::ERROR => return to,
            TypeId::NEVER => {
                self.never_has_a_value("&", place);
                return TypeId::ERROR;
            }
            _ => {}
        }
        let access = self.access(place);
        let mutable = self.is_mutable(access);
        self.nested_type(id, Type::Pointer { to, mutable })
    }

    /// Adds a type made from those of other expressions, and reports one that is too deep.
    pub fn nested_type(&mut self, id: ExprId, ty: Type) -> TypeId {
        let ty = self.infer.types.intern(ty);
        if self.infer.types.depth(ty) > MAX_TYPE_DEPTH {
            self.type_too_deep(self.body.exprs[id].span);
            return TypeId::ERROR;
        }
        ty
    }

    /// Reports the address of a temporary value where it would be kept after its statement. `id` is a value that
    /// a `let`, an assignment or a `return` keeps, or a part of it.
    pub fn check_kept_addresses(&mut self, id: ExprId) {
        if !self.kept_values.insert(id) {
            return;
        }
        match self.body.exprs[id].kind {
            ExprKind::AddressOf(place) => self.check_kept_address(id, place),
            ExprKind::Slice { base, .. } => self.check_kept_values(id, base),
            ExprKind::MethodCall { base, .. }
                if let Some(Member::Builtin(Builtin::AsPtr | Builtin::GetUnchecked)) =
                    self.members_used.get(&id) =>
            {
                self.check_kept_values(id, base);
            }
            ExprKind::Block { tail: Some(value), .. }
            | ExprKind::Cast { value, .. }
            | ExprKind::Repeat { value, .. } => {
                self.check_kept_addresses(value);
            }
            // The distance between two pointers isn't an address.
            ExprKind::Binary { op: BinaryOp::Add | BinaryOp::Sub, left, .. }
                if self.pointer(self.type_of(id)).is_some() =>
            {
                self.check_kept_addresses(left);
            }
            ExprKind::If { then, otherwise: Some(otherwise), .. } => {
                self.check_kept_addresses(then);
                self.check_kept_addresses(otherwise);
            }
            ExprKind::Match { ref arms, .. } => {
                arms.iter().for_each(|arm| self.check_kept_addresses(arm.body));
            }
            ExprKind::Tuple(ref values) | ExprKind::Array(ref values) => {
                values.iter().for_each(|value| self.check_kept_addresses(*value));
            }
            ExprKind::Construct { ref fields, .. } => {
                fields.iter().for_each(|(_, value)| self.check_kept_addresses(*value));
            }
            _ => {}
        }
    }

    /// Checks an expression that gives the address of `place`.
    fn check_kept_address(&mut self, id: ExprId, place: ExprId) {
        if self.type_of(id) == TypeId::ERROR {
            return;
        }
        match self.access(place) {
            Access::Temporary => self.address_of_temporary(id, place),
            Access::Pointer { pointer, .. } => self.check_kept_pointer(pointer, self.derefs(pointer).max(1)),
            Access::Variable(_) => {}
        }
    }

    /// Checks an expression that gives the address of the values in `base`.
    fn check_kept_values(&mut self, id: ExprId, base: ExprId) {
        let (derefs, mut owner) = (self.derefs(base), self.type_of(base));
        for _ in 0..derefs {
            owner = self.pointer(owner).map_or(TypeId::ERROR, |(to, _)| to);
        }
        match self.infer.look(owner) {
            Look::Known(Type::Array { .. }) if derefs == 0 => self.check_kept_address(id, base),
            Look::Known(Type::Array { .. }) => self.check_kept_pointer(base, derefs),
            // The address is stored in this pointer or slice, or it comes from a text.
            _ => self.check_kept_pointer(base, derefs + 1),
        }
    }

    /// Checks the last of `derefs` pointers, which start with the value of `pointer`. Those that are stored in a
    /// variable or behind another pointer stay.
    fn check_kept_pointer(&mut self, mut pointer: ExprId, derefs: u32) {
        for _ in 1..derefs {
            let ExprKind::AddressOf(place) = self.body.exprs[pointer].kind else { return };
            pointer = place;
        }
        self.check_kept_addresses(pointer);
    }

    /// How many pointers are followed on the left side of a `.`.
    fn derefs(&self, base: ExprId) -> u32 {
        self.adjustments.get(&base).map_or(0, |adjustment| adjustment.derefs)
    }

    /// Finds what `pointer` points to, for `*pointer`.
    pub fn target(&mut self, pointer: ExprId) -> TypeId {
        let ty = self.expr(pointer, None);
        match self.infer.look(ty) {
            Look::Known(Type::Pointer { to, .. }) => to,
            Look::Known(Type::Error) => ty,
            Look::Open(Kind::Any | Kind::Diverging) => {
                self.not_known_yet(pointer, "used as a pointer here", "*i32");
                self.infer.unify(ty, TypeId::ERROR);
                TypeId::ERROR
            }
            _ => {
                self.wrong_operand("*", Needs::Pointer, ty, pointer);
                TypeId::ERROR
            }
        }
    }

    /// Checks `left op right` or `left op= right`, whose left side is a pointer of type `first`.
    pub fn pointer_operator(
        &mut self,
        op: BinaryOp,
        first: TypeId,
        left: ExprId,
        right: ExprId,
        is_assignment: bool,
    ) -> TypeId {
        let same = Some(Expected { ty: first, because: Because::SameAs(left) });
        match op {
            BinaryOp::Add => {
                let Some(count) = self.right_operand(op, right, None) else { return TypeId::ERROR };
                self.count(right, count);
                first
            }
            BinaryOp::Sub => {
                let Some(second) = self.right_operand(op, right, None) else { return TypeId::ERROR };
                if is_assignment || self.pointer(second).is_none() {
                    self.count(right, second);
                    return first;
                }
                match self.fit(right, second, same) {
                    TypeId::ERROR => TypeId::ERROR,
                    _ => TypeId::ISIZE,
                }
            }
            op if op.is_comparison() => {
                self.right_operand(op, right, same).map_or(TypeId::ERROR, |_| TypeId::BOOL)
            }
            op => {
                self.wrong_operand(op.symbol(), Needs::of(op), first, left);
                self.expr(right, None);
                TypeId::ERROR
            }
        }
    }

    /// Checks a number of values to move a pointer by, now or once its type is known.
    pub fn count(&mut self, id: ExprId, ty: TypeId) {
        match self.infer.look(ty) {
            Look::Open(_) => self.counts.push((id, ty)),
            Look::Known(ty) if is_count(ty) => {}
            Look::Known(_) => self.wrong_count(id, ty),
        }
    }

    /// Decides the counts that are still open. Those that nothing else has decided can be negative.
    pub fn decide_counts(&mut self) {
        for (id, ty) in std::mem::take(&mut self.counts) {
            match self.infer.look(ty) {
                Look::Known(ty) if is_count(ty) => {}
                Look::Open(Kind::Int | Kind::Diverging) => _ = self.infer.unify(ty, TypeId::ISIZE),
                // A variable without a type is reported where it is declared.
                Look::Open(Kind::Any) => {}
                Look::Known(_) | Look::Open(Kind::Float) => self.wrong_count(id, ty),
            }
        }
    }
}

fn is_count(ty: Type) -> bool {
    matches!(ty, Type::Int(IntType::Isize | IntType::Usize) | Type::Error | Type::Never)
}
