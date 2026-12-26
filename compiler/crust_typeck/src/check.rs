//! Checks function bodies: finds the type of each expression and compares it with what is needed there.

use crust_diagnostics::Diagnostics;
use crust_hir::{self as hir, BinaryOp, ExprId, ExprKind, LocalId, Program, TypeRefId, UnaryOp};
use crust_resolve::{AdtId, ConstId, Findings, FnId, StaticId, Suggester};
use crust_source::{IdVec, Interner, Span, Symbol};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::adts;
use crate::constants::{self, Constants, Global, Lengths};
use crate::errors::{declared_differently, not_for_c};
use crate::evaluate::Evaluator;
use crate::infer::{Inference, Kind, Look};
use crate::layout::Layouts;
use crate::loops::LoopType;
use crate::members::{Adjustment, Member, Members};
use crate::overlap::check_overlap;
use crate::overlay::{Added, Remap};
use crate::patterns::Pattern;
use crate::restrict::check_restrict;
use crate::sizes::check_sizes;
use crate::types::{FloatType, IntType, Type, TypeId, TypeStore, Types, written_type};

/// The types of a function's parameters and result.
#[derive(Clone, Debug)]
pub struct Signature {
    pub params: Vec<TypeId>,
    /// Which parameters are `restrict`. All of these are pointers, see [`Layouts::pointer`].
    pub restrict: Vec<bool>,
    pub ret: TypeId,
}

/// The type of everything in one function body, and what else type checking has found out about it.
pub struct BodyTypes {
    pub exprs: IdVec<ExprId, TypeId>,
    pub locals: IdVec<LocalId, TypeId>,
    /// What each `Field`, `MethodCall` and `TypeMember` refers to.
    pub members: FxHashMap<ExprId, Member>,
    /// What happens to the left side of a `.`, where that is anything at all.
    pub adjustments: FxHashMap<ExprId, Adjustment>,
    /// The expressions that give a pointer to an array, which then becomes a slice by itself. Here is the type
    /// of the pointer, and in `exprs` that of the slice.
    pub array_pointers: FxHashMap<ExprId, TypeId>,
    /// What each `for` gets in a round: a number of a range, a copy of a value in an array, or a pointer to one.
    pub for_values: FxHashMap<ExprId, TypeId>,
    /// The patterns of each `match`, one for each arm, and of each `let` and `for` that has more than a name.
    pub patterns: FxHashMap<ExprId, Vec<Pattern>>,
}

impl BodyTypes {
    /// What happens to the left side of a `.`.
    pub fn adjustment(&self, base: ExprId) -> Adjustment {
        self.adjustments.get(&base).copied().unwrap_or_default()
    }

    /// Replaces the ids of an overlay with those of the `Types` that took it in.
    pub(crate) fn translate(mut self, remap: &Remap) -> Self {
        let addresses = self.adjustments.values_mut().filter_map(|adjustment| adjustment.address.as_mut());
        let pointers = self.array_pointers.values_mut().chain(self.for_values.values_mut());
        let all = self.exprs.iter_mut().chain(self.locals.iter_mut()).chain(addresses).chain(pointers);
        all.for_each(|ty| *ty = remap.id(*ty));
        self
    }
}

/// The result of type checking.
pub struct Typed {
    pub types: Types,
    pub layouts: Layouts,
    pub signatures: IdVec<FnId, Signature>,
    /// `None` for `extern` functions.
    pub bodies: IdVec<FnId, Option<BodyTypes>>,
    pub consts: IdVec<ConstId, Global>,
    pub statics: IdVec<StaticId, Global>,
}

/// Checks a whole program: all type definitions, constants and signatures first, then each body on its own.
pub fn check(program: &Program, names: &Interner, out: &mut Diagnostics) -> Typed {
    let mut types = Types::default();
    let members = Members::new(program);
    let mut suggester = Suggester::default();
    let (constants, values) = constants::define(program, names, &mut types, &members, &mut suggester, out);
    let adts = adts::sorted(program, &types, out);
    let lengths = &constants.lengths;
    let signature = |function| signature(program, lengths, function, &mut types);
    let mut signatures: IdVec<_, _> = program.fns.iter().map(signature).collect();
    let all = Globals {
        program,
        names,
        types: &types,
        signatures: Some(&signatures),
        members: &members,
        constants: &constants,
    };
    let bodies = check_bodies(all, &signatures, &mut suggester, out);
    // The new types get their ids here, one function after the other, so that these are always the same.
    let mut take_in = |(body, added)| (body, types.absorb(added));
    let bodies = bodies.into_iter().map(|body| body.map(&mut take_in)).collect();
    let bodies = finish_bodies(program, names, &types, &constants, bodies, out);
    let layouts = Layouts::compute(&types, &adts);
    check_restrict(program, &types, &layouts, &mut signatures, out);
    let Constants { consts, statics, .. } = constants;
    let typed = Typed { types, layouts, signatures, bodies, consts, statics };
    check_sizes(program, &typed, &values, out);
    check_types_for_c(program, &typed, out);
    check_declarations_for_c(program, names, &typed, out);
    check_overlap(program, &typed, names, out);
    typed
}

