//! Finds out what every name refers to.
//!
//! See `docs/compiler/resolve.md`.

mod patterns;
mod scopes;
mod suggest;
#[cfg(test)]
mod tests;

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{IdVec, Ident, Interner, Span, Symbol};
use crust_syntax::ast::{
    Block, EnumItem, Expr, ExprKind, FieldItem, File, FnItem, GlobalItem, ImplItem, Item, NodeId, Path,
    Shape, Stmt, StructItem, TypeExpr,
};
pub use crust_syntax::{PrimitiveType, primitive};
use rustc_hash::{FxHashMap, FxHashSet};

use scopes::Scopes;
pub use suggest::Suggester;

crust_source::define_id!(
    /// A function, `extern` ones included, numbered in source order.
    pub struct FnId
);

crust_source::define_id!(
    /// A struct or an enum, numbered in source order.
    pub struct AdtId
);

crust_source::define_id!(
    /// A constant, numbered in source order.
    pub struct ConstId
);

crust_source::define_id!(
    /// A global variable, numbered in source order.
    pub struct StaticId
);

/// What a name refers to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resolution {
    /// The variable that the pattern, parameter or `self` with this id defines.
    Local(NodeId),
    Fn(FnId),
    Adt(AdtId),
    Const(ConstId),
    Static(StaticId),
    /// Nothing, or something with an error of its own. Either way it has been reported.
    Error,
}

pub struct Resolutions {
    pub fns: IdVec<FnId, Ident>,
    pub adts: IdVec<AdtId, Ident>,
    pub consts: IdVec<ConstId, Ident>,
    pub statics: IdVec<StaticId, Ident>,
    /// What each name refers to, by the id of the expression, type or pattern it is written in. For `P::new`,
    /// this is `P`. Built-in types are left out, and so are the names of new variables.
    pub names: FxHashMap<NodeId, Resolution>,
    /// The function a program starts at. An `extern` function doesn't count, and neither does a method.
    pub main: Option<FnId>,
}

/// Resolves every name in a file, and checks that every type exists.
pub fn resolve(file: &File, names: &Interner, out: &mut Diagnostics) -> Resolutions {
    let mut resolver = Resolver {
        names,
        out,
        items: FxHashMap::default(),
        item_names: Vec::new(),
        unit_structs: FxHashSet::default(),
        members: FxHashMap::default(),
        variants: FxHashMap::default(),
        self_type: None,
        scopes: Scopes::default(),
        signature: FxHashMap::default(),
        reported: FxHashSet::default(),
        reported_calls: FxHashSet::default(),
        suggester: Suggester::default(),
        result: Resolutions {
            fns: IdVec::new(),
            adts: IdVec::new(),
            consts: IdVec::new(),
            statics: IdVec::new(),
            names: FxHashMap::default(),
            main: None,
        },
    };
    for item in &file.items {
        resolver.declare(item);
    }
    for item in &file.items {
        resolver.item(item);
    }
    resolver.result
}

/// What a function is written in.
#[derive(Clone, Copy)]
pub enum Container<'a> {
    File,
    Extern,
    Impl(&'a ImplItem),
}

/// The functions of a file in source order, which is the order of their [`FnId`]s.
pub fn functions(file: &File) -> impl Iterator<Item = (&FnItem, Container<'_>)> {
    file.items.iter().flat_map(|item| {
        let (functions, container) = match item {
            Item::Fn(function) => (std::slice::from_ref(function), Container::File),
            Item::Extern(block) => (&block.fns[..], Container::Extern),
            Item::Impl(block) => (&block.fns[..], Container::Impl(block)),
            _ => (&[][..], Container::File),
        };
        functions.iter().map(move |function| (function, container))
    })
}

/// A type that a file defines.
#[derive(Clone, Copy)]
pub enum AdtItem<'a> {
    Struct(&'a StructItem),
    Enum(&'a EnumItem),
}

/// The structs and enums of a file in source order, which is the order of their [`AdtId`]s.
pub fn adts(file: &File) -> impl Iterator<Item = AdtItem<'_>> {
    file.items.iter().filter_map(|item| match item {
        Item::Struct(item) => Some(AdtItem::Struct(item)),
        Item::Enum(item) => Some(AdtItem::Enum(item)),
        _ => None,
    })
}

/// The constants of a file in source order, which is the order of their [`ConstId`]s.
pub fn consts(file: &File) -> impl Iterator<Item = &GlobalItem> {
    file.items.iter().filter_map(|item| match item {
        Item::Const(item) => Some(item),
        _ => None,
    })
}

