//! Prints the syntax tree as nested lists, one item per line, for tests and `--dump=ast`.

use std::fmt::Write;

use crust_source::{Ident, Interner, Symbol};

use crate::ast::{
    Block, Expr, ExprKind, FieldItem, File, FnItem, GlobalItem, Item, Path, Pattern, PatternKind,
    ReceiverKind, Stmt, TypeExpr, UnaryOp, UseTree,
};

/// Prints every item of a file. The order of the parentheses shows how operators were grouped.
pub fn print_ast(file: &File, names: &Interner) -> String {
    let mut printer = Printer { names, out: String::new() };
    for item in &file.items {
        printer.item(item);
        printer.out.push('\n');
    }
    printer.out
}

struct Printer<'a> {
    names: &'a Interner,
    out: String,
}

impl Printer<'_> {
    fn text(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn name(&mut self, name: Symbol) {
        self.out.push_str(self.names.get(name));
    }

    /// Prints text in quotes, with escapes.
    fn quoted(&mut self, prefix: &str, text: Symbol) {
        let text = self.names.get(text);
        write!(self.out, "{prefix}{text:?}").expect("writing to a string can't fail");
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Use(item) => {
                self.text(if item.is_pub { "(pub use " } else { "(use " });
                match &item.tree {
                    Some(tree) => self.use_tree(tree),
                    None => self.text("error"),
                }
                self.text(")");
            }
            Item::Fn(function) => self.function(function),
            Item::Extern(block) => {
                self.text("(extern \"C\"");
                for function in &block.fns {
                    self.text(" ");
                    self.function(function);
                }
                self.text(")");
            }
            Item::Struct(item) => {
                self.text(if item.is_pub { "(pub " } else { "(" });
                self.text("struct ");
                self.fields(item.name.name, &item.fields);
            }
            Item::Enum(item) => {
                self.text(if item.is_pub { "(pub enum " } else { "(enum " });
                self.name(item.name.name);
                for variant in &item.variants {
                    self.text(" (");
                    self.fields(variant.name.name, &variant.fields);
                }
                self.text(")");
            }
            Item::Const(item) => self.global("const", item),
            Item::Static(item) => self.global("static", item),
            Item::Impl(item) => {
                self.text("(impl ");
                self.ty(&item.ty);
                for function in &item.fns {
                    self.text(" ");
                    self.function(function);
                }
                self.text(")");
            }
            Item::Error(_) => self.text("error"),
        }
    }

    fn use_tree(&mut self, tree: &UseTree) {
        match tree {
            UseTree::Name { path, rename } => {
                self.path(path);
                if let Some(name) = rename {
                    self.text(" as ");
                    self.name(name.name);
                }
            }
            UseTree::Group { prefix, trees } => {
                self.path(prefix);
                self.text("::{");
                for (index, tree) in trees.iter().enumerate() {
                    self.text(if index == 0 { "" } else { ", " });
                    self.use_tree(tree);
                }
                self.text("}");
            }
        }
    }

    /// Prints the name and the fields of a struct or a variant, and a `)`.
    fn fields(&mut self, name: Symbol, fields: &[FieldItem]) {
        self.name(name);
        for field in fields {
            self.text(" (");
            if let Some(name) = field.name {
                self.name(name.name);
                self.text(" ");
            }
            self.ty(&field.ty);
            self.text(")");
        }
        self.text(")");
    }

    fn function(&mut self, function: &FnItem) {
        self.text(if function.is_pub { "(pub fn " } else { "(fn " });
        self.name(function.name.name);
        self.text(" (");
        if let Some(receiver) = function.receiver {
            self.text(if receiver.restrict.is_some() { "restrict " } else { "" });
            self.text(match receiver.kind {
                ReceiverKind::Value => "",
                ReceiverKind::Pointer { mutable: true } => "*",
                ReceiverKind::Pointer { mutable: false } => "*const ",
            });
            self.text("self");
        }
        for (index, param) in function.params.iter().enumerate() {
            self.text(if index == 0 && function.receiver.is_none() { "(" } else { " (" });
            self.text(if param.restrict.is_some() { "restrict " } else { "" });
            self.name(param.name.name);
            self.text(" ");
            self.ty(&param.ty);
            self.text(")");
        }
        self.text(")");
        if let Some(ret) = &function.ret {
            self.text(" ");
            self.ty(ret);
        }
        if let Some(body) = &function.body {
            self.text(" ");
            self.block(body);
        }
        self.text(")");
    }

    fn ty(&mut self, ty: &TypeExpr) {
        match ty {
            TypeExpr::Name { path, .. } => self.path(path),
            TypeExpr::Unit(_) => self.text("()"),
            TypeExpr::Tuple(types, _) => {
                for (index, ty) in types.iter().enumerate() {
                    self.text(if index == 0 { "(" } else { " " });
                    self.ty(ty);
                }
                self.text(")");
            }
            TypeExpr::Pointer { mutable, to, .. } => {
                self.text(if *mutable { "*" } else { "*const " });
                self.ty(to);
            }
            TypeExpr::Slice { mutable, of, .. } => {
                self.text(if *mutable { "*[" } else { "*const [" });
                self.ty(of);
                self.text("]");
            }
            TypeExpr::Array { of, len, .. } => {
                self.text("[");
                self.ty(of);
                self.text("; ");
                self.expr(len);
                self.text("]");
            }
            TypeExpr::Error(_) => self.text("error"),
        }
    }

    fn global(&mut self, keyword: &str, item: &GlobalItem) {
        self.text(if item.is_pub { "(pub " } else { "(" });
        self.text(keyword);
        self.text(if item.mutable { " mut " } else { " " });
        self.name(item.name.name);
        self.text(" (type ");
        self.ty(&item.ty);
        self.text(") ");
        self.expr(&item.value);
        self.text(")");
    }

    fn block(&mut self, block: &Block) {
        self.text("(block");
        for stmt in &block.stmts {
            self.text(" ");
            self.stmt(stmt);
        }
        if let Some(tail) = &block.tail {
            self.text(" ");
            self.list("tail", [&**tail]);
        }
        self.text(")");
    }

    fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Expr(expr) => self.expr(expr),
            Stmt::Let { pattern, ty, init, .. } => {
                self.text("(let ");
                self.pattern(pattern);
                if let Some(ty) = ty {
                    self.text(" (type ");
                    self.ty(ty);
                    self.text(")");
                }
                if let Some(init) = init {
                    self.text(" ");
                    self.expr(init);
                }
                self.text(")");
            }
        }
    }

    fn pattern(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatternKind::Any => self.text("_"),
            PatternKind::Bind { mutable, name, .. } => {
                self.text(if *mutable { "mut " } else { "" });
                self.name(name.name);
            }
            PatternKind::Literal(value) => self.expr(value),
            PatternKind::Range { from, to } => self.list("..=", [&**from, to]),
            PatternKind::Pointer(inner) => {
                self.text("(& ");
                self.pattern(inner);
                self.text(")");
            }
            PatternKind::Tuple(patterns) => {
                self.text("(tuple");
                self.patterns(patterns);
            }
            PatternKind::Path { path, .. } => self.path(path),
            PatternKind::TupleStruct { path, fields, .. } => {
                self.text("(");
                self.path(path);
                self.patterns(fields);
            }
            PatternKind::Struct { path, fields, rest, .. } => {
                self.text("(struct ");
                self.path(path);
                for field in fields {
                    self.text(" (");
                    self.name(field.name.name);
                    self.text(" ");
                    self.pattern(&field.pattern);
                    self.text(")");
                }
                self.text(if *rest { " ..)" } else { ")" });
            }
            PatternKind::Or(patterns) => {
                self.text("(|");
                self.patterns(patterns);
            }
            PatternKind::Error => self.text("error"),
        }
    }

    /// Prints the patterns at the end of a list, and its `)`.
    fn patterns(&mut self, patterns: &[Pattern]) {
        for pattern in patterns {
            self.text(" ");
            self.pattern(pattern);
        }
        self.text(")");
    }

    /// Prints a condition such as `(let pattern value)`.
    fn let_condition(&mut self, pattern: &Pattern, value: &Expr) {
        self.text("(let ");
        self.pattern(pattern);
        self.text(" ");
        self.expr(value);
        self.text(")");
    }

    fn path(&mut self, path: &Path) {
        for name in &path.prefix {
            self.name(name.name);
            self.text("::");
        }
        self.name(path.name.name);
    }

    /// Prints what runs after a condition, and a `)`.
    fn branches(&mut self, then: &Block, otherwise: Option<&Expr>) {
        self.text(" ");
        self.block(then);
        if let Some(otherwise) = otherwise {
            self.text(" ");
            self.expr(otherwise);
        }
        self.text(")");
    }

    /// Prints the label of a loop, if there is one.
    fn label(&mut self, label: Option<Ident>) {
        if let Some(label) = label {
            self.text(" '");
            self.text(self.names.get(label.name));
        }
    }

    /// Prints `(head part part …)`.
    fn list<'e>(&mut self, head: &str, parts: impl IntoIterator<Item = &'e Expr>) {
        self.text("(");
        self.text(head);
        for part in parts {
            self.text(" ");
            self.expr(part);
        }
        self.text(")");
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Int { value, suffix } => {
                write!(self.out, "{value}").expect("writing to a string can't fail");
                suffix.iter().for_each(|suffix| self.name(*suffix));
            }
            ExprKind::Float { text, suffix } => {
                self.name(*text);
                suffix.iter().for_each(|suffix| self.name(*suffix));
            }
            ExprKind::Bool(value) => self.text(if *value { "true" } else { "false" }),
            ExprKind::Char(value) => self.text(&format!("{value:?}")),
            ExprKind::Str(text) => self.quoted("", *text),
            ExprKind::CStr(text) => self.quoted("c", *text),
            ExprKind::Path(path) => self.path(path),
            ExprKind::Tuple(values) => self.list("tuple", values),
            ExprKind::Array(values) => self.list("array", values),
            ExprKind::Repeat { value, len } => self.list("repeat", [&**value, len]),
            ExprKind::Range { from, to, inclusive } => {
                self.text(if *inclusive { "(..=" } else { "(.." });
                for end in [from, to] {
                    self.text(" ");
                    match end {
                        Some(end) => self.expr(end),
                        None => self.text("_"),
                    }
                }
                self.text(")");
            }
            ExprKind::StructLiteral { path, fields } => {
                self.text("(struct ");
                self.path(path);
                for field in fields {
                    self.text(" (");
                    self.name(field.name.name);
                    self.text(" ");
                    self.expr(&field.value);
                    self.text(")");
                }
                self.text(")");
            }
            ExprKind::Field { base, name } => {
                self.text("(field ");
                self.expr(base);
                self.text(" ");
                self.name(name.name);
                self.text(")");
            }
            ExprKind::MethodCall { base, name, args } => {
                self.text("(method ");
                self.name(name.name);
                for part in std::iter::once(&**base).chain(args) {
                    self.text(" ");
                    self.expr(part);
                }
                self.text(")");
            }
            ExprKind::Call { callee, args } => self.list("call", std::iter::once(&**callee).chain(args)),
            ExprKind::Unary { op: UnaryOp::Neg, operand } => self.list("neg", [&**operand]),
            ExprKind::Unary { op: UnaryOp::Not, operand } => self.list("not", [&**operand]),
            ExprKind::AddressOf(place) => self.list("address", [&**place]),
            ExprKind::Deref(pointer) => self.list("deref", [&**pointer]),
            ExprKind::Index { base, index } => self.list("index", [&**base, index]),
            ExprKind::Binary { op, left, right } => self.list(op.symbol(), [&**left, right]),
            ExprKind::And(left, right) => self.list("and", [&**left, right]),
            ExprKind::Or(left, right) => self.list("or", [&**left, right]),
            ExprKind::Cast { value, ty } => {
                self.text("(as ");
                self.expr(value);
                self.text(" ");
                self.ty(ty);
                self.text(")");
            }
            ExprKind::Assign { place, value } => self.list("=", [&**place, value]),
            ExprKind::AssignOp { op, place, value } => {
                self.list(&format!("{}=", op.symbol()), [&**place, value])
            }
            ExprKind::If { cond, then, otherwise } => {
                self.text("(if ");
                self.expr(cond);
                self.branches(then, otherwise.as_deref());
            }
            ExprKind::IfLet { pattern, value, then, otherwise } => {
                self.text("(if ");
                self.let_condition(pattern, value);
                self.branches(then, otherwise.as_deref());
            }
            ExprKind::Match { value, arms } => {
                self.text("(match ");
                self.expr(value);
                for arm in arms {
                    self.text(" (arm ");
                    self.pattern(&arm.pattern);
                    self.text(" ");
                    if let Some(guard) = &arm.guard {
                        self.list("if", [guard]);
                        self.text(" ");
                    }
                    self.expr(&arm.body);
                    self.text(")");
                }
                self.text(")");
            }
            ExprKind::Loop { label, body } => {
                self.text("(loop");
                self.label(*label);
                self.branches(body, None);
            }
            ExprKind::While { label, cond, body } => {
                self.text("(while");
                self.label(*label);
                self.text(" ");
                self.expr(cond);
                self.branches(body, None);
            }
            ExprKind::WhileLet { label, pattern, value, body } => {
                self.text("(while");
                self.label(*label);
                self.text(" ");
                self.let_condition(pattern, value);
                self.branches(body, None);
            }
            ExprKind::For { label, pattern, values, body } => {
                self.text("(for");
                self.label(*label);
                self.text(" ");
                self.pattern(pattern);
                self.text(" ");
                self.expr(values);
                self.branches(body, None);
            }
            ExprKind::Block(block) => self.block(block),
            ExprKind::Return(value) => self.list("return", value.as_deref()),
            ExprKind::Break { label: None, value: None } => self.text("break"),
            ExprKind::Break { label, value } => {
                self.text("(break");
                self.label(*label);
                if let Some(value) = value {
                    self.text(" ");
                    self.expr(value);
                }
                self.text(")");
            }
            ExprKind::Continue { label: None } => self.text("continue"),
            ExprKind::Continue { label } => {
                self.text("(continue");
                self.label(*label);
                self.text(")");
            }
            ExprKind::Panic(text) => {
                self.text("(panic ");
                self.quoted("", *text);
                self.text(")");
            }
            ExprKind::Error => self.text("error"),
        }
    }
}
