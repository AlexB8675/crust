//! Types that aren't known yet, and making two types equal (union-find).

use crust_source::{IdVec, Interner};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::overlay::Overlay;
use crate::types::{MAX_TYPE_DEPTH, Type, TypeId, TypeStore, Types, VariableId, type_name};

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

/// What a type stands for at the moment.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
    /// Never a variable, but the parts of the type can still be.
    Known(Type),
    Open(Kind),
}

#[derive(Clone, Copy)]
enum State {
    SameAs(VariableId),
    /// Never a variable itself.
    Known(TypeId),
    Open(Kind),
}

/// Like [`Look`], for use inside this file.
enum Found {
    Known(TypeId),
    Open(VariableId, Kind),
}

/// The types of one function while it is checked.
pub(crate) struct Inference<'a> {
    pub types: Overlay<'a>,
    states: IdVec<VariableId, State>,
    /// What the current `unify` has changed, and how it was before.
    changed: Vec<(VariableId, State)>,
    /// Results of `finish` that still hold.
    finished: FxHashMap<TypeId, Option<TypeId>>,
    /// Whether `finish` has found a type that is too deep. The caller reports it.
    pub too_deep: bool,
}

impl<'a> Inference<'a> {
    pub fn new(types: &'a Types) -> Self {
        Self {
            types: Overlay::new(types),
            states: IdVec::new(),
            changed: Vec::new(),
            finished: FxHashMap::default(),
            too_deep: false,
        }
    }

    pub fn fresh(&mut self, kind: Kind) -> TypeId {
        let id = self.states.push(State::Open(kind));
        self.types.variable(id)
    }

    /// Follows variables to what the type stands for.
    pub fn look(&mut self, ty: TypeId) -> Look {
        self.shorten(ty);
        match self.find(ty) {
            Found::Known(ty) => Look::Known(self.types.get(ty)),
            Found::Open(_, kind) => Look::Open(kind),
        }
    }

    /// The type itself, or what it stands for if it is a variable that is known by now.
    pub fn shallow(&mut self, ty: TypeId) -> TypeId {
        self.shorten(ty);
        match self.find(ty) {
            Found::Known(ty) => ty,
            Found::Open(..) => ty,
        }
    }

    fn find(&self, ty: TypeId) -> Found {
        let Type::Variable(mut id) = self.types.get(ty) else { return Found::Known(ty) };
        loop {
            match self.states[id] {
                State::Known(ty) => return Found::Known(ty),
                State::Open(kind) => return Found::Open(id, kind),
                State::SameAs(parent) => id = parent,
            }
        }
    }

    /// Makes the path that `find` follows shorter. Must not run while `unify` may still undo something.
    fn shorten(&mut self, ty: TypeId) {
        let Type::Variable(mut id) = self.types.get(ty) else { return };
        while let State::SameAs(parent) = self.states[id] {
            if let State::SameAs(_) = self.states[parent] {
                self.states[id] = self.states[parent];
            }
            id = parent;
        }
    }

    fn set(&mut self, id: VariableId, state: State) {
        self.changed.push((id, std::mem::replace(&mut self.states[id], state)));
    }

    /// Makes two types equal, or returns `false` and changes nothing when they can't be.
    ///
    /// `Error` equals everything, and spreads to variables so that nothing complains about them later.
    pub fn unify(&mut self, a: TypeId, b: TypeId) -> bool {
        self.shorten(a);
        self.shorten(b);
        let fits = self.join(a, b);
        if !fits {
            self.undo();
        }
        if !self.changed.is_empty() {
            self.changed.clear();
            self.finished.clear();
        }
        fits
    }

    /// Whether two types could be made equal. Changes nothing.
    pub fn could_unify(&mut self, a: TypeId, b: TypeId) -> bool {
        self.shorten(a);
        self.shorten(b);
        let fits = self.join(a, b);
        self.undo();
        fits
    }

    fn undo(&mut self) {
        while let Some((id, before)) = self.changed.pop() {
            self.states[id] = before;
        }
    }