/// The global variables of a file in source order, which is the order of their [`StaticId`]s.
pub fn statics(file: &File) -> impl Iterator<Item = &GlobalItem> {
    file.items.iter().filter_map(|item| match item {
        Item::Static(item) => Some(item),
        _ => None,
    })
}

/// A function, a type, a constant or a global variable of the file.
struct KnownItem {
    /// Where it was first defined.
    name: Ident,
    /// `"function"`, `"struct"`, `"enum"`, `"constant"` or `"global variable"`
    what: &'static str,
    /// What its name refers to.
    resolution: Resolution,
}

struct Resolver<'a> {
    names: &'a Interner,
    out: &'a mut Diagnostics,
    /// Everything that has a name in the file.
    items: FxHashMap<Symbol, KnownItem>,
    /// The names in `items`, in source order.
    item_names: Vec<Symbol>,
    /// The structs without fields. In a pattern, their name isn't a new variable.
    unit_structs: FxHashSet<AdtId>,
    /// Where the variants of each enum and the functions in `impl` blocks are defined, and which of both they are.
    members: FxHashMap<(AdtId, Symbol), (Span, &'static str)>,
    /// The first enum with a variant of this name.
    variants: FxHashMap<Symbol, Ident>,
    /// What `Self` stands for, inside an `impl` block.
    self_type: Option<Resolution>,
    scopes: Scopes,
    /// The parameters of the function whose signature is being resolved. They have no values there, so a name in the
    /// length of an array only means one of them if it means nothing else, which is an error.
    signature: FxHashMap<Symbol, NodeId>,
    /// The unknown names already reported in this function or constant.
    reported: FxHashSet<Symbol>,
    /// The unknown functions already reported in this file. They are probably missing just once.
    reported_calls: FxHashSet<Symbol>,
    suggester: Suggester,
    result: Resolutions,
}