/// Checks the body of each function on its own. The results have the ids that the function gave to its new types.
fn check_bodies(
    all: Globals,
    signatures: &IdVec<FnId, Signature>,
    suggester: &mut Suggester,
    out: &mut Diagnostics,
) -> Vec<Option<(BodyTypes, Added)>> {
    let program = all.program;
    let functions = program.fns.iter().zip(signatures.iter());
    Findings::map(
        functions,
        |(function, _)| function.span.length(),
        |(function, signature)| {
            let because = match function.ret {
                Some(ty) => Because::Declared(program.type_span(ty)),
                None => Because::NoReturnType(function.name.span),
            };
            let ret = Expected { ty: signature.ret, because };
            let Some(body) = &function.body else { return Default::default() };
            let (types, findings) = Checker::new(all, &signature.params, ret, body).body();
            (Some(types), findings)
        },
        suggester,
        out,
    )
}

/// Gives the types in each function their final ids, and reports calculations with known values that always fail.
fn finish_bodies(
    program: &Program,
    names: &Interner,
    types: &Types,
    constants: &Constants,
    bodies: Vec<Option<(BodyTypes, Remap)>>,
    out: &mut Diagnostics,
) -> IdVec<FnId, Option<BodyTypes>> {
    let functions = program.fns.iter().zip(bodies);
    let finished = out.map(
        functions,
        |(function, _)| function.span.length(),
        |(function, checked), out| {
            let (body, (known, remap)) = function.body.as_ref().zip(checked)?;
            let known = known.translate(&remap);
            let mut evaluator = Evaluator {
                program,
                names,
                types,
                constants,
                body,
                known: &known,
                out,
                is_constant: false,
                cast: None,
            };
            evaluator.value(body.root);
            Some(known)
        },
    );
    finished.into_iter().collect()
}

/// Reports the types in the signatures of C functions that C doesn't have. The layout of a struct is up to Crust,
/// so C couldn't read one. An enum around a pointer is a pointer that can be null.
fn check_types_for_c(program: &Program, typed: &Typed, out: &mut Diagnostics) {
    let Typed { types, layouts, signatures, .. } = typed;
    for (function, signature) in program.fns.iter().zip(signatures.iter()).filter(|(all, _)| all.is_extern) {
        let params = signature.params.iter().copied().zip(function.params.iter().map(|param| param.ty));
        for (ty, written) in params.chain(function.ret.map(|written| (signature.ret, written))) {
            let known = types.get(layouts.nullable_pointer(ty, types).unwrap_or(ty));
            let fits = matches!(
                known,
                Type::Int(_) | Type::Float(_) | Type::Bool | Type::Unit | Type::Pointer { .. } | Type::Error
            );
            if !fits {
                out.push(not_for_c(&types.name(ty), types.get(ty), program.type_span(written)));
            }
        }
    }
}

/// Reports a C function that two modules declare with different types.
fn check_declarations_for_c(program: &Program, names: &Interner, typed: &Typed, out: &mut Diagnostics) {
    let mut declared: FxHashMap<Symbol, FnId> = FxHashMap::default();
    for (id, function) in program.fns.iter_enumerated().filter(|(_, function)| function.is_extern) {
        let first_id = *declared.entry(function.name.name).or_insert(id);
        let first = &program.fns[first_id];
        // The second one in the same module is an error anyway.
        let is_other = first_id != id && first.module != function.module;
        if !is_other || same_for_c(typed, &typed.signatures[first_id], &typed.signatures[id]) {
            continue;
        }
        out.push(declared_differently(names, function.name, first.name.span));
    }
}

/// Whether C passes the parameters and the results of two functions in the same way. A type with an error fits all.
fn same_for_c(typed: &Typed, first: &Signature, second: &Signature) -> bool {
    let Typed { types, layouts, .. } = typed;
    let same = |(first, second): (TypeId, TypeId)| {
        let [one, other] =
            [first, second].map(|ty| types.get(layouts.nullable_pointer(ty, types).unwrap_or(ty)));
        first == second
            || matches!((one, other), (Type::Pointer { .. }, Type::Pointer { .. }))
            || matches!(one, Type::Error)
            || matches!(other, Type::Error)
    };
    first.params.len() == second.params.len()
        && first.params.iter().copied().zip(second.params.iter().copied()).all(same)
        && same((first.ret, second.ret))
}

fn signature(program: &Program, lengths: &Lengths, function: &hir::Function, types: &mut Types) -> Signature {
    let mut known = |ty| written_type(program, lengths, ty, types);
    let params = function.params.iter().map(|param| known(param.ty)).collect();
    let restrict = function.params.iter().map(|param| param.restrict.is_some()).collect();
    Signature { params, restrict, ret: function.ret.map_or(TypeId::UNIT, known) }
}

/// The type that is needed somewhere, and why.
#[derive(Clone, Copy)]
pub(crate) struct Expected {
    pub ty: TypeId,
    pub because: Because,
}

