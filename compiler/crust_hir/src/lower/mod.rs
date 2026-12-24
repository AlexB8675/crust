//! Turns the syntax tree into HIR.

mod arrays;
mod construct;
mod patterns;
mod types;

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_expand::Expanded;
use crust_resolve::{
    AdtId, Container, PrimitiveType, Resolution, Resolutions, Suggester, functions, primitive,
};
use crust_source::{IdVec, Ident, Interner, Span, Symbol};
use crust_syntax::ast::{self, FnItem, NodeId, Receiver, ReceiverKind, Stmt, TypeExpr};
use rustc_hash::FxHashMap;

use crate::hir::*;
use patterns::if_let;
use types::{Adts, TypeLowerer};

/// Lowers every type and function of a file.
pub fn lower(
    expanded: &Expanded,
    resolutions: &Resolutions,
    names: &Interner,
    out: &mut Diagnostics,
) -> Program {
    let mut types = TypeLowerer { resolutions, names, refs: IdVec::new(), errors: Vec::new() };
    let adts = Adts::lower(&expanded.file, &mut types);
    let mut suggester = Suggester::default();
    let mut fns = IdVec::new();
    for (function, container) in functions(&expanded.file) {
        let lowerer = Lowerer {
            resolutions,
            names,
            out,
            types: &mut types,
            adts: &adts,
            suggester: &mut suggester,
            locals: IdVec::new(),
            exprs: IdVec::new(),
            local_ids: FxHashMap::default(),
            in_loop: false,
        };
        fns.push(lowerer.function(function, container));
    }
    types.errors.drain(..).for_each(|error| out.push(error));
    Program { fns, adts: adts.all, types: types.refs, main: resolutions.main }
}

/// Lowers one function.
struct Lowerer<'a, 'p> {
    resolutions: &'a Resolutions,
    names: &'a Interner,
    out: &'a mut Diagnostics,
    types: &'a mut TypeLowerer<'p>,
    adts: &'a Adts,
    suggester: &'a mut Suggester,
    locals: IdVec<LocalId, Local>,
    exprs: IdVec<ExprId, Expr>,
    /// The local that each parameter and each variable in a pattern became.
    local_ids: FxHashMap<NodeId, LocalId>,
    in_loop: bool,
}

impl Lowerer<'_, '_> {
    fn function(mut self, function: &FnItem, container: Container) -> Function {
        let owner = match container {
            Container::Impl(block) => match block.ty {
                TypeExpr::Name { id, .. } => self.types.adt(id),
                _ => None,
            },
            Container::File | Container::Extern => None,
        };
        let mut params = Vec::with_capacity(function.params.len() + 1);
        if let Some(receiver) = function.receiver {
            let name = Ident { name: Symbol::SELF_VALUE, span: receiver.span };
            params.push((name, self.receiver_type(receiver, owner)));
            self.local(receiver.id, Local { name, mutable: false });
        }
        for param in &function.params {
            params.push((param.name, self.types.ty(&param.ty)));
            self.local(param.id, Local { name: param.name, mutable: false });
        }
        let ret = function.ret.as_ref().map(|ty| self.types.ty(ty));
        let root = function.body.as_ref().map(|body| self.block(body));
        let body = root.map(|root| Body { locals: self.locals, exprs: self.exprs, root });
        Function {
            name: function.name,
            owner,
            is_extern: matches!(container, Container::Extern),
            has_receiver: function.receiver.is_some(),
            is_broken: function.signature_is_broken,
            params,
            ret,
            body,
            span: function.span,
        }
    }

    /// The type of `self`, `*self` or `*const self`.
    fn receiver_type(&mut self, receiver: Receiver, owner: Option<AdtId>) -> TypeRefId {
        let span = receiver.span;
        let kind = owner.map_or(TypeRefKind::Error, TypeRefKind::Adt);
        let ty = self.types.refs.push(TypeRef { kind, span });
        match receiver.kind {
            ReceiverKind::Value => ty,
            ReceiverKind::Pointer { mutable } => {
                self.types.refs.push(TypeRef { kind: TypeRefKind::Pointer { mutable, to: ty }, span })
            }
        }
    }