    /// Does the work of `unify`. Goes through the pairs that must be equal one by one, not recursively, since
    /// types can be very deep before anyone notices.
    fn join(&mut self, a: TypeId, b: TypeId) -> bool {
        let mut todo = vec![(a, b)];
        // Types can share parts. Each pair is looked at once.
        let mut done = FxHashSet::default();
        while let Some((a, b)) = todo.pop() {
            let (a, b) = match (self.find(a), self.find(b)) {
                (Found::Known(a), Found::Known(b)) => (a, b),
                (Found::Known(ty), Found::Open(id, kind)) | (Found::Open(id, kind), Found::Known(ty)) => {
                    if !kind.accepts(self.types.get(ty)) || self.contains(ty, id) {
                        return false;
                    }
                    self.set(id, State::Known(ty));
                    continue;
                }
                (Found::Open(a, _), Found::Open(b, _)) if a == b => continue,
                (Found::Open(a, kind_a), Found::Open(b, kind_b)) => {
                    let Some(kind) = kind_a.merge(kind_b) else { return false };
                    self.set(a, State::SameAs(b));
                    self.set(b, State::Open(kind));
                    continue;
                }
            };
            if a == b || !done.insert((a, b)) {
                continue;
            }
            match (self.types.get(a), self.types.get(b)) {
                (Type::Error, _) | (_, Type::Error) => {
                    self.spread_error(a);
                    self.spread_error(b);
                    continue;
                }
                (Type::Pointer { mutable: m, .. }, Type::Pointer { mutable: n, .. })
                | (Type::Slice { mutable: m, .. }, Type::Slice { mutable: n, .. })
                    if m == n => {}
                (Type::Array { len: m, .. }, Type::Array { len: n, .. }) if m == n => {}
                (Type::Tuple(m), Type::Tuple(n)) if self.types.list(m).len() == self.types.list(n).len() => {}
                _ => return false,
            }
            todo.extend(self.parts(a).zip(self.parts(b)));
        }
        true
    }

    /// The types directly inside a type.
    fn parts(&self, ty: TypeId) -> impl Iterator<Item = TypeId> {
        (0..).map_while(move |index| self.part(ty, index))
    }

    /// One of the types directly inside a type. Most have only one.
    fn part(&self, ty: TypeId, index: usize) -> Option<TypeId> {
        match self.types.get(ty) {
            Type::Pointer { to: part, .. } | Type::Slice { of: part, .. } | Type::Array { of: part, .. } => {
                (index == 0).then_some(part)
            }
            Type::Tuple(parts) => self.types.list(parts).get(index).copied(),
            _ => None,
        }
    }

    /// Whether a variable is a part of a type. It can't be equal to that type then.
    fn contains(&self, ty: TypeId, variable: VariableId) -> bool {
        self.open_parts(ty).contains(&variable)
    }

    /// Makes every variable in a type an error.
    fn spread_error(&mut self, ty: TypeId) {
        for id in self.open_parts(ty) {
            self.set(id, State::Known(TypeId::ERROR));
        }
    }

    /// The variables in a type that aren't decided yet.
    fn open_parts(&self, ty: TypeId) -> Vec<VariableId> {
        let mut todo = vec![ty];
        let (mut seen, mut open) = (FxHashSet::default(), Vec::new());
        while let Some(ty) = todo.pop() {
            if !self.types.has_variables(ty) || !seen.insert(ty) {
                continue;
            }
            match self.find(ty) {
                Found::Open(id, _) => open.push(id),
                Found::Known(ty) => todo.extend(self.parts(ty)),
            }
        }
        open
    }

    /// Whether a type or a part of it is an error, which has been reported.
    pub fn has_error(&self, ty: TypeId) -> bool {
        let (mut todo, mut seen) = (vec![ty], FxHashSet::default());
        while let Some(ty) = todo.pop() {
            match self.find(ty) {
                Found::Known(TypeId::ERROR) => return true,
                Found::Known(ty) if seen.insert(ty) => todo.extend(self.parts(ty)),
                _ => {}
            }
        }
        false
    }

    /// The type as it is written in the source, as far as it is known. Decides nothing.
    pub fn name(&self, ty: TypeId, names: &Interner) -> String {
        let known = |ty| match self.find(ty) {
            Found::Known(ty) => ty,
            Found::Open(_, kind) => kind.fallback().unwrap_or(ty),
        };
        type_name(&self.types, ty, &known, names)
    }

