//! Prints HIR in a form close to the source, for tests and `--dump=hir`.
//!
//! The text shows the structure exactly: parentheses appear only where operators need them, a `;` shows
//! that a value is dropped, and the second variable called `x` in a function is written `x#2`. Loops have their number
//! as a label where a `break` or `continue` in an inner loop uses it.

use std::fmt::Write;

use crust_resolve::{AdtId, AdtName, LibraryId, ModuleId, PrimitiveType};
use crust_source::{Id, Ident, Interner, Symbol};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::hir::*;

const CAST: u8 = 10;
const UNARY: u8 = 11;
const CALL: u8 = 12;
const ATOM: u8 = 13;

/// Prints every type, constant, global variable and function, with empty lines around functions.
pub fn print_hir(program: &Program, names: &Interner) -> String {
    let mut out = String::new();
    for adt in program.adts.ids() {
        print_adt(program, adt, names, &mut out);
    }
    for (keyword, global) in program.globals() {
        let (name, ty) = (program.global_name(global, names), program.type_name(global.ty, names));
        out += &format!("{keyword} {name}: {ty} = {};\n", program.value(&global.body, names));
    }
    for function in program.fns.iter() {
        if !out.is_empty() {
            out.push('\n');
        }
        print_function(program, function, names, &mut out);
    }
    out
}

fn print_adt(program: &Program, id: AdtId, names: &Interner, out: &mut String) {
    let (adt, path) = (&program.adts[id], program.adt_name(id, names));
    let variant = |Variant { name, shape, fields }: &Variant| {
        let fields = fields.iter().map(|field| {
            let name = field.name.map_or(String::new(), |name| format!("{}: ", names.get(name.name)));
            name + &program.type_name(field.ty, names)
        });
        let name = if adt.kind == AdtKind::Struct { &path } else { names.get(name.name) };
        let fields = fields.collect::<Vec<_>>().join(", ");
        match shape {
            Shape::Unit => name.into(),
            Shape::Tuple => format!("{name}({fields})"),
            Shape::Named if fields.is_empty() => format!("{name} {{ }}"),
            Shape::Named => format!("{name} {{ {fields} }}"),
        }
    };
    let variants: Vec<_> = adt.variants.iter().map(variant).collect();
    *out += &match adt.kind {
        AdtKind::Struct => {
            let end = if adt.variants[0].shape == Shape::Named { "" } else { ";" };
            format!("struct {}{end}\n", variants[0])
        }
        AdtKind::Enum if variants.is_empty() => format!("enum {path} {{ }}\n"),
        AdtKind::Enum => format!("enum {path} {{ {} }}\n", variants.join(", ")),
    };
}