    fn push(&mut self, kind: ExprKind, span: Span) -> ExprId {
        self.exprs.push(Expr { kind, span })
    }

    fn local(&mut self, node: NodeId, local: Local) -> LocalId {
        let id = self.locals.push(local);
        self.local_ids.insert(node, id);
        id
    }

    fn suffix(&self, suffix: Option<Symbol>) -> Option<PrimitiveType> {
        suffix.and_then(|suffix| primitive(self.names.get(suffix)))
    }

    fn block(&mut self, block: &ast::Block) -> ExprId {
        let stmts = block.stmts.iter().map(|stmt| self.stmt(stmt)).collect();
        let tail = block.tail.as_ref().map(|tail| self.expr(tail));
        self.push(ExprKind::Block { stmts, tail }, block.span)
    }

    fn stmt(&mut self, stmt: &Stmt) -> ExprId {
        match stmt {
            Stmt::Expr(expr) => self.expr(expr),
            Stmt::Let { pattern, ty, init, span } => {
                // The value comes first, because it can't see the new variables.
                let init = init.as_ref().map(|init| self.expr(init));
                let ty = ty.as_ref().map(|ty| self.types.ty(ty));
                let mut pattern = self.pattern(pattern);
                if init.is_none() && matches!(pattern.kind, PatternKind::Adt { .. }) {
                    self.let_without_value(pattern.span);
                    pattern.kind = PatternKind::Error(Vec::new());
                }
                self.push(ExprKind::Let { pattern, ty, init }, *span)
            }
        }
    }

