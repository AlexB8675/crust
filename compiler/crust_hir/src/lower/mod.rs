//! Turns the syntax tree into HIR.

mod arrays;
mod construct;
mod loops;
mod merge;
mod patterns;
mod types;

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_resolve::{
    AdtId, Container, Findings, ModuleId, ModuleTree, PrimitiveType, Resolution, Resolutions, Suggester,
    functions, primitive,
};
use crust_source::{Id, IdVec, Ident, Interner, Span, Symbol, parallel};
use crust_syntax::ast::{self, File, FnItem, GlobalItem, NodeId, Receiver, ReceiverKind, Stmt, TypeExpr};
use rustc_hash::FxHashMap;

use crate::hir::*;
use loops::{LoopScope, LoopWord};
use merge::{Lowered, Merger};
use patterns::if_let;
use types::{Adts, TypeLowerer};

/// Lowers everything that the modules in `tree` define. `files` has the file of each, unless that couldn't be read.
pub fn lower(
    tree: &ModuleTree,
    files: &IdVec<ModuleId, Option<File>>,
    resolutions: &Resolutions,
    names: &Interner,
    out: &mut Diagnostics,
) -> Program {
    let adts = Adts::lower(files, resolutions, names);
    let modules = || files.iter_enumerated().filter_map(|(module, file)| Some((module, file.as_ref()?)));
    let fns: Vec<_> = modules()
        .flat_map(|(module, file)| functions(file).map(move |(item, container)| (module, item, container)))
        .collect();
    let consts: Vec<_> = modules()
        .flat_map(|(module, file)| crust_resolve::consts(file).map(move |item| (module, item)))
        .collect();
    let statics: Vec<_> = modules()
        .flat_map(|(module, file)| crust_resolve::statics(file).map(move |item| (module, item)))
        .collect();

    let shared = Shared { tree, resolutions, names, adts: &adts };
    let suggester = &mut Suggester::default();
    let mut merger = Merger { refs: Vec::new(), lengths: adts.lengths.clone(), adts: &adts };
    let weight = |(_, item, _): &(ModuleId, &FnItem, Container)| item.span.length();
    let work = |(module, item, container)| shared.lower(module, |lowerer| lowerer.function(item, container));
    let fns = Findings::map(fns, weight, work, suggester, out);
    let fns: Vec<_> = fns.into_iter().map(|lowered| merger.take_in(lowered)).collect();
    let fns = parallel::map(
        fns,
        |(function, _)| function.span.length(),
        |(mut function, shift)| {
            shift.function(&mut function);
            function
        },
    );
    let consts = shared.globals(consts, &mut merger, suggester, out);
    let statics = shared.globals(statics, &mut merger, suggester, out);
    // There can be lengths inside of lengths, so that these get more.
    let mut lengths = IdVec::new();
    while let Some(&(module, length)) = merger.lengths.get(lengths.len()) {
        let (lowered, findings) = shared.lower(module, |lowerer| lowerer.value(length));
        findings.report(suggester, out);
        let (mut body, shift) = merger.take_in(lowered);
        shift.body(&mut body);
        lengths.push(body);
    }

    let types = merger.refs;
    let types = adts.refs.into_iter().chain(types).collect();
    let (modules, fns, main) = (tree.clone(), fns.into_iter().collect(), resolutions.main);
    let (adt_names, lost) = (resolutions.adt_names.clone(), resolutions.lost.clone());
    Program { modules, fns, adts: adts.all, consts, statics, lengths, types, main, adt_names, lost }
}

/// What lowering each function and each constant needs. Nothing in it changes, so that they don't depend on each other.
struct Shared<'p> {
    tree: &'p ModuleTree,
    resolutions: &'p Resolutions,
    names: &'p Interner,
    adts: &'p Adts<'p>,
}

impl<'p> Shared<'p> {
    fn lower<T>(
        &self,
        module: ModuleId,
        work: impl FnOnce(Lowerer<'_, 'p>) -> T,
    ) -> (Lowered<'p, T>, Findings<'p>) {
        let mut out = Findings::default();
        let first = (self.adts.refs.len(), self.adts.lengths.len());
        let mut types = TypeLowerer::new(self.resolutions, self.names, module, first);
        let item = work(Lowerer {
            tree: self.tree,
            names: self.names,
            out: &mut out,
            types: &mut types,
            adts: self.adts,
            locals: IdVec::new(),
            exprs: IdVec::new(),
            local_ids: FxHashMap::default(),
            loops: Vec::new(),
            loop_count: 0,
            needs_label: false,
            has_foreign_variable: false,
        });
        (Lowered { item, refs: types.refs, lengths: types.lengths }, out)
    }

