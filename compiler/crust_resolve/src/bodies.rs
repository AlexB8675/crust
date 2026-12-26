//! Resolves the names in the types and bodies of one module.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Span, Symbol};
use crust_syntax::ast::{Block, Expr, ExprKind, FieldItem, File, FnItem, Item, NodeId, Stmt, TypeExpr};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::items::{Definitions, defined_twice};
use crate::names::Wanted;
use crate::scopes::Scopes;
use crate::{AdtId, Findings, LibraryId, ModuleId, Resolution};

/// What was found in one module.
#[derive(Default)]
pub(crate) struct ResolvedModule {
    pub names: FxHashMap<NodeId, Resolution>,
    /// The functions in `impl` blocks, with the types that they belong to.
    pub functions: Vec<(AdtId, Ident)>,
}

pub(crate) struct Resolver<'a> {
    pub known: &'a Definitions<'a>,
    pub module: ModuleId,
    pub out: Findings<'a>,
    /// What `Self` stands for, inside an `impl` block.
    pub self_type: Option<Resolution>,
    pub scopes: Scopes,
    /// The parameters of the function whose signature is being resolved. They have no values there, so a name in the
    /// length of an array only means one of them if it means nothing else, which is an error.
    pub signature: FxHashMap<Symbol, NodeId>,
    /// The unknown and the private names already reported in this function or constant, with the module that they were
    /// looked for in. That is `None` for names without a path.
    pub reported: FxHashSet<(Option<ModuleId>, Symbol)>,
    /// The unknown functions already reported in this module. They are probably missing just once.
    pub reported_calls: FxHashSet<Symbol>,
    /// The names already reported in this module because they need a `use`.
    pub missing_uses: FxHashSet<(Option<ModuleId>, Symbol)>,
    /// The results of `owner_of_variant`.
    pub variant_owners: FxHashMap<Symbol, Option<AdtId>>,
    pub result: ResolvedModule,
}

/// Resolves every name in the file of a module, and checks that every type exists.
pub(crate) fn resolve_module<'a>(
    known: &'a Definitions,
    module: ModuleId,
    file: &File,
) -> (ResolvedModule, Findings<'a>) {
    let mut resolver = Resolver {
        known,
        module,
        out: Findings::default(),
        self_type: None,
        scopes: Scopes::default(),
        signature: FxHashMap::default(),
        reported: FxHashSet::default(),
        reported_calls: FxHashSet::default(),
        missing_uses: FxHashSet::default(),
        variant_owners: FxHashMap::default(),
        result: ResolvedModule::default(),
    };
    file.items.iter().for_each(|item| resolver.item(item));
    (resolver.result, resolver.out)
}