impl Resolver<'_> {
    /// Gives an item its id, and makes its name known.
    fn declare(&mut self, item: &Item) {
        match item {
            Item::Fn(function) => {
                let id = self.declare_function(function);
                if self.names.get(function.name.name) == "main" {
                    self.result.main.get_or_insert(id);
                }
            }
            Item::Extern(block) => block.fns.iter().for_each(|function| _ = self.declare_function(function)),
            Item::Impl(block) => {
                block.fns.iter().for_each(|function| _ = self.result.fns.push(function.name));
            }
            Item::Const(item) => {
                let id = self.result.consts.push(item.name);
                self.define("constant", item.name, Resolution::Const(id), false);
            }
            Item::Static(item) => {
                let id = self.result.statics.push(item.name);
                self.define("global variable", item.name, Resolution::Static(id), false);
            }
            Item::Struct(item) => {
                let id = self.declare_type("struct", item.name, item.is_broken);
                if item.shape == Shape::Unit {
                    self.unit_structs.insert(id);
                }
            }
            Item::Enum(item) => {
                let id = self.declare_type("enum", item.name, item.is_broken);
                for variant in &item.variants {
                    self.variants.entry(variant.name.name).or_insert(item.name);
                    self.member(id, "variant", variant.name);
                }
            }
            Item::Error(_) => {}
        }
    }

    fn declare_type(&mut self, what: &'static str, name: Ident, is_broken: bool) -> AdtId {
        let id = self.result.adts.push(name);
        self.define(what, name, Resolution::Adt(id), is_broken);
        id
    }

    /// Notes a variant or a function that belongs to a type.
    fn member(&mut self, adt: AdtId, what: &'static str, name: Ident) {
        if let Some((first, known)) = self.members.insert((adt, name.name), (name.span, what)) {
            self.defined_twice(if known == what { what } else { "name" }, name, first);
        }
    }

    fn declare_function(&mut self, function: &FnItem) -> FnId {
        let id = self.result.fns.push(function.name);
        self.define("function", function.name, Resolution::Fn(id), function.signature_is_broken);
        id
    }

    /// Makes the name of an item known. One that is broken or defined twice is an error wherever it is used.
    fn define(&mut self, what: &'static str, name: Ident, resolution: Resolution, is_broken: bool) {
        // A function is only used where a type can't be.
        if primitive(self.names.get(name.name)).is_some() && !matches!(resolution, Resolution::Fn(_)) {
            let message = format!("`{}` is a built-in type", self.names.get(name.name));
            self.out.push(Diagnostic::error(Code::E0201, name.span, message));
            self.items.entry(name.name).or_insert(KnownItem { name, what, resolution: Resolution::Error });
            return;
        }
        if let Some(known) = self.items.get_mut(&name.name) {
            known.resolution = Resolution::Error;
            let (first, is_same_kind) = (known.name.span, known.what == what);
            self.defined_twice(if is_same_kind { what } else { "name" }, name, first);
            return;
        }
        let resolution = if is_broken { Resolution::Error } else { resolution };
        self.items.insert(name.name, KnownItem { name, what, resolution });
        self.item_names.push(name.name);
    }

    fn defined_twice(&mut self, what: &str, second: Ident, first: Span) {
        let message = format!("the {what} `{}` is defined twice", self.names.get(second.name));
        self.out.push(
            Diagnostic::error(Code::E0201, second.span, message)
                .label("defined again here")
                .also(first, "first defined here"),
        );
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
                        self.member(adt, "function", function.name);
                    }
                    self.function(function);
                }
                self.self_type = None;
            }
            Item::Error(_) => {}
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
            TypeExpr::Name { id, .. } if let Some(resolution) = self.result.names.get(id) => {
                return *resolution;
            }
            TypeExpr::Error(_) => return Resolution::Error,
            _ => {}
        }
        self.out.push(
            Diagnostic::error(
                Code::E0211,
                ty.span(),
                "`impl` only works for types that this program defines",
            )
            .help("write functions outside of an `impl` block instead"),
        );
        Resolution::Error
    }

    fn function(&mut self, function: &FnItem) {
        self.reported.clear();
        let scope = self.scopes.enter();
        if let Some(receiver) = function.receiver {
            self.scopes.define(Ident { name: Symbol::SELF_VALUE, span: receiver.span }, receiver.id);
        } else if function.signature_is_broken {
            // It may have a `self` that can't be there, which is reported.
            self.reported.insert(Symbol::SELF_VALUE);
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
            TypeExpr::Name { id, name } => self.type_name(*id, *name),
            TypeExpr::Tuple(types, _) => types.iter().for_each(|ty| self.ty(ty)),
            TypeExpr::Pointer { to: part, .. } | TypeExpr::Slice { of: part, .. } => self.ty(part),
            TypeExpr::Array { of, len, .. } => {
                self.ty(of);
                self.expr(len);
            }
            TypeExpr::Unit(_) | TypeExpr::Error(_) => {}
        }
    }

    /// Finds the type that a name refers to, for the expression or type with this id.
    fn type_name(&mut self, id: NodeId, ident: Ident) {
        let name = self.names.get(ident.name);
        if primitive(name).is_some() {
            return;
        }
        let resolution = match self.items.get(&ident.name) {
            _ if ident.name == Symbol::SELF_TYPE => self.self_type,
            Some(KnownItem { resolution: found @ (Resolution::Adt(_) | Resolution::Error), .. }) => {
                Some(*found)
            }
            _ => None,
        };
        if resolution.is_none() {
            self.unknown_type(ident);
        }
        self.result.names.insert(id, resolution.unwrap_or(Resolution::Error));
    }

    fn unknown_type(&mut self, ident: Ident) {
        let name = self.names.get(ident.name);
        if ident.name == Symbol::SELF_TYPE {
            let error = Diagnostic::error(Code::E0202, ident.span, "`Self` only exists in an `impl` block");
            self.out.push(error.help("write the name of the type"));
            return;
        }
        if let Some(KnownItem { what, .. }) = self.items.get(&ident.name) {
            let message = format!("expected a type, found the {what} `{name}`");
            self.out.push(Diagnostic::error(Code::E0202, ident.span, message));
            return;
        }
        if self.suggest_variant(Code::E0202, "type", ident) {
            return;
        }
        let meant = match name {
            "int" => Some("i32"),
            "float" => Some("f32"),
            "double" => Some("f64"),
            "String" | "string" => Some("str"),
            _ => {
                let names = self.names;
                let adts = self.result.adts.iter().map(|ident| names.get(ident.name));
                let types = PrimitiveType::ALL.iter().map(|ty| ty.name());
                self.suggester.closest(name, types.chain(adts))
            }
        };
        self.unknown(Code::E0202, "type", ident, meant);
    }

    fn unknown(&mut self, code: Code, what: &str, ident: Ident, meant: Option<&str>) {
        let message = format!("unknown {what} `{}`", self.names.get(ident.name));
        let mut diagnostic = Diagnostic::error(code, ident.span, message).label("not found");
        diagnostic.help = meant.map(|meant| format!("did you mean `{meant}`?"));
        self.out.push(diagnostic);
    }

    /// Reports an unknown name that is a variant of an enum, or returns `false` if there is no such variant.
    fn suggest_variant(&mut self, code: Code, what: &str, ident: Ident) -> bool {
        let Some(owner) = self.variants.get(&ident.name) else { return false };
        let meant = format!("{}::{}", self.names.get(owner.name), self.names.get(ident.name));
        self.unknown(code, what, ident, Some(&meant));
        true
    }

    /// Finds what a name refers to. `is_called` says whether it is used as a function.
    fn name(&mut self, ident: Ident, is_called: bool) -> Resolution {
        if let Some(local) = self.scopes.find(ident.name) {
            return Resolution::Local(local);
        }
        if let Some(item) = self.items.get(&ident.name) {
            return item.resolution;
        }
        if ident.name == Symbol::SELF_TYPE
            && let Some(ty) = self.self_type
        {
            return ty;
        }
        if let Some(param) = self.signature.get(&ident.name) {
            return Resolution::Local(*param);
        }
        if self.scopes.is_incomplete {
            return Resolution::Error;
        }
        let is_new = !is_called || self.reported_calls.insert(ident.name);
        if !is_new || !self.reported.insert(ident.name) {
            return Resolution::Error;
        }
        if ident.name == Symbol::SELF_TYPE {
            self.unknown_type(ident);
            return Resolution::Error;
        }
        if ident.name == Symbol::SELF_VALUE {
            let error = Diagnostic::error(Code::E0200, ident.span, "`self` only exists in methods");
            self.out.push(error.help("write `self`, `*self` or `*const self` as the first parameter"));
            return Resolution::Error;
        }
        if self.suggest_variant(Code::E0200, "name", ident) {
            return Resolution::Error;
        }
        let names = self.names;
        let visible = self.scopes.names().chain(self.item_names.iter().copied());
        let meant = self.suggester.closest(names.get(ident.name), visible.map(|name| names.get(name)));
        self.unknown(Code::E0200, "name", ident, meant);
        Resolution::Error
    }

    /// Finds what the path of the expression `id` refers to, or for `P::new`, what `P` does.
    fn path(&mut self, id: NodeId, path: &Path, is_called: bool) {
        match path.prefix[..] {
            [] => {
                let resolution = self.name(path.name, is_called);
                self.result.names.insert(id, resolution);
            }
            [ty] => self.type_name(id, ty),
            // No type has another type in it.
            [first, second, ..] => {
                self.type_name(id, first);
                if self.result.names.get(&id) != Some(&Resolution::Error) {
                    let (first, inner) = (self.names.get(first.name), self.names.get(second.name));
                    let message = format!("there is no type `{inner}` in `{first}`");
                    self.out.push(Diagnostic::error(Code::E0202, second.span, message));
                }
                self.result.names.insert(id, Resolution::Error);
            }
        }
    }

    /// Finds the struct or enum in `P { … }` or `V::Pair { … }`, the expression or pattern `id`.
    fn constructed_type(&mut self, id: NodeId, path: &Path) {
        let (ty, what) = match path.prefix[..] {
            [] => (path.name, "a struct"),
            [ty] => (ty, "an enum"),
            _ => return self.path(id, path, false),
        };
        if primitive(self.names.get(ty.name)).is_none() {
            return self.type_name(id, ty);
        }
        let message = format!("`{}` isn't {what}", self.names.get(ty.name));
        self.out.push(Diagnostic::error(Code::E0202, ty.span, message));
        self.result.names.insert(id, Resolution::Error);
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

    fn exprs<'e>(&mut self, exprs: impl IntoIterator<Item = &'e Expr>) {
        exprs.into_iter().for_each(|expr| self.expr(expr));
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Path(path) => self.path(expr.id, path, false),
            ExprKind::Call { callee, args } => {
                match &callee.kind {
                    ExprKind::Path(path) => self.path(callee.id, path, true),
                    _ => self.expr(callee),
                }
                self.exprs(args);
            }
            ExprKind::MethodCall { base, args, .. } => self.exprs(std::iter::once(&**base).chain(args)),
            ExprKind::StructLiteral { path, fields } => {
                self.constructed_type(expr.id, path);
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
            ExprKind::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            ExprKind::WhileLet { pattern, value, body } => {
                self.expr(value);
                let scope = self.scopes.enter();
                self.pattern(pattern);
                self.block(body);
                self.scopes.leave(scope);
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::Return(value) => self.exprs(value.as_deref()),
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::CStr(_)
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Panic(_)
            | ExprKind::Error => {}
        }
    }
}
