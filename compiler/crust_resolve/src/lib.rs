//! Finds out what every name refers to.
//!
//! See `docs/compiler/resolve.md`.

mod scopes;
mod suggest;
#[cfg(test)]
mod tests;

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{IdVec, Ident, Interner, Symbol};
use crust_syntax::ast::{Block, Expr, ExprKind, File, FnItem, Item, NodeId, Param, Stmt, TypeExpr};
pub use crust_syntax::{PrimitiveType, primitive};
use rustc_hash::{FxHashMap, FxHashSet};

use scopes::Scopes;
use suggest::Suggester;

crust_source::define_id!(
    /// A function, `extern` ones included, numbered in source order.
    pub struct FnId
);

crust_source::define_id!(
    /// A struct or an enum, numbered in source order.
    pub struct AdtId
);

/// What a name refers to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resolution {
    /// The `let` or parameter with this id.
    Local(NodeId),
    Fn(FnId),
    /// Nothing, or something with an error of its own. Either way it has been reported.
    Error,
}

pub struct Resolutions {
    pub fns: IdVec<FnId, Ident>,
    /// What each name used as an expression refers to.
    pub names: FxHashMap<NodeId, Resolution>,
    /// The function a program starts at. An `extern` function doesn't count.
    pub main: Option<FnId>,
}

/// Resolves every name in a file, and checks that every type exists.
pub fn resolve(file: &File, names: &Interner, out: &mut Diagnostics) -> Resolutions {
    let mut resolver = Resolver {
        names,
        out,
        fns: FxHashMap::default(),
        scopes: Scopes::default(),
        reported: FxHashSet::default(),
        reported_calls: FxHashSet::default(),
        suggester: Suggester::default(),
        result: Resolutions { fns: IdVec::new(), names: FxHashMap::default(), main: None },
    };
    for (function, is_extern) in functions(file) {
        resolver.declare(function, is_extern);
    }
    for (function, _) in functions(file) {
        resolver.function(function);
    }
    resolver.result
}

/// The functions of a file in source order, which is the order of their [`FnId`]s, and whether each is `extern`.
pub fn functions(file: &File) -> impl Iterator<Item = (&FnItem, bool)> {
    file.items.iter().flat_map(|item| {
        let (functions, is_extern) = match item {
            Item::Fn(function) => (std::slice::from_ref(function), false),
            Item::Extern(block) => (&block.fns[..], true),
            Item::Error(_) => (&[][..], false),
        };
        functions.iter().map(move |function| (function, is_extern))
    })
}

struct Resolver<'a> {
    names: &'a Interner,
    out: &'a mut Diagnostics,
    /// Every function name, where it was first defined, and what it refers to.
    fns: FxHashMap<Symbol, (Ident, Resolution)>,
    scopes: Scopes,
    /// The unknown names already reported in this function.
    reported: FxHashSet<Symbol>,
    /// The unknown functions already reported in this file. They are probably missing just once.
    reported_calls: FxHashSet<Symbol>,
    suggester: Suggester,
    result: Resolutions,
}