impl Expected {
    /// The same for a value inside this one, which should have the type `ty`. If this one should be the same as
    /// another, the type of what is in that one can't change any more.
    pub fn inside(self, ty: TypeId) -> Self {
        let because = match self.because {
            Because::SameAs(other) => Because::Place(other),
            because => because,
        };
        Self { ty, because }
    }
}

/// What an error points at to explain why a type is needed.
#[derive(Clone, Copy)]
pub(crate) enum Because {
    /// The construct itself needs it, as `if` needs a `bool`.
    Always,
    /// The type is written here.
    Declared(Span),
    /// It must match the type of this expression, and neither of the two decides alone.
    SameAs(ExprId),
    /// It must fit the type of this place or value, or a part of that.
    Place(ExprId),
    /// The variable defined here has this type.
    Variable(Span),
    /// The function defined here has no return type.
    NoReturnType(Span),
    /// It must fit what a `for` takes out of this expression in each round, which has this type, or a part of that.
    Each(ExprId, TypeId),
    /// The `break` here leaves the same loop without a value.
    Break(Span),
}

/// The types an operator works on.
#[derive(Clone, Copy)]
pub(crate) enum Needs {
    Number,
    SignedNumber,
    /// For `+` and `-`. Those on pointers are checked elsewhere, because the right side can be a number.
    Sum,
    /// For `<` and the like.
    Order,
    /// For `==` and `!=`.
    Equality,
    Integer,
    IntegerOrBool,
    Pointer,
}

impl Needs {
    pub fn of(op: BinaryOp) -> Self {
        use BinaryOp::*;
        match op {
            Mul | Div | Rem => Needs::Number,
            Add | Sub => Needs::Sum,
            Lt | Le | Gt | Ge => Needs::Order,
            BitAnd | BitOr | BitXor => Needs::IntegerOrBool,
            Shl | Shr => Needs::Integer,
            Eq | Ne => Needs::Equality,
        }
    }

    pub fn accept(self, ty: Type, program: &Program) -> bool {
        match (self, ty) {
            (_, Type::Error) => true,
            (Needs::Equality | Needs::IntegerOrBool, Type::Bool) => true,
            (Needs::Equality, Type::Str) | (Needs::Equality | Needs::Order, Type::Char) => true,
            (Needs::Equality, Type::Adt(adt)) => program.adts[adt].is_plain_enum(),
            (Needs::Equality | Needs::Order | Needs::Pointer, Type::Pointer { .. }) => true,
            (Needs::SignedNumber, Type::Int(ty)) => ty.signed(),
            (needs, Type::Int(_)) => !matches!(needs, Needs::Pointer),
            (needs, Type::Float(_)) => {
                !matches!(needs, Needs::Integer | Needs::IntegerOrBool | Needs::Pointer)
            }
            _ => false,
        }
    }
}

/// Something that can only be checked once every type is known.
enum Later {
    Operator {
        op: &'static str,
        needs: Needs,
        ty: TypeId,
        operand: ExprId,
    },
    Cast {
        value: ExprId,
        from: TypeId,
        to: TypeId,
    },
    /// `whole` is the literal, with the `-` in front of it if there is one.
    Literal {
        literal: ExprId,
        whole: ExprId,
    },
}

/// What checking a body needs to know about the rest of the program.
#[derive(Clone, Copy)]
pub(crate) struct Globals<'a> {
    pub program: &'a Program,
    pub names: &'a Interner,
    pub types: &'a Types,
    /// `None` for a constant value, which can't call functions.
    pub signatures: Option<&'a IdVec<FnId, Signature>>,
    pub members: &'a Members,
    pub constants: &'a Constants,
}

/// Checks the body of one function, or one constant value.
pub(crate) struct Checker<'a> {
    pub program: &'a Program,
    pub names: &'a Interner,
    pub out: Findings<'a>,
    pub param_count: usize,
    pub body: &'a hir::Body,
    pub infer: Inference<'a>,
    signatures: Option<&'a IdVec<FnId, Signature>>,
    pub members: &'a Members,
    pub constants: &'a Constants,
    ret: Expected,
    /// `Error` until an expression has been checked.
    pub exprs: IdVec<ExprId, TypeId>,
    locals: IdVec<LocalId, TypeId>,
    pub members_used: FxHashMap<ExprId, Member>,
    pub adjustments: FxHashMap<ExprId, Adjustment>,
    pub array_pointers: FxHashMap<ExprId, TypeId>,
    pub for_values: FxHashMap<ExprId, TypeId>,
    /// Each `match`, `let` and `for` whose patterns fit the type of the value, with this type.
    pub matches: Vec<(ExprId, TypeId)>,
    pub patterns: FxHashMap<ExprId, Vec<Pattern>>,
    /// Arrays without values, when nothing said what they could hold.
    pub empty_arrays: Vec<ExprId>,
    later: Vec<Later>,
    /// Numbers of values to move a pointer by, whose type wasn't known when they were checked.
    pub counts: Vec<(ExprId, TypeId)>,
    /// Whether a type that is too deep has been reported. There can be many that contain it.
    pub has_deep_type: bool,
    /// Whether a part of the current expression never finishes, such as a `return`, `break` or `continue`.
    pub diverges: bool,
    /// The loops around the current expression, from the outside in.
    pub loops: Vec<LoopType>,
    /// The private members that have been reported. Each is reported once in a function.
    pub private_members: FxHashSet<(AdtId, Member)>,
    /// The values in which addresses that are gone have been looked for. Several patterns of a `let` can keep the same.
    pub kept_values: FxHashSet<ExprId>,
}