    /// Lowers constants or global variables, one after the other. There are few, compared to functions.
    fn globals<I: Id>(
        &self,
        items: Vec<(ModuleId, &'p GlobalItem)>,
        merger: &mut Merger<'_, 'p>,
        suggester: &mut Suggester,
        out: &mut Diagnostics,
    ) -> IdVec<I, Global> {
        let lower = |(module, item)| {
            let (lowered, findings) = self.lower(module, |lowerer| lowerer.global(item));
            findings.report(suggester, out);
            let (mut global, shift) = merger.take_in(lowered);
            shift.global(&mut global);
            global
        };
        items.into_iter().map(lower).collect()
    }
}

/// Lowers one function, or the value of a constant.
struct Lowerer<'a, 'p> {
    tree: &'p ModuleTree,
    names: &'p Interner,
    out: &'a mut Findings<'p>,
    types: &'a mut TypeLowerer<'p>,
    adts: &'p Adts<'p>,
    locals: IdVec<LocalId, Local>,
    exprs: IdVec<ExprId, Expr>,
    /// The local that each parameter and each variable in a pattern became.
    local_ids: FxHashMap<NodeId, LocalId>,
    /// The loops around the current expression, from the outside in.
    loops: Vec<LoopScope>,
    /// How many loops there were so far.
    loop_count: usize,
    /// Whether this is the condition of a `while`. A `break` without a label could belong to it or to the loop around it.
    needs_label: bool,
    /// Whether the length of an array has used a variable of the function around it. This is reported once.
    has_foreign_variable: bool,
}

impl<'p> Lowerer<'_, 'p> {
    fn function(mut self, function: &'p FnItem, container: Container<'p>) -> Function {
        let owner = match container {
            Container::Impl(block) => match block.ty {
                TypeExpr::Name { id, .. } if let Some(Resolution::Adt(adt)) = self.types.resolution(id) => {
                    Some(adt)
                }
                _ => None,
            },
            Container::File | Container::Extern => None,
        };
        let mut params = Vec::with_capacity(function.params.len() + 1);
        if let Some(receiver) = function.receiver {
            let name = Ident { name: Symbol::SELF_VALUE, span: receiver.span };
            let ty = self.receiver_type(receiver, owner);
            params.push(Param { name, ty, restrict: receiver.restrict });
            self.local(receiver.id, Local { name, mutable: false });
        }
        for param in &function.params {
            let ty = self.types.ty(&param.ty);
            params.push(Param { name: param.name, ty, restrict: param.restrict });
            self.local(param.id, Local { name: param.name, mutable: false });
        }
        let ret = function.ret.as_ref().map(|ty| self.types.ty(ty));
        let root = function.body.as_ref().map(|body| self.block(body));
        let module = self.types.module;
        let body = root.map(|root| Body { module, locals: self.locals, exprs: self.exprs, root });
        Function {
            name: function.name,
            module,
            is_pub: function.is_pub,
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

    fn global(self, item: &'p GlobalItem) -> Global {
        let ty = self.types.ty(&item.ty);
        Global { name: item.name, mutable: item.mutable, ty, body: self.value(&item.value) }
    }

    /// Lowers the value of a constant, or the length of an array.
    fn value(mut self, value: &'p ast::Expr) -> Body {
        let root = self.expr(value);
        Body { module: self.types.module, locals: self.locals, exprs: self.exprs, root }
    }

    /// The type of `self`, `*self` or `*const self`.
    fn receiver_type(&mut self, receiver: Receiver, owner: Option<AdtId>) -> TypeRefId {
        let span = receiver.span;
        let kind = owner.map_or(TypeRefKind::Error, TypeRefKind::Adt);
        let ty = self.types.push(TypeRef { kind, span });
        match receiver.kind {
            ReceiverKind::Value => ty,
            ReceiverKind::Pointer { mutable } => {
                self.types.push(TypeRef { kind: TypeRefKind::Pointer { mutable, to: ty }, span })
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

    fn block(&mut self, block: &'p ast::Block) -> ExprId {
        let stmts = block.stmts.iter().map(|stmt| self.stmt(stmt)).collect();
        let tail = block.tail.as_ref().map(|tail| self.expr(tail));
        self.push(ExprKind::Block { stmts, tail }, block.span)
    }

    fn stmt(&mut self, stmt: &'p Stmt) -> ExprId {
        match stmt {
            Stmt::Expr(expr) => self.expr(expr),
            Stmt::Let { pattern, ty, init, span } => {
                // The value comes first, because it can't see the new variables.
                let init = init.as_ref().map(|init| self.expr(init));
                let ty = ty.as_ref().map(|ty| self.types.ty(ty));
                let mut pattern = self.pattern(pattern);
                if init.is_none() {
                    self.check_is_variable(&mut pattern);
                }
                self.push(ExprKind::Let { pattern, ty, init }, *span)
            }
        }
    }

    fn expr(&mut self, expr: &'p ast::Expr) -> ExprId {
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
                ExprKind::Repeat { value: self.expr(value), len: self.types.length(len) }
            }
            ast::ExprKind::Range { from, to, .. } => {
                self.misplaced_range([from, to].into_iter().flatten().map(|end| &**end), expr.span)
            }
            ast::ExprKind::StructLiteral { path, fields } => {
                let variant = self.variant(expr.id, path, "value");
                self.struct_literal(variant, path, fields, expr.span)
            }
            ast::ExprKind::Call { callee, args } => match &callee.kind {
                ast::ExprKind::Path(path) if let Some(variant) = self.known_variant(callee.id) => {
                    self.tuple_struct(variant, path, args)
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
            ast::ExprKind::Loop { label, body } => {
                let (scope, body) = self.enter_loop(*label, LoopWord::Loop, |lowerer| lowerer.block(body));
                ExprKind::Loop { id: scope.id, source: LoopSource::Loop, body }
            }
            ast::ExprKind::While { label, cond, body } => {
                let (scope, (cond, then)) = self.enter_loop(*label, LoopWord::While, |lowerer| {
                    (lowerer.loop_condition(cond), lowerer.block(body))
                });
                self.while_loop(scope, expr.span, |leave| ExprKind::If { cond, then, otherwise: Some(leave) })
            }
            ast::ExprKind::WhileLet { label, pattern, value, body } => {
                let (scope, (value, pattern, then)) = self.enter_loop(*label, LoopWord::While, |lowerer| {
                    (lowerer.loop_condition(value), lowerer.pattern(pattern), lowerer.block(body))
                });
                self.while_loop(scope, expr.span, |leave| if_let(value, pattern, then, Some(leave)))
            }
            ast::ExprKind::For { label, pattern, values, body } => {
                let values = self.for_values(values);
                let (scope, (pattern, body)) = self.enter_loop(*label, LoopWord::For, |lowerer| {
                    (lowerer.pattern(pattern), lowerer.block(body))
                });
                let kind = ExprKind::For { id: scope.id, pattern, values, body };
                self.without_value(scope, kind, expr.span)
            }
            ast::ExprKind::Block(block) => return self.block(block),
            ast::ExprKind::Return(value) => ExprKind::Return(value.as_ref().map(|value| self.expr(value))),
            ast::ExprKind::Break { label, value } => self.break_loop(*label, value.as_deref(), expr.span),
            ast::ExprKind::Continue { label } => match self.find_loop(*label, "continue", expr.span) {
                Some(scope) => ExprKind::Continue { target: scope.id },
                None => ExprKind::Error,
            },
            ast::ExprKind::Panic(text) => ExprKind::Panic(*text),
            ast::ExprKind::Error => ExprKind::Error,
        };
        self.push(kind, expr.span)
    }

    fn exprs(&mut self, exprs: &'p [ast::Expr]) -> Vec<ExprId> {
        exprs.iter().map(|expr| self.expr(expr)).collect()
    }

    fn path(&mut self, node: NodeId, path: &'p ast::Path, span: Span) -> ExprKind {
        if let Some(variant) = self.known_variant(node) {
            return self.variant_alone(variant, path, span);
        }
        let member = |ty| ExprKind::TypeMember { ty, name: path.name };
        let Some(resolution) = self.types.resolution(node) else {
            return member(self.types.primitive(*path.prefix.last().expect("a type alone isn't a value")));
        };
        match resolution {
            Resolution::Member(adt) => {
                let first = path.prefix.first().expect("a member is in a type");
                let last = path.prefix.last().expect("a member is in a type");
                member(self.types.adt(adt, first.span.to(last.span)))
            }
            Resolution::Local(local) => match self.local_ids.get(&local) {
                Some(local) => ExprKind::Local(*local),
                None => {
                    if !std::mem::replace(&mut self.has_foreign_variable, true) {
                        self.variable_as_constant(path.name);
                    }
                    ExprKind::Error
                }
            },
            Resolution::Const(id) => ExprKind::Const(id),
            Resolution::Static(id) => ExprKind::Static(id),
            Resolution::Fn(id) => ExprKind::Fn(id),
            Resolution::Adt(id) => {
                self.enum_alone(id, path, "value");
                ExprKind::Error
            }
            Resolution::Variant(..) | Resolution::Module(_) => unreachable!("it can't get here"),
            Resolution::Error => ExprKind::Error,
        }
    }

    /// Lowers what stands after `else`. An `else if` gets a block around it, so branches are always blocks.
    fn else_branch(&mut self, otherwise: &'p ast::Expr) -> ExprId {
        let branch = self.expr(otherwise);
        if matches!(otherwise.kind, ast::ExprKind::Block(_)) {
            return branch;
        }
        self.push(ExprKind::Block { stmts: Vec::new(), tail: Some(branch) }, otherwise.span)
    }

    /// Lowers the left side of an assignment.
    fn place(&mut self, place: &'p ast::Expr) -> ExprId {
        use ast::ExprKind::*;
        let mut id = None;
        let mut help = "only variables and what pointers point to can change";
        if matches!(place.kind, Path(_) | Deref(_) | Index { .. } | Field { .. } | Error) {
            let place = self.expr(place);
            if self.exprs[place].kind.is_place() {
                return place;
            }
            // Only names get here, and nothing is inside them.
            let kind = std::mem::replace(&mut self.exprs[place].kind, ExprKind::Error);
            if matches!(kind, ExprKind::Const(_)) {
                help = "a constant can't change; write `static mut` for a global variable";
            }
            id = Some(place);
        }
        self.out.push(Diagnostic::error(Code::E0100, place.span, "this can't be assigned to").help(help));
        id.unwrap_or_else(|| self.push(ExprKind::Error, place.span))
    }
}