impl Resolver<'_> {
    fn declare(&mut self, function: &FnItem, is_extern: bool) {
        let name = function.name;
        let id = self.result.fns.push(name);
        if self.names.get(name.name) == "main" && !is_extern {
            self.result.main.get_or_insert(id);
        }
        if let Some((first, resolution)) = self.fns.get_mut(&name.name) {
            *resolution = Resolution::Error;
            let first = first.span;
            self.defined_twice("function", name, first);
            return;
        }
        let resolution = if function.signature_is_broken { Resolution::Error } else { Resolution::Fn(id) };
        self.fns.insert(name.name, (name, resolution));
    }

    fn defined_twice(&mut self, what: &str, second: Ident, first: crust_source::Span) {
        let message = format!("the {what} `{}` is defined twice", self.names.get(second.name));
        self.out.push(
            Diagnostic::error(Code::E0201, second.span, message)
                .label("defined again here")
                .also(first, "first defined here"),
        );
    }

    fn function(&mut self, function: &FnItem) {
        self.reported.clear();
        let scope = self.scopes.enter();
        self.params(&function.params);
        self.ty(function.ret.as_ref());
        if let Some(body) = &function.body {
            self.block(body);
        }
        self.scopes.leave(scope);
    }

    fn params(&mut self, params: &[Param]) {
        let mut seen = FxHashMap::default();
        for param in params {
            self.ty(Some(&param.ty));
            if param.name.name == Symbol::UNDERSCORE {
                continue;
            }
            if let Some(first) = seen.insert(param.name.name, param.name.span) {
                self.defined_twice("parameter", param.name, first);
            }
            self.scopes.define(param.name, param.id);
        }
    }

    fn ty(&mut self, mut ty: Option<&TypeExpr>) {
        while let Some(TypeExpr::Pointer { to, .. }) = ty {
            ty = Some(to);
        }
        let Some(TypeExpr::Name(ident)) = ty else { return };
        let name = self.names.get(ident.name);
        if primitive(name).is_some() {
            return;
        }
        let meant = match name {
            "int" => Some("i32"),
            "float" => Some("f32"),
            "double" => Some("f64"),
            _ => self.suggester.closest(name, PrimitiveType::ALL.iter().map(|ty| ty.name())),
        };
        self.unknown(Code::E0202, "type", *ident, meant);
    }

    fn unknown(&mut self, code: Code, what: &str, ident: Ident, meant: Option<&str>) {
        let message = format!("unknown {what} `{}`", self.names.get(ident.name));
        let mut diagnostic = Diagnostic::error(code, ident.span, message).label("not found");
        diagnostic.help = meant.map(|meant| format!("did you mean `{meant}`?"));
        self.out.push(diagnostic);
    }

    /// Finds what a name refers to. `is_called` says whether it is used as a function.
    fn name(&mut self, ident: Ident, is_called: bool) -> Resolution {
        if let Some(local) = self.scopes.find(ident.name) {
            return Resolution::Local(local);
        }
        if let Some((_, resolution)) = self.fns.get(&ident.name) {
            return *resolution;
        }
        let is_new = !is_called || self.reported_calls.insert(ident.name);
        if is_new && self.reported.insert(ident.name) {
            let names = self.names;
            let visible =
                self.scopes.names().chain(self.result.fns.iter_enumerated().map(|(_, ident)| ident.name));
            let meant = self.suggester.closest(names.get(ident.name), visible.map(|name| names.get(name)));
            self.unknown(Code::E0200, "name", ident, meant);
        }
        Resolution::Error
    }

    fn block(&mut self, block: &Block) {
        let scope = self.scopes.enter();
        for stmt in &block.stmts {
            match stmt {
                Stmt::Expr(expr) => self.expr(expr),
                Stmt::Let { id, name, ty, init, .. } => {
                    self.ty(ty.as_ref());
                    self.exprs(init);
                    if name.name != Symbol::UNDERSCORE {
                        self.scopes.define(*name, *id);
                    }
                }
            }
        }
        self.exprs(block.tail.as_deref());
        self.scopes.leave(scope);
    }

    fn exprs<'e>(&mut self, exprs: impl IntoIterator<Item = &'e Expr>) {
        exprs.into_iter().for_each(|expr| self.expr(expr));
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Name(ident) => {
                let resolution = self.name(*ident, false);
                self.result.names.insert(expr.id, resolution);
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Name(ident) = callee.kind {
                    let resolution = self.name(ident, true);
                    self.result.names.insert(callee.id, resolution);
                } else {
                    self.expr(callee);
                }
                self.exprs(args);
            }
            ExprKind::Unary { operand: only, .. } | ExprKind::AddressOf(only) | ExprKind::Deref(only) => {
                self.expr(only);
            }
            ExprKind::Binary { left: a, right: b, .. }
            | ExprKind::And(a, b)
            | ExprKind::Or(a, b)
            | ExprKind::Index { base: a, index: b }
            | ExprKind::Assign { place: a, value: b }
            | ExprKind::AssignOp { place: a, value: b, .. } => self.exprs([&**a, b]),
            ExprKind::Cast { value, ty } => {
                self.expr(value);
                self.ty(Some(ty));
            }
            ExprKind::If { cond, then, otherwise } => {
                self.expr(cond);
                self.block(then);
                self.exprs(otherwise.as_deref());
            }
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::Return(value) => self.exprs(value.as_deref()),
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Bool(_)
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Error => {}
        }
    }
}
