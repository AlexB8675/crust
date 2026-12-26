//! Checks arrays, slices and text: new ones, their parts, and the functions that the language gives them.

use crust_hir::{ExprId, ExprKind, Length};
use crust_source::{Ident, Symbol};

use crate::check::{Because, Checker, Expected, is_incomplete};
use crate::infer::{Kind, Look};
use crate::members::{Adjustment, Builtin, Member};
use crate::types::{Type, TypeId, known_length};

/// What `[…]` works on.
enum Indexed {
    /// It has a number of these values, which each index is compared with.
    Values(TypeId),
    /// A pointer to one of these values, or to several. Nobody knows how many.
    Pointer(TypeId),
    Text,
    /// Something has been reported, or never finishes. This is the type of the whole expression.
    Unknown(TypeId),
}

/// An index and the number of values.
const USIZE: Expected = Expected { ty: TypeId::USIZE, because: Because::Always };

impl Checker<'_> {
    /// Checks an array that lists its values. `element` is the type they should have, if that is known.
    /// Otherwise, they have to agree with each other.
    pub fn array(&mut self, id: ExprId, values: &[ExprId], element: Option<Expected>) -> TypeId {
        let (mut common, mut is_broken) = (None, false);
        for &value in values {
            let because = |(ty, first)| Expected { ty, because: Because::SameAs(first) };
            let ty = self.expr(value, element.or(common.map(because)));
            is_broken |= ty == TypeId::ERROR;
            if ty != TypeId::NEVER {
                common = Some(match common {
                    Some((so_far, first)) => match self.either(so_far, ty) {
                        same if same == so_far => (so_far, first),
                        ty => (ty, value),
                    },
                    None => (ty, value),
                });
            }
        }
        if is_broken {
            return TypeId::ERROR;
        }
        let of = match (element, common) {
            (Some(element), _) => element.ty,
            (None, Some((ty, _))) => ty,
            (None, None) if values.is_empty() => {
                self.empty_arrays.push(id);
                self.infer.fresh(Kind::Any)
            }
            (None, None) => self.infer.fresh(Kind::Diverging),
        };
        let of = self.infer.shallow(of);
        self.nested_type(id, Type::Array { of, len: values.len() as u64 })
    }

    /// Checks an array that has the same value several times.
    pub fn repeat(&mut self, id: ExprId, value: ExprId, len: Length, element: Option<Expected>) -> TypeId {
        let found = match (self.expr(value, element), element) {
            (TypeId::ERROR, _) => return TypeId::ERROR,
            (_, Some(element)) => element.ty,
            (TypeId::NEVER, None) => self.infer.fresh(Kind::Diverging),
            (found, None) => found,
        };
        let of = self.infer.shallow(found);
        match known_length(&self.constants.lengths, len) {
            Some(len) => self.nested_type(id, Type::Array { of, len }),
            None => TypeId::ERROR,
        }
    }

    /// The type that the values of a new array should have, if the array should have the `expected` type.
    pub fn expected_element(&mut self, expected: Option<Expected>) -> Option<Expected> {
        let expected = expected?;
        match self.infer.look(expected.ty) {
            Look::Known(Type::Array { of, .. }) => Some(expected.inside(of)),
            _ => None,
        }
    }

    /// Checks what `&` is in front of. A new array takes the type of its values from the pointer or slice that
    /// is needed.
    pub fn addressed(&mut self, place: ExprId, expected: Option<Expected>) -> TypeId {
        let element = expected.and_then(|expected| match self.infer.look(expected.ty) {
            Look::Known(Type::Slice { of, .. }) => Some(expected.inside(of)),
            Look::Known(Type::Pointer { to, .. }) => {
                self.expected_element(Some(Expected { ty: to, ..expected }))
            }
            _ => None,
        });
        let body = self.body;
        let ty = match &body.exprs[place].kind {
            ExprKind::Array(values) => self.array(place, values, element),
            ExprKind::Repeat { value, len } => self.repeat(place, *value, *len, element),
            _ => return self.expr(place, None),
        };
        self.set_type(place, ty);
        ty
    }

    /// Reports arrays without values whose type nothing has decided.
    pub fn find_unknown_arrays(&mut self) {
        for id in std::mem::take(&mut self.empty_arrays) {
            let ty = self.type_of(id);
            if self.infer.finish(ty).is_none() {
                self.unknown_element(id);
                self.infer.unify(ty, TypeId::ERROR);
            }
        }
    }

    /// Checks `base[index]`.
    pub fn index(&mut self, base: ExprId, index: ExprId) -> TypeId {
        let mut indexed = self.indexed("[]", base);
        if self.is_constant()
            && matches!(indexed, Indexed::Values(_) | Indexed::Pointer(_))
            && !matches!(self.infer.look(self.type_of(base)), Look::Known(Type::Array { .. }))
        {
            self.follows_pointer_in_constant(base);
            indexed = Indexed::Unknown(TypeId::ERROR);
        }
        match indexed {
            Indexed::Values(of) => {
                self.expr(index, Some(USIZE));
                of
            }
            Indexed::Pointer(to) => {
                let count = self.expr(index, None);
                self.count(index, count);
                to
            }
            Indexed::Text => {
                self.expr(index, Some(USIZE));
                self.index_of_text(base, index);
                TypeId::ERROR
            }
            Indexed::Unknown(ty) => {
                let count = self.expr(index, None);
                if ty == TypeId::NEVER {
                    // It could be a pointer or an array.
                    self.count(index, count);
                }
                ty
            }
        }
    }

    /// Checks `&base[from..to]`.
    pub fn slice(&mut self, id: ExprId, base: ExprId, from: Option<ExprId>, to: Option<ExprId>) -> TypeId {
        let indexed = self.indexed("[..]", base);
        for end in from.into_iter().chain(to) {
            self.expr(end, Some(USIZE));
        }
        let of = match indexed {
            Indexed::Values(of) => of,
            Indexed::Pointer(_) if to.is_none() => {
                self.slice_without_end(base);
                return TypeId::ERROR;
            }
            Indexed::Pointer(to) => to,
            Indexed::Text => return TypeId::STR,
            Indexed::Unknown(ty) => return ty,
        };
        let access = self.access_to_values(base);
        let mutable = self.is_mutable(access);
        let of = self.infer.shallow(of);
        self.nested_type(id, Type::Slice { of, mutable })
    }

    fn indexed(&mut self, op: &'static str, base: ExprId) -> Indexed {
        let ty = self.expr(base, None);
        let (known, open) = match self.infer.look(ty) {
            Look::Known(Type::Array { of, .. } | Type::Slice { of, .. }) => return Indexed::Values(of),
            Look::Known(Type::Str) => return Indexed::Text,
            Look::Known(Type::Error | Type::Never) => return Indexed::Unknown(ty),
            Look::Known(Type::Pointer { to, .. }) => match self.infer.look(to) {
                Look::Known(Type::Array { of, .. }) => return Indexed::Values(of),
                // Whether it is an array decides what the index means.
                Look::Open(Kind::Any | Kind::Diverging) => (false, to),
                _ => return Indexed::Pointer(to),
            },
            Look::Open(Kind::Any | Kind::Diverging) => (false, ty),
            _ => (true, ty),
        };
        if known {
            self.cannot_index(op, ty, base);
        } else {
            self.not_known_yet(base, "its type is needed here", "*i32");
            self.infer.unify(open, TypeId::ERROR);
        }
        Indexed::Unknown(TypeId::ERROR)
    }

    /// Finds a function that the language gives to a type.
    pub fn find_builtin(&mut self, ty: TypeId, name: Symbol) -> Option<Builtin> {
        let Look::Known(ty) = self.infer.look(ty) else { return None };
        let name = self.names.get(name);
        Builtin::of(ty).find(|builtin| builtin.name() == name)
    }

    /// Checks a call of such a function. `base` leads to a value of type `owner` after following `derefs`
    /// pointers.
    pub fn builtin_call(
        &mut self,
        id: ExprId,
        (base, owner, derefs): (ExprId, TypeId, u32),
        (builtin, name): (Builtin, Ident),
        args: &[ExprId],
    ) -> TypeId {
        self.members_used.insert(id, Member::Builtin(builtin));
        self.adjust(base, Adjustment { derefs, address: None });
        let count_fits = args.len() == builtin.param_count();
        for &arg in args {
            self.expr(arg, count_fits.then_some(USIZE));
        }
        if !count_fits && !is_incomplete(self.body, args) {
            let name = self.names.get(name.name);
            self.wrong_argument_count(id, name, None, builtin.param_count(), args.len());
        }
        let (of, mutable) = match self.infer.look(owner) {
            Look::Known(Type::Array { of, .. }) => {
                let access = self.access_through(base, derefs);
                (self.infer.shallow(of), self.is_mutable(access))
            }
            Look::Known(Type::Slice { of, mutable }) => (self.infer.shallow(of), mutable),
            _ => (TypeId::U8, false),
        };
        let ty = match builtin {
            Builtin::Len => return TypeId::USIZE,
            Builtin::AsPtr | Builtin::GetUnchecked => Type::Pointer { to: of, mutable },
            Builtin::AsBytes => Type::Slice { of, mutable },
        };
        self.nested_type(id, ty)
    }
}