    /// The final type. Numbers that nothing else decided become `i32` and `f64`.
    ///
    /// Returns `None` when a part of it isn't known. Where it is too deep, it becomes `Error` and `too_deep` is
    /// set.
    pub fn finish(&mut self, ty: TypeId) -> Option<TypeId> {
        self.finish_part(ty, 0)
    }

    fn finish_part(&mut self, ty: TypeId, depth: u32) -> Option<TypeId> {
        if !self.types.has_variables(ty) {
            return Some(ty);
        }
        self.shorten(ty);
        let known = match self.find(ty) {
            Found::Known(ty) => ty,
            Found::Open(_, kind) => return kind.fallback(),
        };
        if !self.types.has_variables(known) {
            return Some(known);
        }
        if let Some(result) = self.finished.get(&known) {
            return *result;
        }
        if depth > MAX_TYPE_DEPTH {
            self.too_deep = true;
            return Some(TypeId::ERROR);
        }
        let parts: Vec<_> = self.parts(known).collect();
        let parts: Option<Vec<_>> = parts.into_iter().map(|part| self.finish_part(part, depth + 1)).collect();
        let mut result = parts.map(|parts| self.rebuild(known, &parts));
        if result.is_some_and(|ty| self.types.depth(ty) > MAX_TYPE_DEPTH) {
            self.too_deep = true;
            result = Some(TypeId::ERROR);
        }
        self.finished.insert(known, result);
        result
    }

    /// The same type with other parts.
    fn rebuild(&mut self, ty: TypeId, parts: &[TypeId]) -> TypeId {
        let ty = match self.types.get(ty) {
            Type::Pointer { mutable, .. } => Type::Pointer { to: parts[0], mutable },
            Type::Slice { mutable, .. } => Type::Slice { of: parts[0], mutable },
            Type::Array { len, .. } => Type::Array { of: parts[0], len },
            Type::Tuple(_) => Type::Tuple(self.types.intern_list(parts)),
            _ => return ty,
        };
        self.types.intern(ty)
    }
}

impl Kind {
    /// The type of a variable that nothing decided.
    fn fallback(self) -> Option<TypeId> {
        match self {
            Kind::Any => None,
            Kind::Diverging => Some(TypeId::UNIT),
            Kind::Int => Some(TypeId::I32),
            Kind::Float => Some(TypeId::F64),
        }
    }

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
    use crate::types::Types;

    fn with(check: impl FnOnce(&mut Inference)) {
        let types = Types::default();
        check(&mut Inference::new(&types));
    }

    fn pointer(all: &mut Inference, to: TypeId, mutable: bool) -> TypeId {
        all.types.intern(Type::Pointer { to, mutable })
    }

    fn tuple(all: &mut Inference, items: &[TypeId]) -> TypeId {
        let items = all.types.intern_list(items);
        all.types.intern(Type::Tuple(items))
    }

    #[test]
    fn a_long_chain_of_variables_has_one_type() {
        with(|all| {
            let chain: Vec<TypeId> = (0..100_000).map(|_| all.fresh(Kind::Any)).collect();
            for pair in chain.windows(2) {
                assert!(all.unify(pair[0], pair[1]));
            }
            assert!(all.unify(chain[0], TypeId::U8));
            assert!(chain.iter().all(|&ty| all.finish(ty) == Some(TypeId::U8)));
        });
    }

    #[test]
    fn number_variables_accept_only_their_kind() {
        with(|all| {
            let (int, float) = (all.fresh(Kind::Int), all.fresh(Kind::Float));
            assert!(!all.unify(int, float));
            assert!(!all.unify(int, TypeId::BOOL));
            assert!(all.unify(float, TypeId::F32));
            assert_eq!(all.finish(int), Some(TypeId::I32));
            let to_int = pointer(all, int, true);
            assert!(!all.unify(int, to_int));
        });
    }

    #[test]
    fn an_error_spreads_to_open_variables() {
        with(|all| {
            let (open, inner) = (all.fresh(Kind::Any), all.fresh(Kind::Any));
            assert!(all.unify(open, TypeId::ERROR));
            assert!(all.unify(TypeId::U8, open));
            assert_eq!(all.finish(open), Some(TypeId::ERROR));
            let around = pointer(all, inner, true);
            assert!(all.unify(around, TypeId::ERROR));
            assert_eq!(all.finish(inner), Some(TypeId::ERROR));
        });
    }