fn print_function(program: &Program, function: &Function, names: &Interner, out: &mut String) {
    let params = function.params.iter().map(|param| {
        let ty = program.type_name(param.ty, names);
        let restrict = if param.restrict.is_some() { "restrict " } else { "" };
        format!("{restrict}{}: {ty}", names.get(param.name.name))
    });
    let params = params.collect::<Vec<_>>().join(", ");
    let keyword = if function.is_extern { "extern fn" } else { "fn" };
    let ret = function.ret.map_or("()".into(), |ty| program.type_name(ty, names));
    *out += &format!("{keyword} {}({params}) -> {ret}", program.function_name(function, names));
    if let Some(body) = &function.body {
        *out += &format!(" {}\n", program.value(body, names));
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
    /// The path of a function, with the type it belongs to: `shapes::Point::length`.
    pub fn function_name(&self, function: &Function, names: &Interner) -> String {
        match function.owner {
            Some(owner) => format!("{}::{}", self.adt_name(owner, names), names.get(function.name.name)),
            None => self.path(function.module, function.name, names),
        }
    }

    /// The unique name of a function, which starts with that of its program or library:
    /// `viewer::shapes::Circle::area`.
    pub fn function_path(&self, function: &Function, names: &Interner) -> String {
        let name = names.get(function.name.name);
        let owner = function.owner.map(|owner| &self.adts[owner]);
        // An `impl` block can be in another module than the type.
        let module = owner.map_or(function.module, |owner| owner.module);
        let name = owner.map_or(name.into(), |owner| format!("{}::{name}", names.get(owner.name.name)));
        self.modules.full_path(module, &name, names)
    }

    /// How code in `module` can write a struct or an enum.
    pub fn name_in(&self, module: ModuleId, adt: AdtId, names: &Interner) -> AdtName {
        let known = self.adt_names[module].get(&adt).copied();
        let adt = &self.adts[adt];
        AdtName::new(&self.modules, names, module, known, (adt.module, adt.name.name))
    }

    /// The path of a struct or an enum.
    pub fn adt_name(&self, adt: AdtId, names: &Interner) -> String {
        self.path(self.adts[adt].module, self.adts[adt].name, names)
    }

    fn global_name(&self, global: &Global, names: &Interner) -> String {
        self.path(global.body.module, global.name, names)
    }

    fn path(&self, module: ModuleId, name: Ident, names: &Interner) -> String {
        self.modules.path_from(LibraryId::PROGRAM, module, names.get(name.name), names)
    }

    /// The path of a variant, or of a struct.
    fn variant_name(&self, adt: AdtId, variant: u32, names: &Interner) -> String {
        let path = self.adt_name(adt, names);
        match self.adts[adt].kind {
            AdtKind::Struct => path,
            AdtKind::Enum => {
                let variant = self.adts[adt].variants[variant as usize].name;
                format!("{path}::{}", names.get(variant.name))
            }
        }
    }

    /// Every constant and global variable, with the keywords in front of it.
    fn globals(&self) -> impl Iterator<Item = (&'static str, &Global)> {
        let consts = self.consts.iter().map(|global| ("const", global));
        let keyword = |global: &Global| if global.mutable { "static mut" } else { "static" };
        consts.chain(self.statics.iter().map(move |global| (keyword(global), global)))
    }

    /// The outermost expression of a body.
    fn value(&self, body: &Body, names: &Interner) -> String {
        let mut out = String::new();
        let (locals, mut labelled) = (local_names(body, names), FxHashSet::default());
        find_labelled_loops(body, body.root, None, &mut labelled);
        let loops = Vec::new();
        Printer { program: self, body, names, locals, labelled, loops, indent: 0, out: &mut out }
            .expr(body.root, 0);
        out
    }

    fn length(&self, len: Length, names: &Interner) -> String {
        match len {
            Length::Known(len) => len.to_string(),
            Length::Calculated(id) => self.value(&self.lengths[id], names),
        }
    }

    /// A type as it is written in the source.
    fn type_name(&self, id: TypeRefId, names: &Interner) -> String {
        match &self.types[id].kind {
            TypeRefKind::Primitive(ty) => ty.name().into(),
            TypeRefKind::Unit => "()".into(),
            TypeRefKind::Tuple(parts) => {
                let shown: Vec<_> = parts.iter().map(|part| self.type_name(*part, names)).collect();
                format!("({}{})", shown.join(", "), if parts.len() == 1 { "," } else { "" })
            }
            TypeRefKind::Adt(adt) => self.adt_name(*adt, names),
            TypeRefKind::Pointer { mutable, to } => {
                format!("*{}{}", if *mutable { "" } else { "const " }, self.type_name(*to, names))
            }
            TypeRefKind::Slice { mutable, of } => {
                format!("*{}[{}]", if *mutable { "" } else { "const " }, self.type_name(*of, names))
            }
            TypeRefKind::Array { of, len } => {
                format!("[{}; {}]", self.type_name(*of, names), self.length(*len, names))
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
    /// The loops that are left or repeated from inside another one.
    labelled: FxHashSet<LoopId>,
    /// The loops around what is being printed.
    loops: Vec<LoopId>,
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
            ExprKind::Char(value) => self.text(&format!("{value:?}")),
            ExprKind::Str(text) => self.quoted("", *text),
            ExprKind::CStr(text) => self.quoted("c", *text),
            ExprKind::Local(id) => self.local(*id),
            ExprKind::Const(id) => {
                self.text(&self.program.global_name(&self.program.consts[*id], self.names))
            }
            ExprKind::Static(id) => {
                self.text(&self.program.global_name(&self.program.statics[*id], self.names))
            }
            ExprKind::Fn(id) => {
                let name = self.program.function_name(&self.program.fns[*id], self.names);
                self.text(&name);
            }
            ExprKind::TypeMember { ty, name } => {
                self.ty(*ty);
                self.text("::");
                self.text(self.names.get(name.name));
            }
            ExprKind::Construct { adt, variant, fields } => self.construct(*adt, *variant, fields),
            ExprKind::Tuple(values) => {
                self.list(values.iter().copied());
                if values.len() == 1 {
                    self.out.pop();
                    self.text(",)");
                }
            }
            ExprKind::Array(values) => {
                self.text("[");
                self.separated(values.iter().copied());
                self.text("]");
            }
            ExprKind::Repeat { value, len } => {
                self.text("[");
                self.expr(*value, 0);
                let len = self.program.length(*len, self.names);
                self.text(&format!("; {len}]"));
            }
            ExprKind::Field { base, name } => {
                self.expr(*base, CALL);
                self.text(".");
                self.text(self.names.get(name.name));
            }
            ExprKind::MethodCall { base, name, args } => {
                self.expr(*base, CALL);
                self.text(".");
                self.text(self.names.get(name.name));
                self.list(args.iter().copied());
            }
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
            ExprKind::Slice { base, from, to } => {
                self.text("&");
                self.expr(*base, CALL);
                self.text("[");
                from.iter().for_each(|from| self.expr(*from, 1));
                self.text("..");
                to.iter().for_each(|to| self.expr(*to, 1));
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
                self.ty(*ty);
            }
            ExprKind::Call { callee, args } => {
                // Without parentheses, `(a.b)()` would look like a method call.
                let is_field = matches!(self.body.exprs[*callee].kind, ExprKind::Field { .. });
                self.expr(*callee, if is_field { ATOM } else { CALL });
                self.list(args.iter().copied());
            }
            ExprKind::Let { pattern, ty, init } => {
                self.text("let ");
                self.pattern(pattern);
                if let Some(ty) = ty {
                    self.text(": ");
                    self.ty(*ty);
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
            ExprKind::Match { value, arms, source: MatchSource::IfLet } => {
                self.text("if let ");
                self.pattern(&arms[0].pattern);
                self.text(" = ");
                self.expr(*value, 1);
                self.text(" ");
                self.branch(arms[0].body);
                if let Some(otherwise) = arms.get(1) {
                    self.text(" else ");
                    self.branch(otherwise.body);
                }
            }
            ExprKind::Match { value, arms, source: MatchSource::Match } => {
                self.text("match ");
                self.expr(*value, 1);
                self.arms(arms);
            }
            ExprKind::Loop { id, body, .. } => {
                self.label(*id);
                self.text("loop ");
                self.loop_body(*id, *body);
            }
            ExprKind::For { id, pattern, values, body } => {
                self.label(*id);
                self.text("for ");
                self.pattern(pattern);
                self.text(" in ");
                match *values {
                    ForValues::Range { from, to, inclusive } => {
                        self.expr(from, 1);
                        self.text(if inclusive { "..=" } else { ".." });
                        self.expr(to, 1);
                    }
                    ForValues::Each(values) => self.expr(values, 1),
                }
                self.text(" ");
                self.loop_body(*id, *body);
            }
            ExprKind::Break { target, value } => {
                self.text("break");
                self.target(*target);
                if let Some(value) = value {
                    self.text(" ");
                    self.expr(*value, 0);
                }
            }
            ExprKind::Continue { target } => {
                self.text("continue");
                self.target(*target);
            }
            ExprKind::Return(None) => self.text("return"),
            ExprKind::Return(Some(value)) => {
                self.text("return ");
                self.expr(*value, 0);
            }
            ExprKind::Block { stmts, tail } => self.block(stmts, *tail),
            ExprKind::Panic(text) => {
                self.text("panic!(");
                self.quoted("", *text);
                self.text(")");
            }
            ExprKind::Error => self.text("error"),
        }
    }

    /// Prints the label of a loop, if it needs one.
    fn label(&mut self, id: LoopId) {
        if self.labelled.contains(&id) {
            self.text(&format!("'{}: ", id.index()));
        }
    }

    fn loop_body(&mut self, id: LoopId, body: ExprId) {
        self.loops.push(id);
        self.branch(body);
        self.loops.pop();
    }

    /// Prints which loop a `break` or `continue` belongs to, unless it is the innermost one.
    fn target(&mut self, target: LoopId) {
        if self.loops.last() != Some(&target) {
            self.text(&format!(" '{}", target.index()));
        }
    }

    fn arms(&mut self, arms: &[Arm]) {
        if arms.is_empty() {
            self.text(" { }");
            return;
        }
        self.text(" {");
        self.indent += 1;
        for Arm { pattern, guard, body } in arms {
            self.new_line();
            self.pattern(pattern);
            if let Some(guard) = guard {
                self.text(" if ");
                self.expr(*guard, 0);
            }
            self.text(" => ");
            self.expr(*body, 0);
            if !self.body.is_block(*body) {
                self.text(",");
            }
        }
        self.indent -= 1;
        self.new_line();
        self.text("}");
    }

    fn pattern(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatternKind::Any => self.text("_"),
            PatternKind::Bind(local) => {
                self.text(if self.body.locals[*local].mutable { "mut " } else { "" });
                self.local(*local);
            }
            PatternKind::Literal(literal) => self.expr(*literal, 0),
            PatternKind::Range(from, to) => {
                self.expr(*from, 0);
                self.text("..=");
                self.expr(*to, 0);
            }
            PatternKind::Pointer(inner) => {
                let needs_parentheses = matches!(inner.kind, PatternKind::Or(_));
                self.text(if needs_parentheses { "&(" } else { "&" });
                self.pattern(inner);
                self.text(if needs_parentheses { ")" } else { "" });
            }
            PatternKind::Tuple(parts) => {
                self.text("(");
                self.patterns(parts.iter(), ", ");
                self.text(if parts.len() == 1 { ",)" } else { ")" });
            }
            PatternKind::Adt { adt, variant, fields } => self.adt_pattern(*adt, *variant, fields),
            PatternKind::Or(alternatives) => self.patterns(alternatives.iter(), " | "),
            PatternKind::Error(_) => self.text("error"),
        }
    }

    fn patterns<'p>(&mut self, patterns: impl Iterator<Item = &'p Pattern>, separator: &str) {
        for (index, pattern) in patterns.enumerate() {
            self.text(if index == 0 { "" } else { separator });
            self.pattern(pattern);
        }
    }

    fn adt_pattern(&mut self, adt: AdtId, variant: u32, fields: &[(u32, Pattern)]) {
        let path = self.program.variant_name(adt, variant, self.names);
        let adt = &self.program.adts[adt];
        self.text(&path);
        let variant = &adt.variants[variant as usize];
        match variant.shape {
            Shape::Unit => {}
            Shape::Tuple => {
                self.text("(");
                self.patterns(fields.iter().map(|(_, pattern)| pattern), ", ");
                self.text(")");
            }
            Shape::Named => {
                self.text(" { ");
                for (index, pattern) in fields {
                    if let Some(name) = variant.fields[*index as usize].name {
                        self.text(self.names.get(name.name));
                        self.text(": ");
                    }
                    self.pattern(pattern);
                    self.text(", ");
                }
                if fields.len() < variant.fields.len() {
                    self.text("..");
                } else if !fields.is_empty() {
                    self.out.truncate(self.out.len() - 2);
                }
                self.text(if fields.is_empty() && variant.fields.is_empty() { "}" } else { " }" });
            }
        }
    }

    fn ty(&mut self, id: TypeRefId) {
        self.out.push_str(&self.program.type_name(id, self.names));
    }

    /// Prints values in parentheses.
    fn list(&mut self, values: impl Iterator<Item = ExprId>) {
        self.text("(");
        self.separated(values);
        self.text(")");
    }

    fn separated(&mut self, values: impl Iterator<Item = ExprId>) {
        for (index, value) in values.enumerate() {
            self.text(if index == 0 { "" } else { ", " });
            self.expr(value, 0);
        }
    }

    /// Prints text in quotes, with escapes.
    fn quoted(&mut self, prefix: &str, text: Symbol) {
        let text = self.names.get(text);
        write!(self.out, "{prefix}{text:?}").expect("writing to a string can't fail");
    }

    fn construct(&mut self, adt: AdtId, variant: u32, fields: &[(u32, ExprId)]) {
        let path = self.program.variant_name(adt, variant, self.names);
        let adt = &self.program.adts[adt];
        self.text(&path);
        let variant = &adt.variants[variant as usize];
        match variant.shape {
            Shape::Unit => {}
            Shape::Tuple => self.list(fields.iter().map(|(_, value)| *value)),
            Shape::Named => {
                self.text(" {");
                for (position, (index, value)) in fields.iter().enumerate() {
                    self.text(if position == 0 { " " } else { ", " });
                    if let Some(name) = variant.fields[*index as usize].name {
                        self.text(self.names.get(name.name));
                        self.text(": ");
                    }
                    self.expr(*value, 0);
                }
                self.text(" }");
            }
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

/// Finds the loops that a `break` or `continue` in an inner loop belongs to. `innermost` is the loop around `id`.
fn find_labelled_loops(body: &Body, id: ExprId, innermost: Option<LoopId>, found: &mut FxHashSet<LoopId>) {
    let kind = &body.exprs[id].kind;
    if let ExprKind::Break { target, .. } | ExprKind::Continue { target } = kind
        && innermost != Some(*target)
    {
        found.insert(*target);
    }
    let repeated = kind.as_loop();
    kind.for_each_child(|child| {
        let entered = repeated.filter(|(_, body)| *body == child);
        find_labelled_loops(body, child, entered.map(|(id, _)| id).or(innermost), found);
    });
}

/// Whether a statement of this kind needs no `;`.
fn ends_itself(kind: &ExprKind) -> bool {
    use ExprKind::*;
    matches!(kind, If { .. } | Match { .. } | Loop { .. } | For { .. } | Block { .. })
}

fn precedence(kind: &ExprKind) -> u8 {
    match kind {
        ExprKind::Let { .. }
        | ExprKind::Assign { .. }
        | ExprKind::AssignOp { .. }
        | ExprKind::If { .. }
        | ExprKind::Match { .. }
        | ExprKind::Loop { .. }
        | ExprKind::For { .. }
        | ExprKind::Return(_)
        | ExprKind::Break { value: Some(_), .. }
        | ExprKind::Block { .. } => 0,
        ExprKind::Binary { op, .. } => op.precedence(),
        ExprKind::Cast { .. } => CAST,
        ExprKind::Unary { .. } | ExprKind::AddressOf(_) | ExprKind::Slice { .. } | ExprKind::Deref(_) => {
            UNARY
        }
        ExprKind::Call { .. }
        | ExprKind::MethodCall { .. }
        | ExprKind::Field { .. }
        | ExprKind::Index { .. } => CALL,
        ExprKind::Int { .. }
        | ExprKind::Float { .. }
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_)
        | ExprKind::CStr(_)
        | ExprKind::Local(_)
        | ExprKind::Const(_)
        | ExprKind::Static(_)
        | ExprKind::Fn(_)
        | ExprKind::TypeMember { .. }
        | ExprKind::Construct { .. }
        | ExprKind::Tuple(_)
        | ExprKind::Array(_)
        | ExprKind::Repeat { .. }
        | ExprKind::Break { value: None, .. }
        | ExprKind::Continue { .. }
        | ExprKind::Panic(_)
        | ExprKind::Error => ATOM,
    }
}