    fn expr(&mut self, expr: &ast::Expr) -> ExprId {
        let kind = match &expr.kind {
            ast::ExprKind::Int { value, suffix } => match self.suffix(*suffix) {
                Some(ty) if ty.is_float() => {
                    ExprKind::Float { value: FloatValue::parse(&value.to_string()), suffix: Some(ty) }
                }
                suffix => ExprKind::Int { value: *value, suffix },
            },
            ast::ExprKind::Float { text, suffix } => ExprKind::Float {
                value: FloatValue::parse(self.names.get(*text)),
                suffix: self.suffix(*suffix),
            },
            ast::ExprKind::Bool(value) => ExprKind::Bool(*value),
            ast::ExprKind::Char(value) => ExprKind::Char(*value),
            ast::ExprKind::Str(text) => ExprKind::Str(*text),
            ast::ExprKind::CStr(text) => ExprKind::CStr(*text),
            ast::ExprKind::Path(path) => self.path(expr.id, path, expr.span),
            ast::ExprKind::Tuple(values) => ExprKind::Tuple(self.exprs(values)),
            ast::ExprKind::Array(values) => ExprKind::Array(self.exprs(values)),
            ast::ExprKind::Repeat { value, len } => {
                let value = self.expr(value);
                match self.types.length(len) {
                    Some(len) => ExprKind::Repeat { value, len },
                    None => self.broken(vec![value], expr.span),
                }
            }
            ast::ExprKind::Range { from, to, .. } => {
                self.misplaced_range([from, to].into_iter().flatten().map(|end| &**end), expr.span)
            }
            ast::ExprKind::StructLiteral { path, fields } => {
                let variant = self.variant(expr.id, path, "value");
                self.struct_literal(variant, path.name.span, fields, expr.span)
            }
            ast::ExprKind::Call { callee, args } => match &callee.kind {
                ast::ExprKind::Path(path) if let Some(variant) = self.known_variant(callee.id, path) => {
                    self.tuple_struct(variant, callee, args)
                }
                _ => ExprKind::Call { callee: self.expr(callee), args: self.exprs(args) },
            },
            ast::ExprKind::Field { base, name } => ExprKind::Field { base: self.expr(base), name: *name },
            ast::ExprKind::MethodCall { base, name, args } => {
                ExprKind::MethodCall { base: self.expr(base), name: *name, args: self.exprs(args) }
            }
            ast::ExprKind::Unary { op, operand } => ExprKind::Unary { op: *op, operand: self.expr(operand) },
            ast::ExprKind::AddressOf(place) => match &place.kind {
                ast::ExprKind::Index { base, index }
                    if let ast::ExprKind::Range { from, to, inclusive } = &index.kind =>
                {
                    self.slice(base, from.as_deref(), to.as_deref(), *inclusive, index.span)
                }
                _ => ExprKind::AddressOf(self.expr(place)),
            },
            ast::ExprKind::Deref(pointer) => ExprKind::Deref(self.expr(pointer)),
            ast::ExprKind::Index { base, index } => match &index.kind {
                ast::ExprKind::Range { from, to, .. } => {
                    let parts = [Some(base), from.as_ref(), to.as_ref()];
                    let parts = parts.into_iter().flatten().map(|part| &**part);
                    let broken = self.misplaced_range(parts, index.span);
                    // It could be the left side of an assignment, so it must look like a place.
                    let index = self.push(ExprKind::Error, index.span);
                    ExprKind::Index { base: self.push(broken, expr.span), index }
                }
                _ => ExprKind::Index { base: self.expr(base), index: self.expr(index) },
            },
            ast::ExprKind::Binary { op, left, right } => {
                ExprKind::Binary { op: *op, left: self.expr(left), right: self.expr(right) }
            }
            ast::ExprKind::And(left, right) => {
                let (cond, then) = (self.expr(left), self.expr(right));
                let otherwise = Some(self.push(ExprKind::Bool(false), expr.span));
                ExprKind::If { cond, then, otherwise }
            }
            ast::ExprKind::Or(left, right) => {
                let cond = self.expr(left);
                let then = self.push(ExprKind::Bool(true), expr.span);
                ExprKind::If { cond, then, otherwise: Some(self.expr(right)) }
            }
            ast::ExprKind::Cast { value, ty } => {
                ExprKind::Cast { value: self.expr(value), ty: self.types.ty(ty) }
            }
            ast::ExprKind::Assign { place, value } => {
                ExprKind::Assign { place: self.place(place), value: self.expr(value) }
            }
            ast::ExprKind::AssignOp { op, place, value } => {
                ExprKind::AssignOp { op: *op, place: self.place(place), value: self.expr(value) }
            }
            ast::ExprKind::If { cond, then, otherwise } => {
                let (cond, then) = (self.expr(cond), self.block(then));
                let otherwise = otherwise.as_ref().map(|otherwise| self.else_branch(otherwise));
                ExprKind::If { cond, then, otherwise }
            }
            ast::ExprKind::IfLet { pattern, value, then, otherwise } => {
                let value = self.expr(value);
                let (pattern, then) = (self.pattern(pattern), self.block(then));
                let otherwise = otherwise.as_ref().map(|otherwise| self.else_branch(otherwise));
                if_let(value, pattern, then, otherwise)
            }
            ast::ExprKind::Match { value, arms } => {
                let value = self.expr(value);
                let arms = arms.iter().map(|arm| Arm {
                    pattern: self.pattern(&arm.pattern),
                    guard: arm.guard.as_ref().map(|guard| self.expr(guard)),
                    body: self.expr(&arm.body),
                });
                ExprKind::Match { value, arms: arms.collect(), source: MatchSource::Match }
            }
            ast::ExprKind::While { cond, body } => {
                let (cond, then) = self.loop_parts(cond, |lowerer| lowerer.block(body));
                self.while_loop(expr.span, |leave| ExprKind::If { cond, then, otherwise: Some(leave) })
            }
            ast::ExprKind::WhileLet { pattern, value, body } => {
                let (value, (pattern, then)) =
                    self.loop_parts(value, |lowerer| (lowerer.pattern(pattern), lowerer.block(body)));
                self.while_loop(expr.span, |leave| if_let(value, pattern, then, Some(leave)))
            }
            ast::ExprKind::Block(block) => return self.block(block),
            ast::ExprKind::Return(value) => ExprKind::Return(value.as_ref().map(|value| self.expr(value))),
            ast::ExprKind::Break => self.only_in_loop(ExprKind::Break, "break", expr.span),
            ast::ExprKind::Continue => self.only_in_loop(ExprKind::Continue, "continue", expr.span),
            ast::ExprKind::Panic(text) => ExprKind::Panic(*text),
            ast::ExprKind::Error => ExprKind::Error,
        };
        self.push(kind, expr.span)
    }

