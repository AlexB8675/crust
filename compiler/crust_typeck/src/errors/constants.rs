//! Errors about values that aren't constant, and about calculations that always fail.

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::{BinaryOp, Body, ExprId, ExprKind, Program};
use crust_resolve::{ConstId, StaticId};
use crust_source::{Interner, Span, Symbol};

use crate::check::Checker;
use crate::evaluate::Evaluator;
use crate::order::Item;
use crate::types::{IntType, Type, TypeId};

/// How many steps of a circle a message shows.
const MOST_STEPS: usize = 6;

fn error(at: Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::error(Code::E0310, at, message).label("not a constant")
}

/// The result of a function that is called in a constant.
fn result_of_call(at: Span) -> Diagnostic {
    error(at, "the result of a function isn't known while the program is compiled")
}

fn behind_pointer(at: Span) -> Diagnostic {
    error(at, "what a pointer points to isn't known while the program is compiled")
}

/// Finds the first expression that can't be in a constant, whatever its type is.
pub(crate) fn not_constant(body: &Body) -> Option<Diagnostic> {
    let is_allowed = |kind: &ExprKind| match kind {
        ExprKind::MethodCall { name, .. } => name.name == Symbol::LEN,
        ExprKind::Call { .. }
        | ExprKind::Local(_)
        | ExprKind::Let { .. }
        | ExprKind::Deref(_)
        | ExprKind::Assign { .. }
        | ExprKind::AssignOp { .. }
        | ExprKind::Match { .. }
        | ExprKind::Loop { .. }
        | ExprKind::For { .. }
        | ExprKind::Break { .. }
        | ExprKind::Continue { .. }
        | ExprKind::Return(_)
        | ExprKind::Panic(_) => false,
        _ => true,
    };
    let first =
        body.exprs.iter().filter(|expr| !is_allowed(&expr.kind)).min_by_key(|expr| expr.span.start)?;
    let what = match first.kind {
        ExprKind::Call { .. } | ExprKind::MethodCall { .. } => return Some(result_of_call(first.span)),
        ExprKind::Deref(_) => return Some(behind_pointer(first.span)),
        ExprKind::Let { .. } | ExprKind::Local(_) => "variables",
        ExprKind::Match { .. } => "a `match` or an `if let`",
        ExprKind::Loop { .. } | ExprKind::For { .. } | ExprKind::Break { .. } | ExprKind::Continue { .. } => {
            "loops"
        }
        ExprKind::Return(_) => "`return`",
        ExprKind::Panic(_) => "`panic!`",
        _ => "assignments",
    };
    Some(error(first.span, format!("a constant value can't have {what} in it")))
}

/// Reports a circle of things that need each other. Each step is one of them, and where it needs the next one.
pub(crate) fn needs_itself(program: &Program, names: &Interner, steps: &[(Item, Span)]) -> Diagnostic {
    // Starts with a constant, if there is one. A length has no name, so it belongs to what it is in.
    let rank = |item: Item| match item {
        Item::Const(_) => 0,
        Item::StaticType(_) => 1,
        Item::Adt(_) => 2,
        Item::Length(_) => 3,
    };
    let start = (0..steps.len()).min_by_key(|index| rank(steps[*index].0)).unwrap_or(0);
    let mut named: Vec<(String, Span)> = Vec::new();
    for (item, needs_next) in steps[start..].iter().chain(&steps[..start]) {
        let of_type = |name: &str| format!("the type of `{name}`");
        match *item {
            Item::Const(id) => {
                named.push((format!("`{}`", names.get(program.consts[id].name.name)), *needs_next))
            }
            Item::StaticType(id) => {
                named.push((of_type(names.get(program.statics[id].name.name)), *needs_next))
            }
            Item::Adt(id) => named.push((format!("`{}`", program.adt_name(id, names)), *needs_next)),
            Item::Length(_) => {
                if let Some(last) = named.last_mut() {
                    last.1 = *needs_next;
                }
            }
        }
    }
    let first = &named[0];
    let value = if matches!(steps[start].0, Item::Const(_)) { "the value of " } else { "" };
    let error = Diagnostic::error(Code::E0310, first.1, format!("{value}{} needs itself", first.0));
    if named.len() == 1 {
        return error.label("used here");
    }
    let step = |index: usize| {
        let ((name, span), (next, _)) = (&named[index], &named[(index + 1) % named.len()]);
        (*span, format!("{name} needs {next}"))
    };
    let mut error = error.label(step(0).1);
    for index in 1..named.len() {
        let is_last = index + 1 == named.len();
        if index + 1 < MOST_STEPS || is_last {
            let (span, text) = step(index);
            error = error.also(span, text);
        }
    }
    error
}

impl Checker<'_> {
    pub fn call_in_constant(&mut self, call: ExprId) {
        self.out.push(result_of_call(self.span(call)));
    }

    /// Reports a value that a constant takes from behind a pointer.
    pub fn follows_pointer_in_constant(&mut self, pointer: ExprId) {
        self.out.push(behind_pointer(self.span(pointer)));
    }

    /// Reports a constant that can't be a pattern, because its type has no `==`.
    pub fn constant_as_pattern(&mut self, at: ExprId, constant: ConstId, reason: &str) {
        let name = self.names.get(self.program.consts[constant].name.name);
        let message = format!("the constant `{name}` can't be a pattern");
        self.out.push(Diagnostic::error(Code::E0305, self.span(at), message).label(reason));
    }
}

