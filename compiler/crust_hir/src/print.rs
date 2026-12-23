//! Prints HIR in a form close to the source, for tests and `--dump=hir`.
//!
//! The text shows the structure exactly: parentheses appear only where operators need them, a `;` shows
//! that a value is dropped, and the second variable called `x` in a function is written `x#2`.

use std::fmt::Write;

use crust_resolve::PrimitiveType;
use crust_source::{Id, Interner};
use rustc_hash::FxHashMap;

use crate::hir::*;

const CAST: u8 = 10;
const UNARY: u8 = 11;
const CALL: u8 = 12;
const ATOM: u8 = 13;

/// Prints every function, separated by empty lines.
pub fn print_hir(program: &Program, names: &Interner) -> String {
    let mut out = String::new();
    for (id, function) in program.fns.iter_enumerated() {
        if id.index() > 0 {
            out.push('\n');
        }
        print_function(program, function, names, &mut out);
    }
    out
}

fn print_function(program: &Program, function: &Function, names: &Interner, out: &mut String) {
    let params = function
        .params
        .iter()
        .map(|(name, ty)| format!("{}: {}", names.get(name.name), program.type_name(*ty)));
    let params = params.collect::<Vec<_>>().join(", ");
    let keyword = if function.is_extern { "extern fn" } else { "fn" };
    let ret = function.ret.map_or("()".into(), |ty| program.type_name(ty));
    *out += &format!("{keyword} {}({params}) -> {ret}", names.get(function.name.name));
    if let Some(body) = &function.body {
        let locals = local_names(body, names);
        let mut printer = Printer { program, body, names, locals, indent: 0, out };
        printer.text(" ");
        printer.expr(body.root, 0);
        printer.text("\n");
    } else {
        *out += ";\n";
    }
}

/// The name each local is printed with. The second `x` becomes `x#2`.
fn local_names(body: &Body, names: &Interner) -> Vec<String> {
    let mut seen = FxHashMap::default();
    let name = |(_, local): (LocalId, &Local)| {
        let count = seen.entry(local.name.name).and_modify(|count| *count += 1).or_insert(1);
        let name = names.get(local.name.name);
        if *count == 1 { name.to_string() } else { format!("{name}#{count}") }
    };
    body.locals.iter_enumerated().map(name).collect()
}

impl Program {
    /// A type as it is written in the source.
    fn type_name(&self, id: TypeRefId) -> String {
        match self.types[id].kind {
            TypeRefKind::Primitive(ty) => ty.name().into(),
            TypeRefKind::Unit => "()".into(),
            TypeRefKind::Pointer { mutable, to } => {
                format!("*{}{}", if mutable { "" } else { "const " }, self.type_name(to))
            }
            TypeRefKind::Error => "error".into(),
        }
    }
}

struct Printer<'a> {
    program: &'a Program,
    body: &'a Body,
    names: &'a Interner,
    locals: Vec<String>,
    indent: usize,
    out: &'a mut String,
}

