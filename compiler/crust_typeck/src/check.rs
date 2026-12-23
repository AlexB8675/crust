//! Checks function bodies: finds the type of each expression and compares it with what is needed there.

use crust_diagnostics::Diagnostics;
use crust_hir::{self as hir, BinaryOp, ExprId, ExprKind, LocalId, Program, UnaryOp};
use crust_resolve::FnId;
use crust_source::{IdVec, Interner, Span};

use crate::infer::{Inference, Kind, Look};
use crate::overlay::{Added, Remap};
use crate::types::{FloatType, IntType, Type, TypeId, TypeStore, Types};

/// The types of a function's parameters and result.
#[derive(Clone, Debug)]
pub struct Signature {
    pub params: Vec<TypeId>,
    pub ret: TypeId,
}

/// The type of everything in one function body.
pub struct BodyTypes {
    pub exprs: IdVec<ExprId, TypeId>,
    pub locals: IdVec<LocalId, TypeId>,
}

impl BodyTypes {
    /// Replaces the ids of an overlay with those of the `Types` that took it in.
    fn translate(mut self, remap: &Remap) -> Self {
        self.exprs.iter_mut().chain(self.locals.iter_mut()).for_each(|ty| *ty = remap.id(*ty));
        self
    }
}

/// The result of type checking.
pub struct Typed {
    pub types: Types,
    pub signatures: IdVec<FnId, Signature>,
    /// `None` for `extern` functions.
    pub bodies: IdVec<FnId, Option<BodyTypes>>,
}

/// Checks a whole program: all signatures first, then each body on its own.
pub fn check(program: &Program, names: &Interner, out: &mut Diagnostics) -> Typed {
    let mut types = Types::default();
    let signatures = program.fns.iter().map(signature).collect();
    let mut bodies = IdVec::new();
    for function in program.fns.iter() {
        let body = function.body.as_ref();
        bodies.push(body.map(|body| {
            let checker = Checker::new(program, names, &types, &signatures, function, body, out);
            let (result, added) = checker.body();
            result.translate(&types.absorb(added))
        }));
    }
    Typed { types, signatures, bodies }
}

fn signature(function: &hir::Function) -> Signature {
    let params = function.params.iter().map(|(_, ty)| ty.kind.into()).collect();
    let ret = function.ret.map_or(TypeId::UNIT, |ty| ty.kind.into());
    Signature { params, ret }
}

/// The type that is needed somewhere, and why.
#[derive(Clone, Copy)]
pub(crate) struct Expected {
    pub ty: TypeId,
    pub because: Because,
}

/// What an error points at to explain why a type is needed.
#[derive(Clone, Copy)]
pub(crate) enum Because {
    /// The construct itself needs it, as `if` needs a `bool`.
    Always,
    /// The type is written here.
    Declared(Span),
    /// It must match the type of this expression.
    SameAs(ExprId),
    /// The variable defined here has this type.
    Variable(Span),
    /// The function defined here has no return type.
    NoReturnType(Span),
}

/// The types an operator works on.
#[derive(Clone, Copy)]
pub(crate) enum Needs {
    Number,
    SignedNumber,
    NumberOrBool,
    Integer,
    IntegerOrBool,
}

impl Needs {
    fn of(op: BinaryOp) -> Self {
        use BinaryOp::*;
        match op {
            Add | Sub | Mul | Div | Rem | Lt | Le | Gt | Ge => Needs::Number,
            BitAnd | BitOr | BitXor => Needs::IntegerOrBool,
            Shl | Shr => Needs::Integer,
            Eq | Ne => Needs::NumberOrBool,
        }
    }