impl Evaluator<'_> {
    fn span(&self, id: ExprId) -> Span {
        self.body.exprs[id].span
    }

    fn name_of(&self, ty: TypeId) -> String {
        self.types.name(ty)
    }

    pub fn reads_static(&mut self, id: ExprId, of: StaticId) {
        let global = &self.program.statics[of];
        let name = self.names.get(global.name.name);
        let message = format!("the value of `{name}` isn't known while the program is compiled");
        let error = error(self.span(id), message).also(global.name.span, "a global variable");
        self.out.push(match global.mutable {
            true => error.help(format!("a constant can only have its address: `&{name}`")),
            false => error.help(format!("write `const {name}` if nothing needs its address")),
        });
    }

    /// Reports `&` in front of something that isn't a global variable.
    pub fn address_of_value(&mut self, id: ExprId) {
        let message = "only global variables have an address while the program is compiled";
        let help = "put the value into a `static`, and take the address of that";
        self.out.push(error(self.span(id), message).help(help));
    }

    /// Reports a calculation with an address, or one that is turned into a number.
    pub fn calculates_with_address(&mut self, id: ExprId) {
        let message = "addresses aren't known as numbers while the program is compiled";
        self.out.push(error(self.span(id), message));
    }

    /// Reports a value that isn't known for a reason that nothing else explains.
    pub fn unknown_value(&mut self, id: ExprId) {
        self.out.push(error(self.span(id), "this value isn't known while the program is compiled"));
    }

    pub fn part_of_text(&mut self, id: ExprId) {
        self.out.push(error(self.span(id), "parts of texts aren't known while the program is compiled"));
    }

    pub fn divides_by_zero(&mut self, id: ExprId, right: ExprId) {
        let error = Diagnostic::error(Code::E0319, self.span(id), "this divides by zero");
        self.out.push(match self.body.exprs[right].kind {
            ExprKind::Int { .. } => error.label("this always fails"),
            _ => error.label("this always fails").also(self.span(right), "this is 0"),
        });
    }

    /// Reports the result of `left op right`, or of `-right` without a left side, that doesn't fit its type.
    pub fn overflows(&mut self, id: ExprId, calculation: String, ty: IntType, help: Option<String>) {
        let name = self.name_of(ty.into());
        let message = format!("`{calculation}` doesn't fit in `{name}`");
        let mut error = Diagnostic::error(Code::E0319, self.span(id), message);
        error = error.label(format!("`{name}` holds {} to {}", ty.min(), ty.max()));
        error.help = help;
        self.out.push(error);
    }

    pub fn shifts_too_far(&mut self, id: ExprId, amount: i128, ty: IntType, help: Option<String>) {
        let name = self.name_of(ty.into());
        let message = format!("this shifts by {amount}, but `{name}` only has {} bits", ty.bits());
        let mut error = Diagnostic::error(Code::E0319, self.span(id), message).label("this always fails");
        error.help = help;
        self.out.push(error);
    }

    pub fn out_of_bounds(&mut self, at: ExprId, what: &str, index: i128, len: u64) {
        let message = format!("{what} {index} is out of bounds for length {len}");
        self.out.push(Diagnostic::error(Code::E0319, self.span(at), message).label("this always fails"));
    }

    pub fn wrong_order(&mut self, at: ExprId, from: i128, to: i128) {
        let message = format!("range start {from} is after its end {to}");
        self.out.push(Diagnostic::error(Code::E0319, self.span(at), message).label("this always fails"));
    }

    /// Suggests a larger type for a calculation whose left side is a number without a type. The result `fits` in it.
    pub fn in_larger_type(
        &self,
        (id, op): (ExprId, BinaryOp),
        (left, right): (ExprId, ExprId),
        fits: impl Fn(IntType) -> bool,
    ) -> Option<String> {
        let ExprKind::Int { value, suffix: None } = self.body.exprs[left].kind else { return None };
        if self.known.exprs[left] != TypeId::I32 {
            return None;
        }
        let needed = match self.cast {
            Some((calculation, to)) if calculation == id => Some(to),
            _ => None,
        };
        let candidates = needed.into_iter().chain([TypeId::I64, TypeId::U64]);
        let ty = candidates.into_iter().find(|ty| match self.types.get(*ty) {
            Type::Int(ty) => ty.bits() > 32 && fits(ty),
            _ => false,
        })?;
        let ty = self.name_of(ty);
        let right = match self.body.exprs[right].kind {
            ExprKind::Int { value, .. } => value.to_string(),
            // Both sides of other calculations have the same type.
            ExprKind::Const(id) if op.is_shift() => self.names.get(self.program.consts[id].name.name).into(),
            _ => return Some(format!("write `{value}{ty}` on the left side")),
        };
        Some(format!("write `{value}{ty} {} {right}`", op.symbol()))
    }
}
