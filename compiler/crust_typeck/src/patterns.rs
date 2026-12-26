//! Checks patterns: finds the types of their variables, and turns them into a form that later stages can use.

use crust_hir::{self as hir, AdtKind, ExprId, ExprKind, LocalId, TypeRefId, UnaryOp};
use crust_source::{Ident, Span, Symbol};
use rustc_hash::FxHashMap;

use crate::calculate::fits;
use crate::check::{Because, Checker, Expected};
use crate::constants::ConstValue;
use crate::coverage::Coverage;
use crate::infer::{Kind, Look};
use crate::types::{FloatType, MAX_TYPE_DEPTH, Type, TypeId, TypeStore};

/// No constant with more parts than this can be a pattern. Each part is compared on its own.
const MAX_PATTERN_SIZE: u64 = 10_000;

/// A pattern whose types are known. Every pointer that is followed on the way to a part of the value is explicit.
#[derive(Clone, Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatternKind {
    Any,
    /// Puts the value into a variable, or its address if the pattern has followed a pointer to it.
    Bind {
        local: LocalId,
        is_address: bool,
    },
    /// The whole numbers from the first to the second one, which is included. A character counts as its number, and
    /// `false` and `true` as 0 and 1.
    Range(i128, i128),
    /// Compared with `==`, so `-0.0` fits 0.
    Float(f64),
    Text(Symbol),
    /// Follows this many pointers, at least one.
    Deref(u32, Box<Pattern>),
    /// Some of the parts of a tuple or a struct, by their index.
    Fields(Vec<(u32, Pattern)>),
    /// A variant of an enum, and some of its fields.
    Variant {
        variant: u32,
        fields: Vec<(u32, Pattern)>,
    },
    /// Has at least two alternatives, which define the same variables.
    Or(Vec<Pattern>),
}

impl Pattern {
    /// The patterns directly inside this one.
    pub fn parts(&self) -> impl Iterator<Item = &Pattern> {
        let (list, fields): (&[Pattern], &[(u32, Pattern)]) = match &self.kind {
            PatternKind::Or(alternatives) => (alternatives, &[]),
            PatternKind::Deref(_, inner) => (std::slice::from_ref(&**inner), &[]),
            PatternKind::Fields(fields) | PatternKind::Variant { fields, .. } => (&[], fields),
            PatternKind::Any
            | PatternKind::Bind { .. }
            | PatternKind::Range(..)
            | PatternKind::Float(_)
            | PatternKind::Text(_) => (&[], &[]),
        };
        list.iter().chain(fields.iter().map(|(_, inner)| inner))
    }

    /// Whether the pattern defines a variable.
    pub fn has_variables(&self) -> bool {
        matches!(self.kind, PatternKind::Bind { .. }) || self.parts().any(Self::has_variables)
    }

    /// The patterns without alternatives that define variables. Together, they fit what this one fits, in the order
    /// in which the condition of an arm is tried for them.
    pub fn combinations(&self) -> Vec<Pattern> {
        let span = self.span;
        // Each way to choose alternatives in the fields, from the first field to the last.
        let choose = |fields: &[(u32, Pattern)]| {
            fields.iter().fold(vec![Vec::new()], |chosen: Vec<Vec<_>>, (index, field)| {
                let choices = field.combinations();
                let extended = chosen.iter().flat_map(|before| {
                    choices.iter().map(move |choice| {
                        let mut all = before.clone();
                        all.push((*index, choice.clone()));
                        all
                    })
                });
                extended.collect()
            })
        };
        let kinds: Vec<_> = match &self.kind {
            _ if !self.has_variables() => return vec![self.clone()],
            PatternKind::Or(alternatives) => {
                return alternatives.iter().flat_map(Self::combinations).collect();
            }
            PatternKind::Deref(count, inner) => inner
                .combinations()
                .into_iter()
                .map(|inner| PatternKind::Deref(*count, inner.into()))
                .collect(),
            PatternKind::Fields(fields) => choose(fields).into_iter().map(PatternKind::Fields).collect(),
            PatternKind::Variant { variant, fields } => {
                let chosen = choose(fields).into_iter();
                chosen.map(|fields| PatternKind::Variant { variant: *variant, fields }).collect()
            }
            _ => return vec![self.clone()],
        };
        kinds.into_iter().map(|kind| Pattern { kind, span }).collect()
    }