impl<'a> Checker<'a> {
    pub fn new(globals: Globals<'a>, params: &[TypeId], ret: Expected, body: &'a hir::Body) -> Self {
        let Globals { program, names, types, signatures, members, constants } = globals;
        let mut infer = Inference::new(types);
        let mut param_types = params.iter();
        let locals = body.locals.iter();
        let locals = locals.map(|_| param_types.next().copied().unwrap_or_else(|| infer.fresh(Kind::Any)));
        let locals = locals.collect();
        let exprs = body.exprs.iter().map(|_| TypeId::ERROR).collect();
        Self {
            program,
            names,
            out: Findings::default(),
            param_count: params.len(),
            body,
            infer,
            signatures,
            members,
            constants,
            ret,
            exprs,
            locals,
            members_used: FxHashMap::default(),
            adjustments: FxHashMap::default(),
            array_pointers: FxHashMap::default(),
            for_values: FxHashMap::default(),
            matches: Vec::new(),
            patterns: FxHashMap::default(),
            empty_arrays: Vec::new(),
            later: Vec::new(),
            counts: Vec::new(),
            has_deep_type: false,
            diverges: false,
            loops: Vec::new(),
            private_members: FxHashSet::default(),
            kept_values: FxHashSet::default(),
        }
    }

    /// Whether this is a constant value, and not the body of a function.
    pub fn is_constant(&self) -> bool {
        self.signatures.is_none()
    }

