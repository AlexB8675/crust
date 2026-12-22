//! Types that aren't known yet, and making two types equal (union-find).

use crust_source::IdVec;

use crate::types::{FloatType, IntType, Type};

crust_source::define_id!(
    /// A type that isn't known yet.
    pub struct VariableId
);

/// A type during checking: known, or a variable that stands for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    Known(Type),
    Variable(VariableId),
}

/// What is known about a type that isn't decided yet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Nothing is known.
    Any,
    /// Like `Any`, for a variable whose value never arrives, as in `let x = return;`.
    Diverging,
    /// It comes from a whole number, so it is an integer type.
    Int,
    /// It comes from a number with a decimal point, so it is a float type.
    Float,
}

/// What a [`Ty`] stands for at the moment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    Known(Type),
    Open(VariableId, Kind),
}

#[derive(Clone, Copy)]
enum State {
    SameAs(VariableId),
    Known(Type),
    Open(Kind),
}

#[derive(Default)]
pub struct Variables {
    states: IdVec<VariableId, State>,
}

impl Variables {
    pub fn fresh(&mut self, kind: Kind) -> Ty {
        Ty::Variable(self.states.push(State::Open(kind)))
    }

    /// Follows variables to what they stand for, shortening the path on the way.
    pub fn look(&mut self, ty: Ty) -> Look {
        let mut id = match ty {
            Ty::Known(ty) => return Look::Known(ty),
            Ty::Variable(id) => id,
        };
        loop {
            match self.states[id] {
                State::Known(ty) => return Look::Known(ty),
                State::Open(kind) => return Look::Open(id, kind),
                State::SameAs(parent) => {
                    if let State::SameAs(_) = self.states[parent] {
                        self.states[id] = self.states[parent];
                    }
                    id = parent;
                }
            }
        }
    }

    /// Makes two types equal, or returns `false` when they can't be.
    ///
    /// `Error` equals everything, and spreads to variables so that nothing complains about them later.
    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        match (self.look(a), self.look(b)) {
            (Look::Known(a), Look::Known(b)) => a == b || a == Type::Error || b == Type::Error,
            (Look::Known(ty), Look::Open(id, kind)) | (Look::Open(id, kind), Look::Known(ty)) => {
                let fits = kind.accepts(ty);
                if fits {
                    self.states[id] = State::Known(ty);
                }
                fits
            }
            (Look::Open(a, _), Look::Open(b, _)) if a == b => true,
            (Look::Open(a, kind_a), Look::Open(b, kind_b)) => match kind_a.merge(kind_b) {
                Some(kind) => {
                    self.states[a] = State::SameAs(b);
                    self.states[b] = State::Open(kind);
                    true
                }
                None => false,
            },
        }
    }

    /// The final type. Numbers that nothing else decided become `i32` and `f64`.
    pub fn finish(&mut self, ty: Ty) -> Option<Type> {
        match self.look(ty) {
            Look::Known(ty) => Some(ty),
            Look::Open(_, Kind::Any) => None,
            Look::Open(_, Kind::Diverging) => Some(Type::Unit),
            Look::Open(_, Kind::Int) => Some(Type::Int(IntType::I32)),
            Look::Open(_, Kind::Float) => Some(Type::Float(FloatType::F64)),
        }
    }
}

impl Kind {
    fn accepts(self, ty: Type) -> bool {
        match self {
            Kind::Any | Kind::Diverging => true,
            Kind::Int => matches!(ty, Type::Int(_) | Type::Error),
            Kind::Float => matches!(ty, Type::Float(_) | Type::Error),
        }
    }

    /// What is known about a type that fits both.
    fn merge(self, other: Kind) -> Option<Kind> {
        match (self, other) {
            (Kind::Any, kind) | (kind, Kind::Any) | (Kind::Diverging, kind) | (kind, Kind::Diverging) => {
                Some(kind)
            }
            _ if self == other => Some(self),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FloatType, IntType};

    const U8: Type = Type::Int(IntType::U8);

    #[test]
    fn a_long_chain_of_variables_has_one_type() {
        let mut variables = Variables::default();
        let all: Vec<Ty> = (0..100_000).map(|_| variables.fresh(Kind::Any)).collect();
        for pair in all.windows(2) {
            assert!(variables.unify(pair[0], pair[1]));
        }
        assert!(variables.unify(all[0], Ty::Known(U8)));
        assert!(all.iter().all(|&ty| variables.look(ty) == Look::Known(U8)));
    }

    #[test]
    fn number_variables_accept_only_their_kind() {
        let mut variables = Variables::default();
        let (int, float) = (variables.fresh(Kind::Int), variables.fresh(Kind::Float));
        assert!(!variables.unify(int, float));
        assert!(!variables.unify(int, Ty::Known(Type::Bool)));
        assert!(variables.unify(float, Ty::Known(Type::Float(FloatType::F32))));
        assert_eq!(variables.finish(int), Some(Type::Int(IntType::I32)));
    }

    #[test]
    fn an_error_spreads_to_open_variables() {
        let mut variables = Variables::default();
        let open = variables.fresh(Kind::Any);
        assert!(variables.unify(open, Ty::Known(Type::Error)));
        assert!(variables.unify(Ty::Known(U8), open));
        assert_eq!(variables.look(open), Look::Known(Type::Error));
    }

    #[test]
    fn defaults() {
        let mut variables = Variables::default();
        for (kind, want) in [
            (Kind::Any, None),
            (Kind::Int, Some(Type::Int(IntType::I32))),
            (Kind::Float, Some(Type::Float(FloatType::F64))),
            (Kind::Diverging, Some(Type::Unit)),
        ] {
            let variable = variables.fresh(kind);
            assert_eq!(variables.finish(variable), want);
        }
    }
}