    fn exprs(&mut self, exprs: &[ast::Expr]) -> Vec<ExprId> {
        exprs.iter().map(|expr| self.expr(expr)).collect()
    }

    fn path(&mut self, node: NodeId, path: &ast::Path, span: Span) -> ExprKind {
        if let Some(variant) = self.known_variant(node, path) {
            return self.variant_alone(variant, span);
        }
        match path.prefix[..] {
            [] => {}
            [ty] => return ExprKind::TypeMember { ty: self.types.named(node, ty), name: path.name },
            // No type has another type in it, which was reported when names were resolved.
            _ => return ExprKind::Error,
        }
        match self.resolutions.names[&node] {
            Resolution::Local(local) => ExprKind::Local(self.local_ids[&local]),
            Resolution::Fn(id) => ExprKind::Fn(id),
            Resolution::Adt(id) => {
                self.enum_alone(id, "value", span);
                ExprKind::Error
            }
            Resolution::Error => ExprKind::Error,
        }
    }

    /// Lowers what stands after `else`. An `else if` gets a block around it, so branches are always blocks.
    fn else_branch(&mut self, otherwise: &ast::Expr) -> ExprId {
        let branch = self.expr(otherwise);
        if matches!(otherwise.kind, ast::ExprKind::Block(_)) {
            return branch;
        }
        self.push(ExprKind::Block { stmts: Vec::new(), tail: Some(branch) }, otherwise.span)
    }

    /// Lowers the left side of an assignment.
    fn place(&mut self, place: &ast::Expr) -> ExprId {
        use ast::ExprKind::*;
        let mut id = None;
        if matches!(place.kind, Path(_) | Deref(_) | Index { .. } | Field { .. } | Error) {
            let place = self.expr(place);
            if self.exprs[place].kind.is_place() {
                return place;
            }
            // Only names get here, and nothing is inside them.
            self.exprs[place].kind = ExprKind::Error;
            id = Some(place);
        }
        self.out.push(
            Diagnostic::error(Code::E0100, place.span, "this can't be assigned to")
                .help("only variables and what pointers point to can change"),
        );
        id.unwrap_or_else(|| self.push(ExprKind::Error, place.span))
    }

    /// Lowers the condition of a `while`, which isn't in the loop yet, and then what `body` does, which is.
    fn loop_parts<T>(&mut self, cond: &ast::Expr, body: impl FnOnce(&mut Self) -> T) -> (ExprId, T) {
        let in_loop = std::mem::replace(&mut self.in_loop, false);
        let cond = self.expr(cond);
        self.in_loop = true;
        let body = body(self);
        self.in_loop = in_loop;
        (cond, body)
    }

    /// `while cond { … }` becomes `loop { if cond { … } else { break; } }`. `step` makes the `if` from the block that
    /// leaves the loop.
    fn while_loop(&mut self, span: Span, step: impl FnOnce(ExprId) -> ExprKind) -> ExprKind {
        let leave = self.push(ExprKind::Break, span);
        let leave = self.push(ExprKind::Block { stmts: vec![leave], tail: None }, span);
        let step = self.push(step(leave), span);
        ExprKind::Loop { body: self.push(ExprKind::Block { stmts: Vec::new(), tail: Some(step) }, span) }
    }

    fn only_in_loop(&mut self, kind: ExprKind, word: &str, span: Span) -> ExprKind {
        if self.in_loop {
            return kind;
        }
        let message = format!("`{word}` can only be used inside the body of a loop");
        self.out.push(Diagnostic::error(Code::E0203, span, message));
        ExprKind::Error
    }
}