    pub fn signature(&self, function: FnId) -> &'a Signature {
        &self.signatures.expect("constants can't call functions")[function]
    }

    pub fn written_type(&mut self, ty: TypeRefId) -> TypeId {
        written_type(self.program, &self.constants.lengths, ty, &mut self.infer.types)
    }

    /// Checks the body and returns the types of its expressions and variables.
    pub fn body(mut self) -> ((BodyTypes, Added), Findings<'a>) {
        self.expr(self.body.root, Some(self.ret));
        // In a constant, the address of a temporary value is no constant, which is a different error.
        if !self.is_constant() {
            self.check_kept_addresses(self.body.root);
        }
        self.decide_counts();
        self.find_unknown_arrays();
        self.find_unknown_locals();
        for later in std::mem::take(&mut self.later) {
            self.check_later(later);
        }
        for (id, expr) in self.body.exprs.iter_enumerated() {
            self.exprs[id] = self.finish(self.exprs[id], expr.span).unwrap_or(TypeId::ERROR);
            if let Some(&pointer) = self.array_pointers.get(&id) {
                let pointer = self.finish(pointer, expr.span).unwrap_or(TypeId::ERROR);
                self.array_pointers.insert(id, pointer);
            }
            if let Some(&value) = self.for_values.get(&id) {
                let value = self.finish(value, expr.span).unwrap_or(TypeId::ERROR);
                self.for_values.insert(id, value);
            }
        }
        for (id, local) in self.body.locals.iter_enumerated() {
            self.locals[id] = self.finish(self.locals[id], local.name.span).unwrap_or(TypeId::ERROR);
        }
        self.finish_patterns();
        let Self { exprs, locals, adjustments, array_pointers, for_values, patterns, .. } = self;
        let members = self.members_used;
        let types = BodyTypes { exprs, locals, members, adjustments, array_pointers, for_values, patterns };
        ((types, self.infer.types.finish()), self.out)
    }

    /// The final type of the expression or variable at `at`. Reports the first one that is too deep.
    pub fn finish(&mut self, ty: TypeId, at: Span) -> Option<TypeId> {
        let ty = self.infer.finish(ty);
        if self.infer.too_deep && !self.has_deep_type {
            self.type_too_deep(at);
        }
        ty
    }

    /// Reports variables whose type nothing decided, once for all those that must be equal.
    fn find_unknown_locals(&mut self) {
        for (id, local) in self.body.locals.iter_enumerated() {
            let ty = self.locals[id];
            if self.finish(ty, local.name.span).is_none() {
                self.unknown_type(self.names.get(local.name.name), local.name.span);
                self.infer.unify(ty, TypeId::ERROR);
            }
        }
    }

    fn check_later(&mut self, later: Later) {
        let mut finish = |ty| self.infer.finish(ty).unwrap_or(TypeId::ERROR);
        match later {
            Later::Operator { op, needs, ty, operand } => {
                let ty = finish(ty);
                match (needs, self.infer.types.get(ty)) {
                    // It would have been checked as pointer arithmetic, had this been known in time.
                    (Needs::Sum, Type::Pointer { .. }) => {
                        self.not_known_yet(operand, "used as a pointer here", "*i32");
                    }
                    (_, known) if needs.accept(known, self.program) => {}
                    _ => self.wrong_operand(op, needs, ty, operand),
                }
            }
            Later::Cast { value, from, to } => {
                let from = finish(from);
                let is_allowed = match (self.infer.types.get(from), self.infer.types.get(to)) {
                    (Type::Error | Type::Never, _) | (_, Type::Error) => true,
                    _ if from == to => true,
                    (Type::Bool | Type::Char, to) => matches!(to, Type::Int(_)),
                    (Type::Adt(adt), Type::Int(_)) => self.program.adts[adt].is_plain_enum(),
                    (Type::Int(IntType::U8), Type::Char) => true,
                    (Type::Slice { of: from, .. }, Type::Slice { of: to, .. }) => from == to,
                    (Type::Pointer { to: array, .. }, Type::Slice { of: to, .. }) => {
                        matches!(self.infer.types.get(array), Type::Array { of, .. } if of == to)
                    }
                    (Type::Pointer { .. }, Type::Pointer { .. } | Type::Int(IntType::Usize))
                    | (Type::Int(IntType::Usize), Type::Pointer { .. }) => true,
                    (from, to) => from.is_number() && to.is_number(),
                };
                if !is_allowed {
                    self.wrong_cast(value, from, to);
                }
            }
            Later::Literal { literal, whole } => {
                let ty = finish(self.exprs[literal]);
                self.check_literal(literal, whole, ty);
            }
        }
    }

    fn check_literal(&mut self, literal: ExprId, whole: ExprId, ty: TypeId) {
        let is_negated = literal != whole;
        let fits = match (&self.body.exprs[literal].kind, self.infer.types.get(ty)) {
            // Negating an unsigned number is a different error.
            (ExprKind::Int { .. }, Type::Int(ty)) if is_negated && !ty.signed() => true,
            (ExprKind::Int { value, .. }, Type::Int(ty)) => {
                let limit = if is_negated { -ty.min() } else { ty.max() };
                *value <= limit as u128
            }
            (ExprKind::Float { value, .. }, Type::Float(FloatType::F32)) => value.as_f32.is_finite(),
            (ExprKind::Float { value, .. }, Type::Float(FloatType::F64)) => value.as_f64.is_finite(),
            _ => true,
        };
        if !fits {
            self.literal_out_of_range(literal, whole, ty);
        }
    }

    /// Finds the type of an expression. Reports it when it doesn't fit `expected`.
    ///
    /// Returns `Never` for an expression that never has a value, and `Error` after reporting.
    pub fn expr(&mut self, id: ExprId, expected: Option<Expected>) -> TypeId {
        // Whether something before it finishes must not change its type.
        let is_unreachable = std::mem::replace(&mut self.diverges, false);
        let body = self.body;
        let ty = match &body.exprs[id].kind {
            // These pass `expected` on, so that errors point at the value inside.
            ExprKind::Block { stmts, tail } => self.block(id, stmts, *tail, expected),
            ExprKind::If { cond, then, otherwise } => self.if_expr(id, *cond, *then, *otherwise, expected),
            ExprKind::Match { value, arms, source } => self.match_expr(id, *value, arms, *source, expected),
            ExprKind::Loop { id: loop_id, source, body } => {
                self.loop_expr(id, (*loop_id, *source), *body, expected)
            }
            ExprKind::Tuple(values) => {
                let found = self.tuple(id, values, expected);
                self.fit(id, found, expected)
            }
            ExprKind::Array(values) => {
                let element = self.expected_element(expected);
                let found = self.array(id, values, element);
                self.fit(id, found, expected)
            }
            ExprKind::Repeat { value, len } => {
                let element = self.expected_element(expected);
                let found = self.repeat(id, *value, *len, element);
                self.fit(id, found, expected)
            }
            ExprKind::AddressOf(place) => {
                let found = self.address_of(id, *place, expected);
                self.fit(id, found, expected)
            }
            kind => {
                let found = self.kind(id, kind);
                self.fit(id, found, expected)
            }
        };
        self.exprs[id] = ty;
        self.diverges |= is_unreachable;
        ty
    }

    fn kind(&mut self, id: ExprId, kind: &'a ExprKind) -> TypeId {
        match kind {
            ExprKind::Int { suffix, .. } => {
                self.later.push(Later::Literal { literal: id, whole: id });
                suffix.map_or_else(|| self.infer.fresh(Kind::Int), |suffix| suffix.into())
            }
            ExprKind::Float { suffix, .. } => {
                self.later.push(Later::Literal { literal: id, whole: id });
                suffix.map_or_else(|| self.infer.fresh(Kind::Float), |suffix| suffix.into())
            }
            ExprKind::Bool(_) => TypeId::BOOL,
            ExprKind::Char(_) => TypeId::CHAR,
            ExprKind::Str(_) => TypeId::STR,
            ExprKind::CStr(_) => self.infer.types.intern(Type::Pointer { to: TypeId::U8, mutable: false }),
            ExprKind::Local(local) => self.locals[*local],
            ExprKind::Const(constant) => self.constants.consts[*constant].ty,
            ExprKind::Static(variable) => self.constants.statics[*variable].ty,
            ExprKind::Fn(function) => {
                self.function_as_value(id, *function);
                TypeId::ERROR
            }
            ExprKind::TypeMember { ty, name } => {
                if let Some(function) = self.type_member(id, *ty, *name) {
                    self.function_as_value(id, function);
                }
                TypeId::ERROR
            }
            ExprKind::Construct { adt, variant, fields } => self.construct(*adt, *variant, fields),
            ExprKind::Field { base, name } => self.field(id, *base, *name),
            ExprKind::MethodCall { base, name, args } => self.method_call(id, *base, *name, args),
            ExprKind::Unary { op, operand } => self.unary(id, *op, *operand),
            ExprKind::Binary { op, left, right } => {
                let ty = self.operands(*op, *left, *right, false);
                if op.is_comparison() { TypeId::BOOL } else { ty }
            }
            ExprKind::Deref(pointer) => self.target(*pointer),
            ExprKind::Index { base, index } => self.index(*base, *index),
            ExprKind::Slice { base, from, to } => self.slice(id, *base, *from, *to),
            ExprKind::Cast { value, ty } => {
                let to = self.written_type(*ty);
                self.cast(*value, to)
            }
            ExprKind::Call { callee, args } => self.call(id, *callee, args),
            ExprKind::Let { pattern, ty, init } => {
                self.let_statement(id, pattern, *ty, *init);
                TypeId::UNIT
            }
            ExprKind::Assign { place, value } => {
                self.assignment(*place, *value);
                TypeId::UNIT
            }
            ExprKind::AssignOp { op, place, value } => {
                self.operands(*op, *place, *value, true);
                self.check_can_change(*place);
                TypeId::UNIT
            }
            ExprKind::Return(value) => {
                match value {
                    Some(value) => {
                        self.expr(*value, Some(self.ret));
                        self.check_kept_addresses(*value);
                    }
                    None => _ = self.fit(id, TypeId::UNIT, Some(self.ret)),
                }
                self.diverge()
            }
            ExprKind::For { id: loop_id, pattern, values, body } => {
                self.for_loop(id, *loop_id, pattern, *values, *body);
                TypeId::UNIT
            }
            ExprKind::Break { target, value } => {
                self.break_expr(id, *target, *value);
                self.diverge()
            }
            ExprKind::Continue { .. } | ExprKind::Panic(_) => self.diverge(),
            ExprKind::Error => TypeId::ERROR,
            ExprKind::Block { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Loop { .. }
            | ExprKind::Tuple(_)
            | ExprKind::Array(_)
            | ExprKind::Repeat { .. }
            | ExprKind::AddressOf(_) => unreachable!("handled by `expr`"),
        }
    }

    fn diverge(&mut self) -> TypeId {
        self.diverges = true;
        TypeId::NEVER
    }

    fn block(
        &mut self,
        id: ExprId,
        stmts: &[ExprId],
        tail: Option<ExprId>,
        expected: Option<Expected>,
    ) -> TypeId {
        for &stmt in stmts {
            self.expr(stmt, None);
        }
        if let Some(tail) = tail {
            return self.expr(tail, expected);
        }
        if self.diverges {
            return TypeId::NEVER;
        }
        match expected {
            Some(expected) if !self.infer.unify(TypeId::UNIT, expected.ty) => {
                self.missing_value(id, stmts.last().copied(), expected);
                TypeId::ERROR
            }
            _ => TypeId::UNIT,
        }
    }

    fn if_expr(
        &mut self,
        id: ExprId,
        cond: ExprId,
        then: ExprId,
        otherwise: Option<ExprId>,
        expected: Option<Expected>,
    ) -> TypeId {
        let bool_needed = Expected { ty: TypeId::BOOL, because: Because::Always };
        self.expr(cond, Some(bool_needed));
        let before = self.diverges;
        let Some(otherwise) = otherwise else {
            let ty = self.without_else(id, then, expected);
            self.diverges = before;
            return ty;
        };
        // `a && b` and `a || b`: both sides are `bool`, whatever is needed outside.
        if !(self.body.is_block(then) && self.body.is_block(otherwise)) {
            self.expr(then, Some(bool_needed));
            self.expr(otherwise, Some(bool_needed));
            self.diverges = before;
            return self.fit(id, TypeId::BOOL, expected);
        }

        let first = self.expr(then, expected);
        let first_diverges = std::mem::replace(&mut self.diverges, before);
        let same_as_first = Expected { ty: first, because: Because::SameAs(self.value_of(then)) };
        let second = self.expr(otherwise, expected.or((first != TypeId::NEVER).then_some(same_as_first)));
        self.diverges = before || (first_diverges && self.diverges);
        match (first, second) {
            (TypeId::ERROR, _) | (_, TypeId::ERROR) => TypeId::ERROR,
            (TypeId::NEVER, ty) | (ty, TypeId::NEVER) => ty,
            (first, second) => self.either(first, second),
        }
    }

    /// Checks the body of an `if` or `if let` that has no `else`.
    pub fn without_else(&mut self, id: ExprId, then: ExprId, expected: Option<Expected>) -> TypeId {
        if let Some(expected) = expected
            && !self.infer.unify(TypeId::UNIT, expected.ty)
        {
            self.expr(then, None);
            self.missing_else(id, expected);
            return TypeId::ERROR;
        }
        self.expr(then, Some(Expected { ty: TypeId::UNIT, because: Because::Always }));
        TypeId::UNIT
    }

    /// The type found for an expression that has been checked.
    pub fn type_of(&self, id: ExprId) -> TypeId {
        self.exprs[id]
    }

    pub fn set_type(&mut self, id: ExprId, ty: TypeId) {
        self.exprs[id] = ty;
    }

    pub fn local_type(&self, id: LocalId) -> TypeId {
        self.locals[id]
    }

    /// The expression that gives a block its value, or the block itself when it has none.
    pub fn value_of(&self, mut id: ExprId) -> ExprId {
        while let ExprKind::Block { tail: Some(tail), .. } = self.body.exprs[id].kind {
            id = tail;
        }
        id
    }

    fn assignment(&mut self, place: ExprId, value: ExprId) {
        let ty = self.expr(place, None);
        self.check_can_change(place);
        let because = match self.body.exprs[place].kind {
            ExprKind::Local(local) => Because::Variable(self.body.locals[local].name.span),
            ExprKind::Static(variable) => {
                Because::Declared(self.program.type_span(self.program.statics[variable].ty))
            }
            _ => Because::Place(place),
        };
        let expected = Some(Expected { ty, because });
        match self.infer.look(ty) {
            // The whole value decides the type, as in a `let`, and not the first branch of an `if`.
            Look::Open(Kind::Any | Kind::Diverging) => {
                let found = self.expr(value, None);
                self.fit(value, found, expected);
            }
            _ => _ = self.expr(value, expected),
        }
        self.check_kept_addresses(value);
    }

    fn unary(&mut self, id: ExprId, op: UnaryOp, operand: ExprId) -> TypeId {
        let ty = self.expr(operand, None);
        let needs = match op {
            UnaryOp::Neg => Needs::SignedNumber,
            UnaryOp::Not => Needs::IntegerOrBool,
        };
        if op == UnaryOp::Neg
            && let Some(Later::Literal { literal, whole }) = self.later.last_mut()
            && *literal == operand
        {
            *whole = id;
        }
        if self.operand(op.symbol(), needs, ty, operand) { ty } else { TypeId::ERROR }
    }

    /// Checks the operands of `left op right` or `left op= right`, and returns their common type.
    fn operands(&mut self, op: BinaryOp, left: ExprId, right: ExprId, is_assignment: bool) -> TypeId {
        let first = self.expr(left, None);
        if self.pointer(first).is_some() {
            return self.pointer_operator(op, first, left, right, is_assignment);
        }
        let fits = self.operand(op.symbol(), Needs::of(op), first, left);
        if op.is_shift() {
            // The amount can have any integer type.
            let amount = self.expr(right, None);
            let fits = self.operand(op.symbol(), Needs::Integer, amount, right) && fits;
            return if fits { first } else { TypeId::ERROR };
        }
        if !fits {
            self.expr(right, None);
            return TypeId::ERROR;
        }
        match self.right_operand(op, right, Some(Expected { ty: first, because: Because::SameAs(left) })) {
            // The right side can say what the left one is. If that is wrong, it is reported at the end.
            Some(_) if self.can_fit(Needs::of(op), first) => first,
            _ => TypeId::ERROR,
        }
    }

    /// Checks the right side of an operator, and returns its type, or `None` after an error.
    pub fn right_operand(
        &mut self,
        op: BinaryOp,
        right: ExprId,
        expected: Option<Expected>,
    ) -> Option<TypeId> {
        match self.expr(right, expected) {
            TypeId::ERROR => None,
            // It would fit every type that is expected. Like after every other error, that type isn't known then.
            TypeId::NEVER => {
                self.never_has_a_value(op.symbol(), right);
                if let Some(expected) = expected {
                    self.infer.unify(expected.ty, TypeId::ERROR);
                }
                None
            }
            ty => Some(ty),
        }
    }

    /// Checks that an operator works on a type, now or once the type is known. If it certainly doesn't, this returns
    /// `false`, and there is no result.
    pub fn operand(&mut self, op: &'static str, needs: Needs, ty: TypeId, operand: ExprId) -> bool {
        let can_fit = self.can_fit(needs, ty);
        if let Look::Open(..) = self.infer.look(ty) {
            self.later.push(Later::Operator { op, needs, ty, operand });
        } else if !can_fit {
            let ty = self.infer.shallow(ty);
            self.wrong_operand(op, needs, ty, operand);
        }
        can_fit
    }

    /// Whether an operator works on a type, as far as that is known.
    fn can_fit(&mut self, needs: Needs, ty: TypeId) -> bool {
        match self.infer.look(ty) {
            Look::Known(known) => needs.accept(known, self.program),
            Look::Open(Kind::Float) => needs.accept(Type::Float(FloatType::F64), self.program),
            Look::Open(_) => true,
        }
    }

    fn cast(&mut self, value: ExprId, to: TypeId) -> TypeId {
        let from = self.expr(value, None);
        // In `300 as u8`, the number is meant to be a `u8` from the start. But `-1 as u8` converts an `i32`.
        let (mut number, mut is_negated) = (value, false);
        while let ExprKind::Unary { op, operand } = self.body.exprs[number].kind {
            is_negated |= op == UnaryOp::Neg;
            number = operand;
        }
        let kinds = (&self.body.exprs[number].kind, self.infer.look(from), self.infer.types.get(to));
        let target = match kinds {
            (ExprKind::Int { .. }, Look::Open(Kind::Int), Type::Int(int)) => {
                (int.signed() || !is_negated).then_some(to)
            }
            (ExprKind::Int { .. }, Look::Open(Kind::Int), Type::Pointer { .. }) => {
                (!is_negated).then_some(TypeId::USIZE)
            }
            (ExprKind::Int { .. }, Look::Open(Kind::Int), Type::Char) => (!is_negated).then_some(TypeId::U8),
            (ExprKind::Float { .. }, Look::Open(Kind::Float), Type::Float(_)) => Some(to),
            // Anything else keeps its own type. Taking the new one would change how it is calculated, and the
            // types of the variables in it.
            _ => None,
        };
        if let Some(target) = target {
            self.infer.unify(from, target);
        }
        // The same goes for the numbers in `&[1, 2] as *const [u8]`.
        if let Type::Slice { of: needed, .. } = self.infer.types.get(to)
            && self.is_list_of_numbers(value)
            && let Some((array, _)) = self.pointer(from)
            && let Look::Known(Type::Array { of, .. }) = self.infer.look(array)
        {
            self.infer.unify(of, needed);
        }
        self.later.push(Later::Cast { value, from, to });
        to
    }

    /// Whether this is `&` and a new array of numbers that are written out, without a sign.
    fn is_list_of_numbers(&self, id: ExprId) -> bool {
        let kind = |id: ExprId| &self.body.exprs[id].kind;
        let is_number = |id: &ExprId| matches!(kind(*id), ExprKind::Int { .. } | ExprKind::Float { .. });
        let ExprKind::AddressOf(array) = *kind(id) else { return false };
        match kind(array) {
            ExprKind::Array(values) => values.iter().all(is_number),
            ExprKind::Repeat { value, .. } => is_number(value),
            _ => false,
        }
    }

    fn call(&mut self, id: ExprId, callee: ExprId, args: &[ExprId]) -> TypeId {
        let function = match self.body.exprs[callee].kind {
            ExprKind::Fn(function) => Some(function),
            ExprKind::TypeMember { ty, name } => self.type_member(callee, ty, name),
            _ => {
                let ty = self.expr(callee, None);
                if !matches!(self.infer.look(ty), Look::Known(Type::Error)) {
                    self.not_a_function(callee, ty);
                }
                None
            }
        };
        match function {
            Some(function) => self.arguments(id, function, args, false),
            None => {
                self.arguments_of_unknown(args);
                TypeId::ERROR
            }
        }
    }

    /// Checks the arguments of a call, and returns the type of its result. `is_method` says whether the first
    /// parameter gets the value on the left side of a `.`, which isn't in `args`.
    pub fn arguments(&mut self, id: ExprId, function: FnId, args: &[ExprId], is_method: bool) -> TypeId {
        let first = usize::from(is_method);
        let signature = self.signature(function);
        let written = &self.program.fns[function].params[first..];
        let count_fits = args.len() == written.len();
        for (index, &arg) in args.iter().enumerate() {
            let expected = count_fits.then(|| Expected {
                ty: signature.params[first + index],
                because: Because::Declared(self.program.type_span(written[index].ty)),
            });
            self.expr(arg, expected);
        }
        if !count_fits && !is_incomplete(self.body, args) {
            let called = &self.program.fns[function];
            let name = self.program.function_name(called, self.names);
            self.wrong_argument_count(id, &name, Some(called.name.span), written.len(), args.len());
        }
        signature.ret
    }

    /// Checks the arguments of a call to something that isn't known.
    pub fn arguments_of_unknown(&mut self, args: &[ExprId]) {
        for &arg in args {
            self.expr(arg, None);
        }
    }
}

/// Whether the parser couldn't read all arguments. It puts an error at the end then.
pub(crate) fn is_incomplete(body: &hir::Body, args: &[ExprId]) -> bool {
    args.last().is_some_and(|&arg| matches!(body.exprs[arg].kind, ExprKind::Error))
}

/// The smallest type a number that is too large for `i32` could have.
pub(crate) fn larger_type(value: u128, is_negated: bool) -> Option<TypeId> {
    let limit = |ty: IntType| if is_negated { -ty.min() } else { ty.max() };
    let fits = |ty| value <= limit(ty) as u128;
    [(IntType::I64, TypeId::I64), (IntType::U64, TypeId::U64)]
        .into_iter()
        .find(|(ty, _)| fits(*ty))
        .map(|(_, id)| id)
}