    /// How many patterns `combinations` returns.
    fn combination_count(&self) -> usize {
        match &self.kind {
            _ if !self.has_variables() => 1,
            PatternKind::Or(alternatives) => {
                alternatives.iter().map(Self::combination_count).fold(0, usize::saturating_add)
            }
            _ => self.parts().map(Self::combination_count).fold(1, usize::saturating_mul),
        }
    }
}

/// How many combinations of alternatives an arm with a condition can have. Each needs code of its own.
const MOST_COMBINATIONS: usize = 256;

/// What a pattern is compared with.
#[derive(Clone, Copy)]
pub(crate) struct Matched {
    ty: TypeId,
    /// Whether the pattern has followed a pointer to get here, and if so, whether the value can change through it.
    /// Variables get the address of the value then.
    through: Option<bool>,
    /// Why the value has this type.
    pub because: Because,
}

impl Matched {
    pub fn expected(self) -> Expected {
        Expected { ty: self.ty, because: self.because }
    }
}

impl<'a> Checker<'a> {
    /// Checks a `let`.
    pub fn let_statement(
        &mut self,
        id: ExprId,
        pattern: &'a hir::Pattern,
        ty: Option<TypeRefId>,
        init: Option<ExprId>,
    ) {
        let declared = ty.map(|ty| Expected {
            ty: self.written_type(ty),
            because: Because::Declared(self.program.type_span(ty)),
        });
        let found = init.map(|init| (init, self.expr(init, declared)));
        let matched = match (declared, found) {
            (Some(Expected { ty, because }), _) => Matched { ty, through: None, because },
            (None, Some((init, ty))) => self.matched(ty, Because::Place(init)),
            // The first value that the variable gets decides its type.
            (None, None) => return,
        };
        self.pattern_for_all(id, pattern, matched);
        if let Some(init) = init {
            self.check_kept_parts(pattern, init);
        }
    }

    /// Checks the pattern of a `let` or a `for`, which must fit every value.
    pub fn pattern_for_all(&mut self, id: ExprId, pattern: &'a hir::Pattern, matched: Matched) {
        let is_name = matches!(pattern.kind, hir::PatternKind::Bind(_));
        if self.pattern(pattern, matched) && !is_name {
            self.matches.push(id);
        }
    }

    /// Reports the addresses of temporary values that the variables in a pattern would keep.
    fn check_kept_parts(&mut self, pattern: &hir::Pattern, value: ExprId) {
        if !pattern.has_variables() {
            return;
        }
        let body = self.body;
        match (&pattern.kind, &body.exprs[value].kind) {
            (_, ExprKind::Block { tail: Some(value), .. } | ExprKind::Cast { value, .. }) => {
                self.check_kept_parts(pattern, *value);
            }
            (_, ExprKind::If { then, otherwise: Some(otherwise), .. }) => {
                [then, otherwise].iter().for_each(|value| self.check_kept_parts(pattern, **value));
            }
            (_, ExprKind::Match { arms, .. }) => {
                arms.iter().for_each(|arm| self.check_kept_parts(pattern, arm.body));
            }
            (hir::PatternKind::Pointer(_), ExprKind::Binary { left, .. })
                if self.pointer(self.type_of(value)).is_some() =>
            {
                self.check_kept_parts(pattern, *left);
            }
            // Each of them has the same variables.
            (hir::PatternKind::Or(alternatives), _) => self.check_kept_parts(&alternatives[0], value),
            // The variables get copies of what is behind the address.
            (hir::PatternKind::Pointer(inner), ExprKind::AddressOf(place)) => {
                self.check_kept_parts(inner, *place);
            }
            (hir::PatternKind::Pointer(_), _) => {}
            (hir::PatternKind::Tuple(parts), ExprKind::Tuple(values)) => {
                parts.iter().zip(values).for_each(|(part, value)| self.check_kept_parts(part, *value));
            }
            (hir::PatternKind::Adt { fields: parts, .. }, ExprKind::Construct { fields: values, .. }) => {
                for (field, part) in parts {
                    if let Some((_, value)) = values.iter().find(|(other, _)| other == field) {
                        self.check_kept_parts(part, *value);
                    }
                }
            }
            _ => self.check_kept_addresses(value),
        }
    }