impl Printer<'_> {
    fn text(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn new_line(&mut self) {
        self.out.push('\n');
        self.out.extend(std::iter::repeat_n("    ", self.indent));
    }

    fn local(&mut self, id: LocalId) {
        self.out.push_str(&self.locals[id.index()]);
    }

    /// Prints an expression, in parentheses if it binds less tightly than `minimum`.
    fn expr(&mut self, id: ExprId, minimum: u8) {
        let body = self.body;
        let kind = &body.exprs[id].kind;
        let needs_parentheses = precedence(kind) < minimum;
        if needs_parentheses {
            self.text("(");
        }
        self.kind(kind);
        if needs_parentheses {
            self.text(")");
        }
    }

    fn kind(&mut self, kind: &ExprKind) {
        match kind {
            ExprKind::Int { value, suffix } => self.number(value, *suffix),
            ExprKind::Float { value, suffix: suffix @ Some(PrimitiveType::F32) } => {
                self.number(format_args!("{:?}", value.as_f32), *suffix);
            }
            ExprKind::Float { value, suffix } => self.number(format_args!("{:?}", value.as_f64), *suffix),
            ExprKind::Bool(value) => self.text(if *value { "true" } else { "false" }),
            ExprKind::Local(id) => self.local(*id),
            ExprKind::Fn(id) => self.text(self.names.get(self.program.fns[*id].name.name)),
            ExprKind::Unary { op, operand } => {
                self.text(op.symbol());
                self.expr(*operand, UNARY);
            }
            ExprKind::AddressOf(place) => {
                self.text("&");
                self.expr(*place, UNARY);
            }
            ExprKind::Deref(pointer) => {
                self.text("*");
                self.expr(*pointer, UNARY);
            }
            ExprKind::Index { base, index } => {
                self.expr(*base, CALL);
                self.text("[");
                self.expr(*index, 0);
                self.text("]");
            }
            ExprKind::Binary { op, left, right } => {
                // Comparisons can't be chained, so both sides of one need parentheses.
                self.expr(*left, op.precedence() + u8::from(op.is_comparison()));
                self.text(&format!(" {} ", op.symbol()));
                self.expr(*right, op.precedence() + 1);
            }
            ExprKind::Cast { value, ty } => {
                self.expr(*value, CAST);
                self.text(" as ");
                self.text(&self.program.type_name(*ty));
            }
            ExprKind::Call { callee, args } => {
                self.expr(*callee, CALL);
                self.text("(");
                for (index, arg) in args.iter().enumerate() {
                    self.text(if index == 0 { "" } else { ", " });
                    self.expr(*arg, 0);
                }
                self.text(")");
            }
            ExprKind::Let { local, init } => {
                let body = self.body;
                let declared = &body.locals[*local];
                self.text(if declared.mutable { "let mut " } else { "let " });
                self.local(*local);
                if let Some(ty) = declared.ty {
                    self.text(": ");
                    self.text(&self.program.type_name(ty));
                }
                if let Some(init) = init {
                    self.text(" = ");
                    self.expr(*init, 0);
                }
            }
            ExprKind::Assign { place, value } => {
                self.expr(*place, UNARY);
                self.text(" = ");
                self.expr(*value, 0);
            }
            ExprKind::AssignOp { op, place, value } => {
                self.expr(*place, UNARY);
                self.text(&format!(" {}= ", op.symbol()));
                self.expr(*value, 0);
            }
            ExprKind::If { cond, then, otherwise } => {
                self.text("if ");
                self.expr(*cond, 1);
                self.text(" ");
                self.branch(*then);
                if let Some(otherwise) = otherwise {
                    self.text(" else ");
                    self.branch(*otherwise);
                }
            }
            ExprKind::Loop { body } => {
                self.text("loop ");
                self.branch(*body);
            }
            ExprKind::Break => self.text("break"),
            ExprKind::Continue => self.text("continue"),
            ExprKind::Return(None) => self.text("return"),
            ExprKind::Return(Some(value)) => {
                self.text("return ");
                self.expr(*value, 0);
            }
            ExprKind::Block { stmts, tail } => self.block(stmts, *tail),
            ExprKind::Error => self.text("error"),
        }
    }

    fn number(&mut self, value: impl std::fmt::Display, suffix: Option<PrimitiveType>) {
        write!(self.out, "{value}{}", suffix.map_or("", PrimitiveType::name))
            .expect("writing to a string can't fail");
    }

    /// Prints a branch of an `if`. The braces of one that isn't a block are added on the same line.
    fn branch(&mut self, id: ExprId) {
        if self.body.is_block(id) {
            self.expr(id, 0);
        } else {
            self.text("{ ");
            self.expr(id, 0);
            self.text(" }");
        }
    }

    fn block(&mut self, stmts: &[ExprId], tail: Option<ExprId>) {
        if stmts.is_empty() && tail.is_none() {
            self.text("{ }");
            return;
        }
        self.text("{");
        self.indent += 1;
        for (index, &stmt) in stmts.iter().enumerate() {
            self.new_line();
            self.expr(stmt, 0);
            // Without a `;`, the last statement would look like the value of the block.
            let is_last = index + 1 == stmts.len() && tail.is_none();
            if is_last || !ends_itself(&self.body.exprs[stmt].kind) {
                self.text(";");
            }
        }
        if let Some(tail) = tail {
            self.new_line();
            self.expr(tail, 0);
        }
        self.indent -= 1;
        self.new_line();
        self.text("}");
    }
}

/// Whether a statement of this kind needs no `;`.
fn ends_itself(kind: &ExprKind) -> bool {
    matches!(kind, ExprKind::If { .. } | ExprKind::Loop { .. } | ExprKind::Block { .. })
}

fn precedence(kind: &ExprKind) -> u8 {
    match kind {
        ExprKind::Let { .. }
        | ExprKind::Assign { .. }
        | ExprKind::AssignOp { .. }
        | ExprKind::If { .. }
        | ExprKind::Loop { .. }
        | ExprKind::Return(_)
        | ExprKind::Block { .. } => 0,
        ExprKind::Binary { op, .. } => op.precedence(),
        ExprKind::Cast { .. } => CAST,
        ExprKind::Unary { .. } | ExprKind::AddressOf(_) | ExprKind::Deref(_) => UNARY,
        ExprKind::Call { .. } | ExprKind::Index { .. } => CALL,
        ExprKind::Int { .. }
        | ExprKind::Float { .. }
        | ExprKind::Bool(_)
        | ExprKind::Local(_)
        | ExprKind::Fn(_)
        | ExprKind::Break
        | ExprKind::Continue
        | ExprKind::Error => ATOM,
    }
}