    pub fn accept(self, ty: Type) -> bool {
        match (self, ty) {
            (_, Type::Error | Type::Never) => true,
            (Needs::NumberOrBool | Needs::IntegerOrBool, Type::Bool) => true,
            (Needs::SignedNumber, Type::Int(ty)) => ty.signed(),
            (_, Type::Int(_)) => true,
            (Needs::Number | Needs::SignedNumber | Needs::NumberOrBool, Type::Float(_)) => true,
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

/// Checks one function body.
pub(crate) struct Checker<'a> {
    pub program: &'a Program,
    pub names: &'a Interner,
    pub out: &'a mut Diagnostics,
    pub body: &'a hir::Body,
    pub infer: Inference<'a>,
    signatures: &'a IdVec<FnId, Signature>,
    ret: Expected,
    /// `Error` until an expression has been checked.
    exprs: IdVec<ExprId, TypeId>,
    locals: IdVec<LocalId, TypeId>,
    later: Vec<Later>,
    /// Whether the code at this point can't be reached, because of a `return`, `break` or `continue`.
    diverges: bool,
}

impl<'a> Checker<'a> {
    fn new(
        program: &'a Program,
        names: &'a Interner,
        types: &'a Types,
        signatures: &'a IdVec<FnId, Signature>,
        function: &'a hir::Function,
        body: &'a hir::Body,
        out: &'a mut Diagnostics,
    ) -> Self {
        let mut infer = Inference::new(types);
        let mut local = |local: &hir::Local| match local.ty {
            Some(ty) => ty.kind.into(),
            None => infer.fresh(Kind::Any),
        };
        let locals = body.locals.iter().map(&mut local).collect();
        let ret = match function.ret {
            Some(ty) => Expected { ty: ty.kind.into(), because: Because::Declared(ty.span) },
            None => Expected { ty: TypeId::UNIT, because: Because::NoReturnType(function.name.span) },
        };
        let exprs = body.exprs.iter().map(|_| TypeId::ERROR).collect();
        let later = Vec::new();
        Self { program, names, out, body, infer, signatures, ret, exprs, locals, later, diverges: false }
    }

    /// Checks the body and returns the types of its expressions and variables.
    fn body(mut self) -> (BodyTypes, Added) {
        self.expr(self.body.root, Some(self.ret));
        self.find_unknown_locals();
        for later in std::mem::take(&mut self.later) {
            self.check_later(later);
        }
        let Self { exprs, locals, mut infer, .. } = self;
        let mut finish = |ty: TypeId| infer.finish(ty).unwrap_or(TypeId::ERROR);
        let result = BodyTypes {
            exprs: exprs.into_iter().map(&mut finish).collect(),
            locals: locals.into_iter().map(&mut finish).collect(),
        };
        (result, infer.types.finish())
    }

    /// Reports variables whose type nothing decided, once for all those that must be equal.
    fn find_unknown_locals(&mut self) {
        for (id, local) in self.body.locals.iter_enumerated() {
            let ty = self.locals[id];
            if self.infer.finish(ty).is_none() {
                self.unknown_type(local.name);
                self.infer.unify(ty, TypeId::ERROR);
            }
        }
    }

    fn check_later(&mut self, later: Later) {
        let mut finish = |ty| self.infer.finish(ty).unwrap_or(TypeId::ERROR);
        match later {
            Later::Operator { op, needs, ty, operand } => {
                let ty = finish(ty);
                if !needs.accept(self.infer.types.get(ty)) {
                    self.wrong_operand(op, needs, ty, operand);
                }
            }
            Later::Cast { value, from, to } => {
                let from = finish(from);
                let is_allowed = match (self.infer.types.get(from), self.infer.types.get(to)) {
                    (Type::Error | Type::Never, _) | (_, Type::Error) => true,
                    _ if from == to => true,
                    (Type::Bool, to) => matches!(to, Type::Int(_)),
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
    /// Returns `Never` for an expression that never finishes, and `Error` after reporting.
    fn expr(&mut self, id: ExprId, expected: Option<Expected>) -> TypeId {
        let body = self.body;
        let ty = match &body.exprs[id].kind {
            // These pass `expected` on, so that errors point at the value inside.
            ExprKind::Block { stmts, tail } => self.block(id, stmts, *tail, expected),
            ExprKind::If { cond, then, otherwise } => self.if_expr(id, *cond, *then, *otherwise, expected),
            kind => {
                let found = self.kind(id, kind);
                self.fit(id, found, expected)
            }
        };
        self.exprs[id] = ty;
        ty
    }

    /// Compares the type that was found with the one that is needed.
    fn fit(&mut self, id: ExprId, found: TypeId, expected: Option<Expected>) -> TypeId {
        let Some(expected) = expected else { return found };
        if found == TypeId::NEVER || self.infer.unify(found, expected.ty) {
            return found;
        }
        self.mismatch(id, found, expected);
        TypeId::ERROR
    }

    fn kind(&mut self, id: ExprId, kind: &ExprKind) -> TypeId {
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
            ExprKind::Local(local) => self.locals[*local],
            ExprKind::Fn(function) => {
                self.function_as_value(id, *function);
                TypeId::ERROR
            }
            ExprKind::Unary { op, operand } => self.unary(id, *op, *operand),
            ExprKind::Binary { op, left, right } => {
                let ty = self.operands(*op, *left, *right);
                if op.is_comparison() { TypeId::BOOL } else { ty }
            }
            ExprKind::Cast { value, ty } => self.cast(*value, ty.kind.into()),
            ExprKind::Call { callee, args } => self.call(id, *callee, args),
            ExprKind::Let { local, init } => {
                self.let_statement(*local, *init);
                TypeId::UNIT
            }
            ExprKind::Assign { place, value } => {
                let expected = self.place(*place);
                self.expr(*value, Some(expected));
                TypeId::UNIT
            }
            ExprKind::AssignOp { op, place, value } => {
                self.operands(*op, *place, *value);
                TypeId::UNIT
            }
            ExprKind::Loop { body } => {
                let before = self.diverges;
                self.expr(*body, Some(Expected { ty: TypeId::UNIT, because: Because::Always }));
                self.diverges = before;
                TypeId::UNIT
            }
            ExprKind::Return(value) => {
                match value {
                    Some(value) => _ = self.expr(*value, Some(self.ret)),
                    None => _ = self.fit(id, TypeId::UNIT, Some(self.ret)),
                }
                self.diverge()
            }
            ExprKind::Break | ExprKind::Continue => self.diverge(),
            ExprKind::Error => TypeId::ERROR,
            ExprKind::Block { .. } | ExprKind::If { .. } => unreachable!("handled by `expr`"),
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
            let ty = self.if_without_else(id, then, expected);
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
            (TypeId::NEVER, ty) | (ty, _) => ty,
        }
    }

    fn if_without_else(&mut self, id: ExprId, then: ExprId, expected: Option<Expected>) -> TypeId {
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

    /// The expression that gives a block its value, or the block itself when it has none.
    fn value_of(&self, mut id: ExprId) -> ExprId {
        while let ExprKind::Block { tail: Some(tail), .. } = self.body.exprs[id].kind {
            id = tail;
        }
        id
    }

    fn let_statement(&mut self, local: LocalId, init: Option<ExprId>) {
        let Some(init) = init else { return };
        let ty = self.locals[local];
        if let Some(declared) = self.body.locals[local].ty {
            self.expr(init, Some(Expected { ty, because: Because::Declared(declared.span) }));
            return;
        }
        let mut found = self.expr(init, None);
        if found == TypeId::NEVER {
            found = self.infer.fresh(Kind::Diverging);
        }
        self.infer.unify(ty, found);
    }

    /// Finds the type that a value assigned to `place` must have.
    fn place(&mut self, place: ExprId) -> Expected {
        let ty = self.expr(place, None);
        let because = match self.body.exprs[place].kind {
            ExprKind::Local(local) => Because::Variable(self.body.locals[local].name.span),
            _ => Because::Always,
        };
        Expected { ty, because }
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
    fn operands(&mut self, op: BinaryOp, left: ExprId, right: ExprId) -> TypeId {
        let first = self.expr(left, None);
        let fits = self.operand(op.symbol(), Needs::of(op), first, left);
        if op.is_shift() {
            // The amount can have any integer type.
            let amount = self.expr(right, None);
            let fits = self.operand(op.symbol(), Needs::Integer, amount, right) && fits;
            return if fits { first } else { TypeId::ERROR };
        }
        if !fits || first == TypeId::NEVER {
            let second = self.expr(right, None);
            return if fits { second } else { TypeId::ERROR };
        }
        match self.expr(right, Some(Expected { ty: first, because: Because::SameAs(left) })) {
            TypeId::ERROR => TypeId::ERROR,
            _ => first,
        }
    }

    /// Checks that an operator works on a type, now or once the type is known.
    fn operand(&mut self, op: &'static str, needs: Needs, ty: TypeId, operand: ExprId) -> bool {
        match self.infer.look(ty) {
            Look::Known(known) if needs.accept(known) => true,
            Look::Known(_) => {
                let ty = self.infer.shallow(ty);
                self.wrong_operand(op, needs, ty, operand);
                false
            }
            Look::Open(..) => {
                self.later.push(Later::Operator { op, needs, ty, operand });
                true
            }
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
        let takes_target = match kinds {
            (ExprKind::Int { .. }, Look::Open(Kind::Int), Type::Int(to)) => to.signed() || !is_negated,
            (ExprKind::Float { .. }, Look::Open(Kind::Float), Type::Float(_)) => true,
            // Anything else keeps its own type. Taking the new one would change how it is calculated, and the
            // types of the variables in it.
            _ => false,
        };
        if takes_target {
            self.infer.unify(from, to);
        }
        self.later.push(Later::Cast { value, from, to });
        to
    }

    fn call(&mut self, id: ExprId, callee: ExprId, args: &[ExprId]) -> TypeId {
        let ExprKind::Fn(function) = self.body.exprs[callee].kind else {
            let ty = self.expr(callee, None);
            for &arg in args {
                self.expr(arg, None);
            }
            if !matches!(self.infer.look(ty), Look::Known(Type::Error | Type::Never)) {
                self.not_a_function(callee, ty);
            }
            return TypeId::ERROR;
        };
        let signature = &self.signatures[function];
        let called = &self.program.fns[function];
        let count_fits = args.len() == signature.params.len();
        for (index, &arg) in args.iter().enumerate() {
            let expected = count_fits.then(|| Expected {
                ty: signature.params[index],
                because: Because::Declared(called.params[index].1.span),
            });
            self.expr(arg, expected);
        }
        // The parser puts an error at the end if it couldn't read all arguments.
        let is_broken = args.last().is_some_and(|&arg| matches!(self.body.exprs[arg].kind, ExprKind::Error));
        if !count_fits && !is_broken {
            self.wrong_argument_count(id, function, args.len());
        }
        signature.ret
    }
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
