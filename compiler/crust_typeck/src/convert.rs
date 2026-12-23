//! Fitting a type to the one that is needed, with the conversions that happen by themselves.

use crust_hir::ExprId;

use crate::check::{Because, Checker, Expected};
use crate::infer::Look;
use crate::types::{Type, TypeId};

impl Checker<'_> {
    /// Compares the type that was found with the one that is needed, and returns the type the value has then.
    pub fn fit(&mut self, id: ExprId, found: TypeId, expected: Option<Expected>) -> TypeId {
        let Some(expected) = expected else { return found };
        if found == TypeId::NEVER || self.infer.unify(found, expected.ty) {
            return found;
        }
        self.convert(found, expected).unwrap_or_else(|| {
            self.mismatch(id, found, expected);
            TypeId::ERROR
        })
    }

    /// A `*T` becomes a `*const T` where one is needed. This changes nothing in the program, so later stages
    /// don't have to know about it.
    fn convert(&mut self, found: TypeId, expected: Expected) -> Option<TypeId> {
        let (to, mutable) = self.pointer(found)?;
        let (needed, needs_mutable) = self.pointer(expected.ty)?;
        // Two values that only have to agree with each other can both become `*const T`.
        let is_allowed = !needs_mutable || matches!(expected.because, Because::SameAs(_));
        if mutable == needs_mutable || !is_allowed || !self.infer.unify(to, needed) {
            return None;
        }
        Some(if needs_mutable { found } else { expected.ty })
    }

    /// The type of a value that is one of two, which `fit` has accepted: `*const T` if one of them is.
    pub fn either(&mut self, first: TypeId, second: TypeId) -> TypeId {
        match (self.pointer(first), self.pointer(second)) {
            (Some((_, true)), Some((_, false))) => second,
            _ => first,
        }
    }

    /// What a pointer points to, and whether that can be changed through it. `None` for all other types.
    pub fn pointer(&mut self, ty: TypeId) -> Option<(TypeId, bool)> {
        match self.infer.look(ty) {
            Look::Known(Type::Pointer { to, mutable }) => Some((to, mutable)),
            _ => None,
        }
    }
}
