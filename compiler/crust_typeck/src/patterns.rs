//! Checks patterns: finds the types of their variables, and turns them into a form that later stages can use.

use crust_hir::{self as hir, AdtKind, ExprId, ExprKind, LocalId, TypeRefId, UnaryOp};
use crust_source::{Ident, Span, Symbol};

use crate::check::{Because, Checker, Expected};
use crate::coverage::Coverage;
use crate::infer::{Kind, Look};
use crate::types::{FloatType, MAX_TYPE_DEPTH, Type, TypeId, TypeStore, written_type};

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
            ty: written_type(self.program, ty, &mut self.infer.types),
            because: Because::Declared(self.program.type_span(ty)),
        });
        let found = init.map(|init| (init, self.expr(init, declared)));
        let matched = match (declared, found) {
            (Some(Expected { ty, because }), _) => Matched { ty, through: None, because },
            (None, Some((init, ty))) => self.matched(init, ty),
            // The first value that the variable gets decides its type.
            (None, None) => return,
        };
        let is_name = matches!(pattern.kind, hir::PatternKind::Bind(_));
        if self.pattern(pattern, matched) && !is_name {
            self.matches.push(id);
        }
        init.iter().for_each(|init| self.check_kept_addresses(*init));
    }

    /// The value of an expression, for a pattern.
    fn matched(&mut self, value: ExprId, ty: TypeId) -> Matched {
        let ty = if ty == TypeId::NEVER { self.infer.fresh(Kind::Diverging) } else { ty };
        Matched { ty, through: None, because: Because::Place(value) }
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
        let matched = self.matched(value, ty);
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
            Look::Open(Kind::Any | Kind::Diverging) => self.unknown_pointer(span),
            _ => self.not_a_pointer(span, matched),
        }
        self.unknown_pattern(inner, matched);
        false
    }

    fn literal_pattern(&mut self, literal: ExprId, matched: Matched) -> bool {
        let found = self.expr(literal, None);
        if found == TypeId::ERROR {
            return false;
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
            _ => false,
        }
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
                _ => unreachable!("only these have patterns"),
            };
            let ty = value.map_or(TypeId::ERROR, |value| self.type_of(value));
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
            hir::PatternKind::Literal(literal) => match (self.whole_number(*literal, known), known) {
                (Some(value), _) => PatternKind::Range(value, value),
                (None, Type::Str) => match self.body.exprs[*literal].kind {
                    ExprKind::Str(text) => PatternKind::Text(text),
                    _ => return None,
                },
                (None, Type::Float(ty)) => PatternKind::Float(self.float(*literal, ty)?),
                _ => return None,
            },
            hir::PatternKind::Range(from, to) => {
                PatternKind::Range(self.whole_number(*from, known)?, self.whole_number(*to, known)?)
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

    /// The number that a literal in a pattern stands for, if that is a whole number and fits its type.
    fn whole_number(&self, literal: ExprId, ty: Type) -> Option<i128> {
        let value = match self.body.exprs[literal].kind {
            ExprKind::Int { value, .. } => i128::try_from(value).ok()?,
            ExprKind::Unary { op: UnaryOp::Neg, operand } => match self.body.exprs[operand].kind {
                ExprKind::Int { value, .. } => -i128::try_from(value).ok()?,
                _ => return None,
            },
            ExprKind::Char(value) => return Some(value as i128),
            ExprKind::Bool(value) => return Some(value.into()),
            _ => return None,
        };
        matches!(ty, Type::Int(ty) if (ty.min()..=ty.max()).contains(&value)).then_some(value)
    }

    fn float(&self, literal: ExprId, ty: FloatType) -> Option<f64> {
        match self.body.exprs[literal].kind {
            ExprKind::Float { value, .. } => {
                let value = match ty {
                    FloatType::F32 => value.as_f32.into(),
                    FloatType::F64 => value.as_f64,
                };
                value.is_finite().then_some(value)
            }
            ExprKind::Unary { op: UnaryOp::Neg, operand } => self.float(operand, ty).map(|value| -value),
            _ => None,
        }
    }
}