    #[test]
    fn defaults() {
        with(|all| {
            for (kind, want) in [
                (Kind::Any, None),
                (Kind::Int, Some(TypeId::I32)),
                (Kind::Float, Some(TypeId::F64)),
                (Kind::Diverging, Some(TypeId::UNIT)),
            ] {
                let variable = all.fresh(kind);
                assert_eq!(all.finish(variable), want);
            }
        });
    }

    #[test]
    fn unify_goes_through_compound_types() {
        with(|all| {
            let (a, b) = (all.fresh(Kind::Any), all.fresh(Kind::Any));
            let to_b = pointer(all, b, true);
            let left = tuple(all, &[a, to_b]);
            let to_u8 = pointer(all, TypeId::U8, true);
            let right = tuple(all, &[TypeId::I32, to_u8]);
            assert!(all.unify(left, right));
            assert_eq!((all.finish(a), all.finish(b)), (Some(TypeId::I32), Some(TypeId::U8)));
            assert_eq!(all.finish(left), Some(right));
            let longer = tuple(all, &[TypeId::I32, to_u8, to_u8]);
            assert!(!all.unify(left, longer));
        });
    }

    #[test]
    fn pointers_of_different_kinds_are_different() {
        with(|all| {
            let (plain, constant) = (pointer(all, TypeId::I32, true), pointer(all, TypeId::I32, false));
            assert!(!all.unify(plain, constant));
            let array = |all: &mut Inference, len| all.types.intern(Type::Array { of: TypeId::I32, len });
            let (three, four) = (array(all, 3), array(all, 4));
            assert!(!all.unify(three, four));
        });
    }

    #[test]
    fn a_type_never_contains_itself() {
        with(|all| {
            let a = all.fresh(Kind::Any);
            let around = pointer(all, a, true);
            assert!(!all.unify(a, around));
            assert_eq!(all.finish(a), None);
            let b = all.fresh(Kind::Any);
            let around_b = pointer(all, b, true);
            assert!(all.unify(a, around_b));
            assert!(!all.unify(b, around), "through another variable");
            assert_eq!(all.finish(b), None);
        });
    }

    #[test]
    fn a_failed_unify_leaves_no_trace() {
        with(|all| {
            let (a, b) = (all.fresh(Kind::Any), all.fresh(Kind::Any));
            assert!(all.unify(a, b));
            let left = tuple(all, &[b, a, TypeId::I32]);
            let right = tuple(all, &[TypeId::U8, TypeId::U8, TypeId::BOOL]);
            assert!(!all.unify(left, right));
            assert_eq!((all.finish(a), all.finish(b)), (None, None));
            assert!(all.unify(a, TypeId::I64), "still open");
            assert_eq!(all.finish(b), Some(TypeId::I64));
        });
    }

    #[test]
    fn names_show_what_is_known() {
        with(|all| {
            let (known, open) = (all.fresh(Kind::Any), all.fresh(Kind::Any));
            assert!(all.unify(known, TypeId::U8));
            let number = all.fresh(Kind::Int);
            let inner = tuple(all, &[known, open, number]);
            let all_types = pointer(all, inner, false);
            assert_eq!(all.name(all_types, &Default::default()), "*const (u8, _, i32)");
            assert!(all.unify(number, TypeId::U16), "a name decides nothing");
        });
    }

    /// `let b = (a, a); let c = (b, b); …` has types that would take forever to walk as trees.
    #[test]
    fn types_that_share_parts_stay_fast() {
        with(|all| {
            let double = |all: &mut Inference, mut ty| {
                for _ in 0..200 {
                    ty = tuple(all, &[ty, ty]);
                }
                ty
            };
            let (a, b) = (all.fresh(Kind::Int), all.fresh(Kind::Any));
            let (left, right) = (double(all, a), double(all, b));
            assert!(all.unify(left, right));
            assert!(all.unify(b, TypeId::U8));
            let want = double(all, TypeId::U8);
            assert_eq!(all.finish(left), Some(want));
            assert!(all.name(want, &Default::default()).len() < 500);
        });
    }
}