impl Resolver<'_> {
    pub fn library(&self) -> LibraryId {
        self.known.library(self.module)
    }

    pub fn defined_twice(&mut self, what: &str, second: Ident, first: Span) {
        self.out.push(defined_twice(self.known.names, what, second, first));
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Fn(function) => self.function(function),
            Item::Extern(block) => block.fns.iter().for_each(|function| self.function(function)),
            Item::Struct(item) => self.fields(&item.fields),
            Item::Const(item) | Item::Static(item) => {
                self.reported.clear();
                self.ty(&item.ty);
                self.expr(&item.value);
            }
            Item::Enum(item) => item.variants.iter().for_each(|variant| self.fields(&variant.fields)),
            Item::Impl(block) => {
                self.ty(&block.ty);
                let ty = self.impl_type(&block.ty);
                self.self_type = Some(ty);
                for function in &block.fns {
                    if let Resolution::Adt(adt) = ty {
                        self.result.functions.push((adt, function.name));
                    }
                    self.function(function);
                }
                self.self_type = None;
            }
            Item::Use(_) | Item::Error(_) => {}
        }
    }

    fn fields(&mut self, fields: &[FieldItem]) {
        let mut seen = FxHashMap::default();
        for field in fields {
            self.ty(&field.ty);
            if let Some(name) = field.name {
                self.define_once("field", name, &mut seen);
            }
        }
    }

    /// The struct or enum that an `impl` block is for. Any other type is reported.
    fn impl_type(&mut self, ty: &TypeExpr) -> Resolution {
        match ty {
            TypeExpr::Name { id, .. } if let Some(&resolution) = self.result.names.get(id) => {
                match resolution {
                    Resolution::Adt(adt)
                        if self.known.library(self.known.adts[adt].module) != self.library() => {}
                    _ => return resolution,
                }
            }
            TypeExpr::Error(_) => return Resolution::Error,
            _ => {}
        }
        let message = "`impl` only works for types of the same project";
        let error = Diagnostic::error(Code::E0211, ty.span(), message);
        self.out.push(error.help("write functions outside of an `impl` block instead"));
        Resolution::Error
    }

    fn function(&mut self, function: &FnItem) {
        self.reported.clear();
        let scope = self.scopes.enter();
        if let Some(receiver) = function.receiver {
            self.scopes.define(Ident { name: Symbol::SELF_VALUE, span: receiver.span }, receiver.id);
        } else if function.signature_is_broken {
            // It may have a `self` that can't be there, which is reported.
            self.reported.insert((None, Symbol::SELF_VALUE));
        }
        let params = || function.params.iter().filter(|param| param.name.name != Symbol::UNDERSCORE);
        self.signature.extend(params().map(|param| (param.name.name, param.id)));
        function.params.iter().map(|param| &param.ty).chain(&function.ret).for_each(|ty| self.ty(ty));
        self.signature.clear();
        let mut seen = FxHashMap::default();
        for param in params() {
            self.define_once("parameter", param.name, &mut seen);
            self.scopes.define(param.name, param.id);
        }
        function.body.iter().for_each(|body| self.block(body));
        self.scopes.leave(scope);
    }

    /// Reports a name that is already in `seen`, and adds it otherwise.
    fn define_once(&mut self, what: &str, name: Ident, seen: &mut FxHashMap<Symbol, Span>) {
        if let Some(first) = seen.insert(name.name, name.span) {
            self.defined_twice(what, name, first);
        }
    }

    fn ty(&mut self, ty: &TypeExpr) {
        match ty {
            TypeExpr::Name { id, path } => self.path(*id, path, Wanted::Type),
            TypeExpr::Tuple(types, _) => types.iter().for_each(|ty| self.ty(ty)),
            TypeExpr::Pointer { to: part, .. } | TypeExpr::Slice { of: part, .. } => self.ty(part),
            TypeExpr::Array { of, len, .. } => {
                self.ty(of);
                self.expr(len);
            }
            TypeExpr::Unit(_) | TypeExpr::Error(_) => {}
        }
    }

    fn block(&mut self, block: &Block) {
        let scope = self.scopes.enter();
        for stmt in &block.stmts {
            match stmt {
                Stmt::Expr(expr) => self.expr(expr),
                Stmt::Let { pattern, ty, init, .. } => {
                    ty.iter().for_each(|ty| self.ty(ty));
                    self.exprs(init);
                    self.pattern(pattern);
                }
            }
        }
        self.exprs(block.tail.as_deref());
        self.scopes.leave(scope);
    }

    pub fn exprs<'e>(&mut self, exprs: impl IntoIterator<Item = &'e Expr>) {
        exprs.into_iter().for_each(|expr| self.expr(expr));
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Path(path) => self.path(expr.id, path, Wanted::Value { called: false }),
            ExprKind::Call { callee, args } => {
                match &callee.kind {
                    ExprKind::Path(path) => self.path(callee.id, path, Wanted::Value { called: true }),
                    _ => self.expr(callee),
                }
                self.exprs(args);
            }
            ExprKind::MethodCall { base, args, .. } => self.exprs(std::iter::once(&**base).chain(args)),
            ExprKind::StructLiteral { path, fields } => {
                self.path(expr.id, path, Wanted::Shape);
                self.exprs(fields.iter().map(|field| &field.value));
            }
            ExprKind::Tuple(values) | ExprKind::Array(values) => self.exprs(values),
            ExprKind::Range { from, to, .. } => {
                self.exprs([from, to].into_iter().flatten().map(|end| &**end))
            }
            ExprKind::Unary { operand: only, .. }
            | ExprKind::AddressOf(only)
            | ExprKind::Deref(only)
            | ExprKind::Field { base: only, .. } => self.expr(only),
            ExprKind::Binary { left: a, right: b, .. }
            | ExprKind::And(a, b)
            | ExprKind::Or(a, b)
            | ExprKind::Index { base: a, index: b }
            | ExprKind::Repeat { value: a, len: b }
            | ExprKind::Assign { place: a, value: b }
            | ExprKind::AssignOp { place: a, value: b, .. } => self.exprs([&**a, b]),
            ExprKind::Cast { value, ty } => {
                self.expr(value);
                self.ty(ty);
            }
            ExprKind::If { cond, then, otherwise } => {
                self.expr(cond);
                self.block(then);
                self.exprs(otherwise.as_deref());
            }
            ExprKind::IfLet { pattern, value, then, otherwise } => {
                self.expr(value);
                let scope = self.scopes.enter();
                self.pattern(pattern);
                self.block(then);
                self.scopes.leave(scope);
                self.exprs(otherwise.as_deref());
            }
            ExprKind::Match { value, arms } => {
                self.expr(value);
                for arm in arms {
                    let scope = self.scopes.enter();
                    self.pattern(&arm.pattern);
                    self.exprs(&arm.guard);
                    self.expr(&arm.body);
                    self.scopes.leave(scope);
                }
            }
            ExprKind::Loop { body, .. } => self.block(body),
            ExprKind::While { cond, body, .. } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::WhileLet { pattern, value, body, .. } => {
                self.expr(value);
                let scope = self.scopes.enter();
                self.pattern(pattern);
                self.block(body);
                self.scopes.leave(scope);
            }
            ExprKind::For { pattern, values, body, .. } => {
                self.expr(values);
                let scope = self.scopes.enter();
                self.pattern(pattern);
                self.block(body);
                self.scopes.leave(scope);
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::Return(value) | ExprKind::Break { value, .. } => self.exprs(value.as_deref()),
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::CStr(_)
            | ExprKind::Continue { .. }
            | ExprKind::Panic(_)
            | ExprKind::Error => {}
        }
    }
}
