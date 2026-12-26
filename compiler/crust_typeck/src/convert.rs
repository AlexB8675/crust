//! Fitting a type to the one that is needed, with the conversions that happen by themselves.

use crust_hir::ExprId;

use crate::check::{Because, Checker, Expected};
use crate::infer::Look;
use crate::types::{Type, TypeId, TypeStore};

impl Checker<'_> {
    /// Compares the type that was found with the one that is needed, and returns the type the value has then.
    pub fn fit(&mut self, id: ExprId, found: TypeId, expected: Option<Expected>) -> TypeId {
        let Some(expected) = expected else { return found };
        if found == TypeId::NEVER || self.infer.unify(found, expected.ty) {
            return found;
        }
        self.convert(id, found, expected).unwrap_or_else(|| {
            self.mismatch(self.value_of(id), found, expected);
            TypeId::ERROR
        })
    }

    /// Converts a pointer or a slice, and returns its new type, or `None` if it can't be converted.
    ///
    /// A `*T` becomes a `*const T` where one is needed, and a `*[T]` a `*const [T]`. This changes nothing in the
    /// program, so later stages don't have to know about it. A pointer to an array becomes a slice.
    fn convert(&mut self, id: ExprId, found: TypeId, expected: Expected) -> Option<TypeId> {
        let (Look::Known(from), Look::Known(to)) = (self.infer.look(found), self.infer.look(expected.ty))
        else {
            return None;
        };
        // Two values that only have to agree with each other can both become `const`.
        let may_become_const = matches!(expected.because, Because::SameAs(_));
        match (from, to) {
            (Type::Pointer { to: from, mutable }, Type::Pointer { to, mutable: needs_mutable })
            | (Type::Slice { of: from, mutable }, Type::Slice { of: to, mutable: needs_mutable }) => {
                let is_allowed = !needs_mutable || may_become_const;
                if mutable == needs_mutable || !is_allowed || !self.infer.unify(from, to) {
                    return None;
                }
                Some(if needs_mutable { found } else { expected.ty })
            }
            (Type::Pointer { to: array, mutable }, Type::Slice { of: to, mutable: needs_mutable }) => {
                let Look::Known(Type::Array { of, .. }) = self.infer.look(array) else { return None };
                let becomes_const = needs_mutable && !mutable;
                if (becomes_const && !may_become_const) || !self.infer.unify(of, to) {
                    return None;
                }
                self.array_pointers.insert(id, found);
                let slice = Type::Slice { of: to, mutable: false };
                Some(if becomes_const { self.infer.types.intern(slice) } else { expected.ty })
            }
            _ => None,
        }
    }

    /// The type of a value that is one of two, which `fit` has accepted: the `const` one if they differ.
    pub fn either(&mut self, first: TypeId, second: TypeId) -> TypeId {
        match (self.infer.look(first), self.infer.look(second)) {
            (
                Look::Known(Type::Pointer { mutable: true, .. }),
                Look::Known(Type::Pointer { mutable: false, .. }),
            )
            | (
                Look::Known(Type::Slice { mutable: true, .. }),
                Look::Known(Type::Slice { mutable: false, .. }),
            ) => second,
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
