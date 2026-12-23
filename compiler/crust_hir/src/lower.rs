//! Turns the syntax tree into HIR.

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_expand::Expanded;
use crust_resolve::{PrimitiveType, Resolution, Resolutions, functions, primitive};
use crust_source::{IdVec, Interner, Span, Symbol};
use crust_syntax::ast::{self, FnItem, NodeId, Stmt, TypeExpr};
use rustc_hash::FxHashMap;

use crate::hir::*;

/// Lowers every function of a file.
pub fn lower(
    expanded: &Expanded,
    resolutions: &Resolutions,
    names: &Interner,
    out: &mut Diagnostics,
) -> Program {
    let (mut fns, mut types) = (IdVec::new(), IdVec::new());
    for (function, is_extern) in functions(&expanded.file) {
        let lowerer = Lowerer {
            resolutions,
            names,
            out,
            types: &mut types,
            locals: IdVec::new(),
            exprs: IdVec::new(),
            local_ids: FxHashMap::default(),
            in_loop: false,
        };
        fns.push(lowerer.function(function, is_extern));
    }
    Program { fns, types, main: resolutions.main }
}

/// Lowers one function.
struct Lowerer<'a> {
    resolutions: &'a Resolutions,
    names: &'a Interner,
    out: &'a mut Diagnostics,
    types: &'a mut IdVec<TypeRefId, TypeRef>,
    locals: IdVec<LocalId, Local>,
    exprs: IdVec<ExprId, Expr>,
    /// The local that each `let` and parameter became.
    local_ids: FxHashMap<NodeId, LocalId>,
    in_loop: bool,
}

impl Lowerer<'_> {
    fn function(mut self, function: &FnItem, is_extern: bool) -> Function {
        let mut params = Vec::with_capacity(function.params.len());
        for param in &function.params {
            let ty = self.ty(&param.ty);
            params.push((param.name, ty));
            self.local(param.id, Local { name: param.name, mutable: false, ty: Some(ty) });
        }
        let ret = function.ret.as_ref().map(|ty| self.ty(ty));
        let root = function.body.as_ref().map(|body| self.block(body));
        let body = root.map(|root| Body { locals: self.locals, exprs: self.exprs, root });
        Function { name: function.name, is_extern, params, ret, body, span: function.span }
    }

    fn push(&mut self, kind: ExprKind, span: Span) -> ExprId {
        self.exprs.push(Expr { kind, span })
    }

    fn local(&mut self, node: NodeId, local: Local) -> LocalId {
        let id = self.locals.push(local);
        self.local_ids.insert(node, id);
        id
    }

    fn ty(&mut self, ty: &TypeExpr) -> TypeRefId {
        let kind = match ty {
            // An unknown type was reported when names were resolved.
            TypeExpr::Name(name) => {
                primitive(self.names.get(name.name)).map_or(TypeRefKind::Error, TypeRefKind::Primitive)
            }
            TypeExpr::Unit(_) => TypeRefKind::Unit,
            TypeExpr::Pointer { mutable, to, .. } => {
                TypeRefKind::Pointer { mutable: *mutable, to: self.ty(to) }
            }
            TypeExpr::Error(_) => TypeRefKind::Error,
        };
        self.types.push(TypeRef { kind, span: ty.span() })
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
            Stmt::Let { id, mutable, name, ty, init, span } => {
                // The value comes first, because it can't see the new variable.
                let init = init.as_ref().map(|init| self.expr(init));
                let ty = ty.as_ref().map(|ty| self.ty(ty));
                let local = self.local(*id, Local { name: *name, mutable: *mutable, ty });
                self.push(ExprKind::Let { local, init }, *span)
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
            ast::ExprKind::Name(_) => self.name(expr.id),
            ast::ExprKind::Call { callee, args } => ExprKind::Call {
                callee: self.expr(callee),
                args: args.iter().map(|arg| self.expr(arg)).collect(),
            },
            ast::ExprKind::Unary { op, operand } => ExprKind::Unary { op: *op, operand: self.expr(operand) },
            ast::ExprKind::AddressOf(place) => ExprKind::AddressOf(self.expr(place)),
            ast::ExprKind::Deref(pointer) => ExprKind::Deref(self.expr(pointer)),
            ast::ExprKind::Index { base, index } => {
                ExprKind::Index { base: self.expr(base), index: self.expr(index) }
            }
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
            ast::ExprKind::Cast { value, ty } => ExprKind::Cast { value: self.expr(value), ty: self.ty(ty) },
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
            ast::ExprKind::While { cond, body } => self.while_loop(cond, body, expr.span),
            ast::ExprKind::Block(block) => return self.block(block),
            ast::ExprKind::Return(value) => ExprKind::Return(value.as_ref().map(|value| self.expr(value))),
            ast::ExprKind::Break => self.only_in_loop(ExprKind::Break, "break", expr.span),
            ast::ExprKind::Continue => self.only_in_loop(ExprKind::Continue, "continue", expr.span),
            ast::ExprKind::Error => ExprKind::Error,
        };
        self.push(kind, expr.span)
    }

    fn name(&self, node: NodeId) -> ExprKind {
        match self.resolutions.names[&node] {
            Resolution::Local(local) => ExprKind::Local(self.local_ids[&local]),
            Resolution::Fn(id) => ExprKind::Fn(id),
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
        if matches!(place.kind, Name(_) | Deref(_) | Index { .. } | Error) {
            let place = self.expr(place);
            if !matches!(self.exprs[place].kind, ExprKind::Fn(_)) {
                return place;
            }
            self.exprs[place].kind = ExprKind::Error;
            id = Some(place);
        }
        self.out.push(
            Diagnostic::error(Code::E0100, place.span, "this can't be assigned to")
                .help("only variables and what pointers point to can change"),
        );
        id.unwrap_or_else(|| self.push(ExprKind::Error, place.span))
    }

    /// `while cond { … }` becomes `loop { if cond { … } else { break; } }`.
    fn while_loop(&mut self, cond: &ast::Expr, body: &ast::Block, span: Span) -> ExprKind {
        let in_loop = std::mem::replace(&mut self.in_loop, false);
        let cond = self.expr(cond);
        self.in_loop = true;
        let then = self.block(body);
        self.in_loop = in_loop;

        let leave = self.push(ExprKind::Break, span);
        let otherwise = Some(self.push(ExprKind::Block { stmts: vec![leave], tail: None }, span));
        let step = self.push(ExprKind::If { cond, then, otherwise }, span);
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