    /// A value for a pattern. `because` says where it is from.
    pub fn matched(&mut self, ty: TypeId, because: Because) -> Matched {
        let ty = if ty == TypeId::NEVER { self.infer.fresh(Kind::Diverging) } else { ty };
        Matched { ty, through: None, because }
    }

    /// Checks a `match` or an `if let`, and returns the type of the arm that runs.
    pub fn match_expr(
        &mut self,
        id: ExprId,
        value: ExprId,
        arms: &'a [hir::Arm],
        source: hir::MatchSource,
        expected: Option<Expected>,
    ) -> TypeId {
        let ty = self.expr(value, None);
        let matched = self.matched(ty, Because::Place(value));
        let before = self.diverges;
        if let (hir::MatchSource::IfLet, [arm]) = (source, arms) {
            if self.pattern(&arm.pattern, matched) {
                self.matches.push(id);
            }
            let ty = self.without_else(id, arm.body, expected);
            self.diverges = before;
            return ty;
        }

        let mut fits = true;
        // The type of the arms so far, and the one it comes from.
        let mut found: Option<(TypeId, ExprId)> = None;
        let mut has_error = false;
        let mut all_diverge = true;
        for arm in arms {
            fits &= self.pattern(&arm.pattern, matched);
            if let Some(guard) = arm.guard {
                self.expr(guard, Some(Expected { ty: TypeId::BOOL, because: Because::Always }));
                // The value also gets to the arms below if the guard isn't finished.
                self.diverges = before;
            }
            let same = found.map(|(ty, body)| Expected { ty, because: Because::SameAs(self.value_of(body)) });
            let ty = self.expr(arm.body, expected.or(same));
            all_diverge &= std::mem::replace(&mut self.diverges, before);
            found = match (ty, found) {
                (TypeId::NEVER, _) => found,
                (TypeId::ERROR, _) => {
                    has_error = true;
                    found
                }
                (ty, None) => Some((ty, arm.body)),
                (ty, Some((other, body))) => match self.either(other, ty) {
                    same if same == other => Some((other, body)),
                    ty => Some((ty, arm.body)),
                },
            };
        }
        if fits {
            self.matches.push(id);
        }
        self.diverges = before || all_diverge;
        match found {
            _ if has_error => TypeId::ERROR,
            Some((ty, _)) => ty,
            None => TypeId::NEVER,
        }
    }

    /// Finds the types of the variables in a pattern. Returns `false` after an error.
    fn pattern(&mut self, pattern: &'a hir::Pattern, matched: Matched) -> bool {
        match &pattern.kind {
            hir::PatternKind::Any => return true,
            hir::PatternKind::Bind(local) => return self.bind(*local, matched, pattern.span),
            hir::PatternKind::Pointer(inner) => return self.pointer_pattern(pattern.span, inner, matched),
            hir::PatternKind::Or(alternatives) => {
                // All of them are checked, even after a mistake.
                let mut fits = true;
                for inner in alternatives {
                    fits &= self.pattern(inner, matched);
                }
                return fits;
            }
            hir::PatternKind::Error(parts) => {
                parts.iter().for_each(|part| self.unknown_pattern(part, matched));
                return false;
            }
            hir::PatternKind::Literal(_)
            | hir::PatternKind::Range(..)
            | hir::PatternKind::Tuple(_)
            | hir::PatternKind::Adt { .. } => {}
        }
        // All others say what the value itself is, wherever it lies.
        let matched = self.follow(matched);
        match &pattern.kind {
            hir::PatternKind::Literal(literal) => self.literal_pattern(*literal, matched),
            hir::PatternKind::Range(from, to) => {
                let fits = [*from, *to].map(|end| self.literal_pattern(end, matched)) == [true; 2];
                if fits && ![*from, *to].iter().all(|end| self.has_neighbours(*end)) {
                    self.range_of(pattern.span, matched.ty);
                    return false;
                }
                fits
            }
            hir::PatternKind::Tuple(parts) => self.tuple_pattern(pattern.span, parts, matched),
            hir::PatternKind::Adt { adt, variant, fields } => {
                let whole = self.infer.types.intern(Type::Adt(*adt));
                let mut fits = self.fit_pattern(pattern.span, whole, matched);
                for (index, field) in fields {
                    let (variant, index) = (*variant as usize, *index as usize);
                    let ty = self.infer.types.adt(*adt).variants[variant].fields[index].ty;
                    let written = self.program.adts[*adt].variants[variant].fields[index].ty;
                    let because = Because::Declared(self.program.type_span(written));
                    fits &= self.pattern(field, Matched { ty, because, ..matched });
                }
                fits
            }
            _ => unreachable!("handled above"),
        }
    }

