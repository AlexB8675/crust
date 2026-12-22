//! The wording of type errors.

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::{ExprId, ExprKind};
use crust_resolve::FnId;
use crust_source::{Ident, Span};

use crate::check::{BOOL, Because, Checker, Expected, Needs, larger_type};
use crate::infer::{Kind, Look, Ty};
use crate::types::{IntType, Type};

impl Checker<'_> {
    fn span(&self, id: ExprId) -> Span {
        self.body.exprs[id].span
    }

    /// How a message refers to a type.
    fn describe(&mut self, ty: Ty) -> String {
        match self.variables.look(ty) {
            Look::Known(ty) => format!("`{ty}`"),
            Look::Open(_, Kind::Int) => "a whole number".into(),
            Look::Open(_, Kind::Float) => "a number with a decimal point".into(),
            Look::Open(_, Kind::Any | Kind::Diverging) => "an unknown type".into(),
        }
    }

    /// Adds the place that explains why a type is needed.
    fn explain(&mut self, diagnostic: Diagnostic, expected: Expected) -> Diagnostic {
        let ty = self.describe(expected.ty);
        match expected.because {
            Because::Always => diagnostic,
            Because::Declared(span) => diagnostic.also(span, format!("expected {ty} because of this")),
            Because::SameAs(other) => diagnostic.also(self.span(other), format!("this is {ty}")),
            Because::Variable(span) => diagnostic.also(span, format!("this variable is {ty}")),
            Because::NoReturnType(span) => diagnostic.also(span, "this function returns nothing"),
        }
    }

    pub fn mismatch(&mut self, id: ExprId, found: Ty, expected: Expected) {
        let (found_name, expected_name) = (self.describe(found), self.describe(expected.ty));
        let message = format!("expected {expected_name}, found {found_name}");
        let diagnostic =
            Diagnostic::error(Code::E0300, self.span(id), message).label(format!("this is {found_name}"));
        let mut diagnostic = self.explain(diagnostic, expected);
        diagnostic.help = self.how_to_fit(id, found, expected);
        self.out.push(diagnostic);
    }

    /// Suggests a way to give an expression the expected type.
    fn how_to_fit(&mut self, id: ExprId, found: Ty, expected: Expected) -> Option<String> {
        let found = self.variables.look(found);
        match (&self.body.exprs[id].kind, found, self.variables.look(expected.ty)) {
            (ExprKind::Assign { .. }, _, _) if expected.ty == BOOL => Some("write `==` to compare".into()),
            (ExprKind::Int { value, .. }, Look::Open(..), Look::Known(Type::Float(_))) => {
                Some(format!("write `{value}.0`"))
            }
            (_, Look::Known(from), Look::Known(to)) if from.is_number() && to.is_number() => {
                Some(match expected.because {
                    // Convert the smaller of two operands, so that nothing is lost.
                    Because::SameAs(other) if size(from) > size(to) => self.conversion(other, from),
                    _ => self.conversion(id, to),
                })
            }
            _ => match (expected.because, found) {
                (Because::NoReturnType(_), Look::Known(ty)) => {
                    Some(format!("give the function a return type: `-> {ty}`"))
                }
                (Because::NoReturnType(_), Look::Open(..)) => Some("give the function a return type".into()),
                _ => None,
            },
        }
    }

    fn conversion(&self, id: ExprId, to: Type) -> String {
        match self.body.exprs[id].kind {
            ExprKind::Local(local) => {
                let name = self.names.get(self.body.locals[local].name.name);
                format!("convert it with `{name} as {to}`")
            }
            _ => format!("convert it with `as {to}`"),
        }
    }

    /// Reports a block that should have a value but ends without one.
    pub fn missing_value(&mut self, block: ExprId, last: Option<ExprId>, expected: Expected) {
        let name = self.describe(expected.ty);
        let last = last.filter(|last| {
            let ty = self.type_of(*last);
            self.variables.look(ty) != Look::Known(Type::Unit) && self.variables.unify(ty, expected.ty)
        });
        let block = self.span(block);
        let end = Span { start: block.end - 1, ..block };
        let (at, label) = match last {
            Some(last) => (self.span(last), "the `;` drops this value"),
            None => (end, "the block ends without a value"),
        };
        let diagnostic =
            Diagnostic::error(Code::E0300, at, format!("expected {name}, found `()`")).label(label);
        let mut diagnostic = self.explain(diagnostic, expected);
        if last.is_some() {
            diagnostic.help = Some("remove the `;` after it".into());
        }
        self.out.push(diagnostic);
    }

    pub fn missing_else(&mut self, id: ExprId, expected: Expected) {
        let name = self.describe(expected.ty);
        let diagnostic =
            Diagnostic::error(Code::E0300, self.span(id), format!("expected {name}, found `()`"))
                .label("without an `else`, this has no value")
                .help("add an `else`");
        let diagnostic = self.explain(diagnostic, expected);
        self.out.push(diagnostic);
    }

    pub fn function_as_value(&mut self, id: ExprId, function: FnId) {
        let name = self.names.get(self.program.fns[function].name.name);
        self.out.push(
            Diagnostic::error(
                Code::E0300,
                self.span(id),
                format!("expected a value, found the function `{name}`"),
            )
            .help(format!("call it with `{name}()`")),
        );
    }

    pub fn wrong_argument_count(&mut self, call: ExprId, function: FnId, given: usize) {
        let called = &self.program.fns[function];
        let (name, takes) = (self.names.get(called.name.name), called.params.len());
        let arguments = if takes == 1 { "argument" } else { "arguments" };
        let were = if given == 1 { "was" } else { "were" };
        let message = format!("`{name}` takes {takes} {arguments}, but {given} {were} given");
        self.out.push(
            Diagnostic::error(Code::E0301, self.span(call), message).also(called.name.span, "defined here"),
        );
    }

    pub fn not_a_function(&mut self, callee: ExprId, ty: Ty) {
        let ty = self.describe(ty);
        self.out.push(
            Diagnostic::error(Code::E0309, self.span(callee), "only functions can be called")
                .label(format!("this is {ty}")),
        );
    }

    pub fn unknown_type(&mut self, local: Ident) {
        let name = self.names.get(local.name);
        self.out.push(
            Diagnostic::error(Code::E0304, local.span, format!("the type of `{name}` can't be worked out"))
                .label("never given a value")
                .help(format!("write its type, such as `let {name}: i32`")),
        );
    }

    pub fn wrong_operand(&mut self, op: &str, needs: Needs, ty: Type, operand: ExprId) {
        let works_on = match needs {
            Needs::Number => "numbers",
            Needs::SignedNumber => "signed numbers",
            Needs::NumberOrBool => "numbers and `bool`",
            Needs::Integer => "whole numbers",
            Needs::IntegerOrBool => "whole numbers and `bool`",
        };
        self.out.push(
            Diagnostic::error(Code::E0305, self.span(operand), format!("`{op}` doesn't work on `{ty}`"))
                .label(format!("this is `{ty}`"))
                .help(format!("`{op}` works on {works_on}")),
        );
    }

    pub fn wrong_cast(&mut self, value: ExprId, from: Type, to: Type) {
        let mut diagnostic = Diagnostic::error(
            Code::E0306,
            self.span(value),
            format!("`{from}` can't be converted to `{to}`"),
        )
        .label(format!("this is `{from}`"));
        if to == Type::Bool && from.is_number() {
            diagnostic = diagnostic.help("compare it instead, such as `value != 0`");
        }
        self.out.push(diagnostic);
    }

    pub fn literal_out_of_range(&mut self, literal: ExprId, whole: ExprId, ty: Type) {
        let sign = if literal == whole { "" } else { "-" };
        let at = self.span(whole);
        let mut diagnostic = match (&self.body.exprs[literal].kind, ty) {
            (ExprKind::Int { value, .. }, Type::Int(int)) => {
                Diagnostic::error(Code::E0308, at, format!("`{sign}{value}` doesn't fit in `{ty}`"))
                    .label(format!("`{ty}` holds {} to {}", int.min(), int.max()))
            }
            _ => Diagnostic::error(Code::E0308, at, format!("this number is too large for `{ty}`")),
        };
        if let ExprKind::Int { value, suffix: None } = self.body.exprs[literal].kind
            && ty == Type::Int(IntType::I32)
            && let Some(larger) = larger_type(value)
        {
            diagnostic =
                diagnostic.help(format!("give it a larger type: `{sign}{value}{}`", Type::Int(larger)));
        }
        self.out.push(diagnostic);
    }
}

/// Orders number types by how much they can hold.
fn size(ty: Type) -> (bool, u32) {
    match ty {
        Type::Int(ty) => (false, ty.bits()),
        Type::Float(ty) => (true, ty.bits()),
        _ => (false, 0),
    }
}