    /// Checks a pattern for a value that isn't known because of an error.
    fn unknown_pattern(&mut self, pattern: &'a hir::Pattern, matched: Matched) {
        self.pattern(pattern, Matched { ty: TypeId::ERROR, through: None, ..matched });
    }

    /// Follows all pointers that lead to a value.
    fn follow(&mut self, mut matched: Matched) -> Matched {
        while let Some((to, mutable)) = self.pointer(matched.ty) {
            matched = Matched { ty: to, through: Some(mutable), ..matched };
        }
        matched
    }

    fn bind(&mut self, local: LocalId, matched: Matched, span: Span) -> bool {
        let hir::Local { name, mutable, .. } = self.body.locals[local];
        let owner = self.follow(matched).ty;
        if !mutable
            && let Look::Known(Type::Adt(adt)) = self.infer.look(owner)
            && self.members.variants.contains_key(&(adt, name.name))
        {
            self.variant_as_variable(adt, Ident { span, ..name });
            self.infer.unify(self.local_type(local), TypeId::ERROR);
            return false;
        }
        let ty = match matched.through {
            None => matched.ty,
            Some(_) if self.infer.has_error(matched.ty) => TypeId::ERROR,
            Some(is_mutable) => {
                let to = self.infer.shallow(matched.ty);
                let ty = self.infer.types.intern(Type::Pointer { to, mutable: is_mutable });
                if mutable {
                    self.mutable_address(span, name, ty);
                    self.infer.unify(self.local_type(local), TypeId::ERROR);
                    return false;
                }
                if self.infer.types.depth(ty) > MAX_TYPE_DEPTH {
                    self.type_too_deep(span);
                    self.infer.unify(self.local_type(local), TypeId::ERROR);
                    return false;
                }
                ty
            }
        };
        // An alternative before this one may have decided it.
        let known = Expected { ty: self.local_type(local), because: Because::Variable(name.span) };
        self.fit_pattern(span, ty, Matched { ty: known.ty, through: None, because: known.because })
    }

    /// Checks `&p`. It takes back that a pointer has been followed, or follows one.
    fn pointer_pattern(&mut self, span: Span, inner: &'a hir::Pattern, matched: Matched) -> bool {
        if matched.through.is_some() {
            return self.pattern(inner, Matched { through: None, ..matched });
        }
        match self.infer.look(matched.ty) {
            Look::Known(Type::Pointer { to, .. }) => {
                return self.pattern(inner, Matched { ty: to, ..matched });
            }
            Look::Known(Type::Error) => {}
            Look::Open(Kind::Diverging) => {
                // The value never arrives, so it can just as well be a pointer.
                let to = self.infer.fresh(Kind::Diverging);
                let pointer = self.infer.types.intern(Type::Pointer { to, mutable: false });
                self.infer.unify(matched.ty, pointer);
                return self.pattern(inner, Matched { ty: to, ..matched });
            }
            Look::Open(Kind::Any) => self.unknown_pointer(span),
            _ => self.not_a_pointer(span, matched),
        }
        self.unknown_pattern(inner, matched);
        false
    }

    /// Checks a literal or a constant.
    fn literal_pattern(&mut self, literal: ExprId, matched: Matched) -> bool {
        let found = self.expr(literal, None);
        if found == TypeId::ERROR {
            return false;
        }
        if let ExprKind::Const(id) = self.body.exprs[literal].kind {
            let constants = self.constants;
            let Some(value) = &constants.consts[id].value else { return false };
            if let Some(reason) = self.why_not_a_pattern(value, found) {
                self.constant_as_pattern(literal, id, reason);
                return false;
            }
        }
        let fits = self.infer.unify(found, matched.ty);
        if !fits {
            self.literal_mismatch(literal, found, matched);
        }
        fits
    }

    /// Whether a literal is a whole number or a character, so that there is a next one.
    fn has_neighbours(&self, literal: ExprId) -> bool {
        match self.body.exprs[literal].kind {
            ExprKind::Unary { operand, .. } => self.has_neighbours(operand),
            ExprKind::Int { .. } | ExprKind::Char(_) => true,
            ExprKind::Const(id) => {
                let ty = self.infer.types.get(self.constants.consts[id].ty);
                matches!(ty, Type::Int(_) | Type::Char)
            }
            _ => false,
        }
    }

    /// What keeps a constant from being a pattern.
    fn why_not_a_pattern(&self, value: &ConstValue, ty: TypeId) -> Option<&'static str> {
        match self.pattern_size(value, ty, &mut FxHashMap::default()) {
            Ok(size) if size > MAX_PATTERN_SIZE => Some("it has too many parts"),
            Ok(_) => None,
            Err(reason) => Some(reason),
        }
    }

    /// How many patterns a constant stands for, or what keeps it from being one. The same part can be in it many
    /// times, so `known` has the sizes of those that have been looked at.
    fn pattern_size(
        &self,
        value: &ConstValue,
        ty: TypeId,
        known: &mut FxHashMap<(*const ConstValue, TypeId), u64>,
    ) -> Result<u64, &'static str> {
        if let Some(size) = known.get(&(value, ty)) {
            return Ok(*size);
        }
        let types = &self.infer.types;
        let mut size = 1u64;
        match (types.get(ty), value) {
            (Type::Array { .. }, _) => return Err("there are no patterns for arrays"),
            (Type::Pointer { .. } | Type::Slice { .. }, _) => {
                return Err("there are no patterns for addresses");
            }
            (_, ConstValue::Float(value)) if value.is_nan() => {
                return Err("nothing is equal to this, not even itself");
            }
            (Type::Tuple(list), ConstValue::Aggregate { fields, .. }) => {
                for (field, ty) in fields.iter().zip(types.list(list)) {
                    size = size.saturating_add(self.pattern_size(field, *ty, known)?);
                }
            }
            (Type::Adt(adt), ConstValue::Aggregate { variant, fields }) => {
                for (field, expected) in fields.iter().zip(&types.adt(adt).variants[*variant as usize].fields)
                {
                    size = size.saturating_add(self.pattern_size(field, expected.ty, known)?);
                }
            }
            _ => {}
        }
        known.insert((value, ty), size);
        Ok(size)
    }

    fn tuple_pattern(&mut self, span: Span, parts: &'a [hir::Pattern], matched: Matched) -> bool {
        let kind = match self.infer.look(matched.ty) {
            Look::Open(Kind::Diverging) => Kind::Diverging,
            _ => Kind::Any,
        };
        let fresh: Vec<_> = parts.iter().map(|_| self.infer.fresh(kind)).collect();
        let whole = match fresh[..] {
            [] => TypeId::UNIT,
            _ => {
                let list = self.infer.types.intern_list(&fresh);
                self.infer.types.intern(Type::Tuple(list))
            }
        };
        if !self.fit_pattern(span, whole, matched) {
            parts.iter().for_each(|part| self.unknown_pattern(part, matched));
            return false;
        }
        let mut fits = true;
        for (part, ty) in parts.iter().zip(fresh) {
            let ty = self.infer.shallow(ty);
            fits &= self.pattern(part, Matched { ty, ..matched });
        }
        fits
    }

    /// Compares the type that a pattern has with that of the value.
    fn fit_pattern(&mut self, span: Span, found: TypeId, matched: Matched) -> bool {
        let fits = self.infer.unify(found, matched.ty);
        if !fits {
            self.pattern_mismatch(span, found, matched);
        }
        fits
    }

    /// Turns the patterns without errors into the form for later stages, and checks that they cover every value.
    /// All types must be known.
    pub fn finish_patterns(&mut self) {
        let body = self.body;
        for id in std::mem::take(&mut self.matches) {
            let (value, patterns, guards): (_, Vec<_>, Vec<_>) = match &body.exprs[id].kind {
                ExprKind::Match { value, arms, .. } => (
                    Some(*value),
                    arms.iter().map(|arm| &arm.pattern).collect(),
                    arms.iter().map(|arm| arm.guard.is_some()).collect(),
                ),
                ExprKind::Let { pattern, init, .. } => (*init, vec![pattern], vec![false]),
                // Both ends of a range have the type of the values in it.
                ExprKind::For { pattern, .. } => (None, vec![pattern], vec![false]),
                _ => unreachable!("only these have patterns"),
            };
            let one = self.for_values.get(&id).copied();
            let ty = one.or(value.map(|value| self.type_of(value))).unwrap_or(TypeId::ERROR);
            if matches!(ty, TypeId::ERROR | TypeId::NEVER) {
                continue;
            }
            let patterns = patterns.into_iter().map(|pattern| self.finish_pattern(pattern, ty, false));
            // One that is missing has an error that was only found now.
            let Some(patterns) = patterns.collect::<Option<Vec<_>>>() else { continue };
            for (pattern, _) in patterns.iter().zip(&guards).filter(|(_, has_guard)| **has_guard) {
                let count = pattern.combination_count();
                if count > MOST_COMBINATIONS {
                    self.too_many_combinations(pattern.span, MOST_COMBINATIONS);
                }
            }
            let coverage = Coverage::check(&self.infer.types, self.names, ty, &patterns, &guards);
            match &body.exprs[id].kind {
                ExprKind::Match { source: hir::MatchSource::IfLet, .. } => {}
                ExprKind::Match { .. } => {
                    self.report_missing(id, &coverage);
                    self.report_never_reached(&patterns, &coverage);
                }
                _ => self.report_missing(id, &coverage),
            }
            self.patterns.insert(id, patterns);
        }
    }

    /// Repeats what `pattern` does, now that all types are known. `is_address` says whether a pointer was followed.
    /// Returns `None` if there is an error in the pattern, or in the type of something that it looks at.
    fn finish_pattern(&self, pattern: &hir::Pattern, ty: TypeId, is_address: bool) -> Option<Pattern> {
        let span = pattern.span;
        let kind = match &pattern.kind {
            hir::PatternKind::Any => PatternKind::Any,
            hir::PatternKind::Bind(local) => PatternKind::Bind { local: *local, is_address },
            hir::PatternKind::Pointer(inner) if is_address => return self.finish_pattern(inner, ty, false),
            hir::PatternKind::Pointer(inner) => {
                let Type::Pointer { to, .. } = self.infer.types.get(ty) else { return None };
                PatternKind::Deref(1, Box::new(self.finish_pattern(inner, to, false)?))
            }
            hir::PatternKind::Or(alternatives) => {
                let alternatives =
                    alternatives.iter().map(|inner| self.finish_pattern(inner, ty, is_address));
                PatternKind::Or(alternatives.collect::<Option<_>>()?)
            }
            hir::PatternKind::Error(_) => return None,
            hir::PatternKind::Literal(_)
            | hir::PatternKind::Range(..)
            | hir::PatternKind::Tuple(_)
            | hir::PatternKind::Adt { .. } => {
                let (mut to, mut derefs) = (ty, 0);
                while let Type::Pointer { to: next, .. } = self.infer.types.get(to) {
                    (to, derefs) = (next, derefs + 1);
                }
                if to == TypeId::ERROR {
                    return None;
                }
                let kind = self.finish_value_pattern(pattern, to, is_address || derefs > 0)?;
                match derefs {
                    0 => kind,
                    _ => PatternKind::Deref(derefs, Box::new(Pattern { kind, span })),
                }
            }
        };
        Some(Pattern { kind, span })
    }

    /// Finishes a pattern that says what the value itself is, which isn't a pointer.
    fn finish_value_pattern(
        &self,
        pattern: &hir::Pattern,
        ty: TypeId,
        is_address: bool,
    ) -> Option<PatternKind> {
        let known = self.infer.types.get(ty);
        Some(match &pattern.kind {
            hir::PatternKind::Literal(literal) => {
                self.value_pattern(&self.literal_value(*literal, known)?, ty, pattern.span)?
            }
            hir::PatternKind::Range(from, to) => {
                let [from, to] = [*from, *to].map(|end| whole_number(&self.literal_value(end, known)?));
                PatternKind::Range(from?, to?)
            }
            hir::PatternKind::Tuple(parts) => {
                let types = match known {
                    Type::Tuple(types) => self.infer.types.list(types),
                    _ => &[],
                };
                let parts = (0..).zip(parts).zip(types);
                let parts = parts
                    .map(|((index, part), ty)| Some((index, self.finish_pattern(part, *ty, is_address)?)));
                PatternKind::Fields(parts.collect::<Option<_>>()?)
            }
            hir::PatternKind::Adt { adt, variant, fields } => {
                let definition = self.infer.types.adt(*adt);
                let known = &definition.variants[*variant as usize].fields;
                let fields = fields.iter().map(|(index, field)| {
                    Some((*index, self.finish_pattern(field, known[*index as usize].ty, is_address)?))
                });
                let fields = fields.collect::<Option<_>>()?;
                match definition.kind {
                    AdtKind::Struct => PatternKind::Fields(fields),
                    AdtKind::Enum => PatternKind::Variant { variant: *variant, fields },
                }
            }
            _ => unreachable!("the others don't look at the value"),
        })
    }

    /// The pattern that a constant value stands for.
    fn value_pattern(&self, value: &ConstValue, ty: TypeId, span: Span) -> Option<PatternKind> {
        let types = &self.infer.types;
        let parts = |values: &[ConstValue], types: &mut dyn Iterator<Item = TypeId>| {
            let parts = (0..).zip(values).zip(types).map(|((index, value), ty)| {
                Some((index, Pattern { kind: self.value_pattern(value, ty, span)?, span }))
            });
            parts.collect::<Option<Vec<_>>>()
        };
        Some(match (value, types.get(ty)) {
            (ConstValue::Float(value), _) => PatternKind::Float(*value),
            (ConstValue::Str(text), _) => PatternKind::Text(*text),
            (ConstValue::Unit, _) => PatternKind::Fields(Vec::new()),
            (ConstValue::Aggregate { fields, .. }, Type::Tuple(list)) => {
                PatternKind::Fields(parts(fields, &mut types.list(list).iter().copied())?)
            }
            (ConstValue::Aggregate { variant, fields }, Type::Adt(adt)) => {
                let definition = types.adt(adt);
                let known = &definition.variants[*variant as usize].fields;
                let fields = parts(fields, &mut known.iter().map(|field| field.ty))?;
                match definition.kind {
                    AdtKind::Struct => PatternKind::Fields(fields),
                    AdtKind::Enum => PatternKind::Variant { variant: *variant, fields },
                }
            }
            _ => {
                let value = whole_number(value)?;
                PatternKind::Range(value, value)
            }
        })
    }

    /// The value of a literal in a pattern, if it fits the type.
    fn literal_value(&self, literal: ExprId, ty: Type) -> Option<ConstValue> {
        let (literal, is_negated) = match self.body.exprs[literal].kind {
            ExprKind::Unary { op: UnaryOp::Neg, operand } => (operand, true),
            _ => (literal, false),
        };
        match (&self.body.exprs[literal].kind, ty) {
            (ExprKind::Int { value, .. }, Type::Int(ty)) => {
                let value = i128::try_from(*value).ok()?;
                let value = if is_negated { -value } else { value };
                fits(value, ty).then_some(ConstValue::Int(value))
            }
            (ExprKind::Float { value, .. }, Type::Float(ty)) => {
                let value = match ty {
                    FloatType::F32 => value.as_f32.into(),
                    FloatType::F64 => value.as_f64,
                };
                let value = if is_negated { -value } else { value };
                value.is_finite().then_some(ConstValue::Float(value))
            }
            (ExprKind::Bool(value), _) => Some(ConstValue::Bool(*value)),
            (ExprKind::Char(value), _) => Some(ConstValue::Char(*value)),
            (ExprKind::Str(text), _) => Some(ConstValue::Str(*text)),
            (ExprKind::Const(id), _) => self.constants.consts[*id].value.clone(),
            _ => None,
        }
    }
}

/// A value that has neighbours, as a number. `false` and `true` are 0 and 1.
fn whole_number(value: &ConstValue) -> Option<i128> {
    match *value {
        ConstValue::Int(value) => Some(value),
        ConstValue::Char(value) => Some(value as i128),
        ConstValue::Bool(value) => Some(value.into()),
        _ => None,
    }
}
