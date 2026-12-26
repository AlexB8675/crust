//! The wording of type errors.

mod arrays;
mod changes;
mod constants;
mod members;
mod patterns;

pub use changes::{VariableKind, change_of_immutable};
pub(crate) use constants::{needs_itself, not_constant};
pub(crate) use members::{declared_differently, not_for_c};

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::{AdtKind, ExprId, ExprKind};
use crust_resolve::FnId;
use crust_source::{Ident, Span};

use crate::check::{Because, Checker, Expected, Needs, larger_type};
use crate::infer::{Kind, Look};
use crate::pointers::{Access, Variable};
use crate::types::{MAX_TYPE_DEPTH, Type, TypeId, TypeStore};

impl Checker<'_> {
    fn span(&self, id: ExprId) -> Span {
        self.body.exprs[id].span
    }

    /// The type as it is written in the source. A part that isn't known yet is `_`.
    fn name_of(&self, ty: TypeId) -> String {
        self.infer.name(ty)
    }

    /// How a message refers to a type.
    fn describe(&mut self, ty: TypeId) -> String {
        match self.infer.look(ty) {
            Look::Known(Type::Never) => "something that never has a value".into(),
            Look::Known(_) => format!("`{}`", self.name_of(ty)),
            Look::Open(Kind::Int) => "a whole number".into(),
            Look::Open(Kind::Float) => "a number with a decimal point".into(),
            Look::Open(Kind::Any | Kind::Diverging) => "an unknown type".into(),
        }
    }

    /// Adds the place that explains why a type is needed.
    fn explain(&mut self, diagnostic: Diagnostic, expected: Expected) -> Diagnostic {
        let ty = self.describe(expected.ty);
        match expected.because {
            Because::Always => diagnostic,
            Because::Declared(span) => diagnostic.also(span, format!("expected {ty} because of this")),
            Because::SameAs(other) | Because::Place(other) => {
                let ty = self.describe(self.type_of(other));
                diagnostic.also(self.span(other), format!("this is {ty}"))
            }
            Because::Each(values, one) => {
                let one = self.describe(one);
                diagnostic.also(self.span(values), format!("each round gets {one} from this"))
            }
            Because::Variable(span) => diagnostic.also(span, format!("this variable is {ty}")),
            Because::NoReturnType(span) => diagnostic.also(span, "this function returns nothing"),
            Because::Break(span) => diagnostic.also(span, "this `break` has no value"),
        }
    }

    pub fn mismatch(&mut self, id: ExprId, found: TypeId, expected: Expected) {
        if self.infer.has_error(found) || self.infer.has_error(expected.ty) {
            return;
        }
        let (found_name, expected_name) = (self.describe(found), self.describe(expected.ty));
        let message = format!("expected {expected_name}, found {found_name}");
        let diagnostic =
            Diagnostic::error(Code::E0300, self.span(id), message).label(format!("this is {found_name}"));
        let mut diagnostic = self.explain(diagnostic, expected);
        diagnostic.help = self.how_to_fit(id, found, expected);
        self.out.push(diagnostic);
    }

    /// Suggests a way to give an expression the expected type.
    fn how_to_fit(&mut self, id: ExprId, found: TypeId, expected: Expected) -> Option<String> {
        let help = self.how_to_fit_slice(id, found, expected.ty);
        if let Some(help) = help.or_else(|| self.how_to_fit_pointer(id, found, expected.ty)) {
            return Some(help);
        }
        let kinds = (&self.body.exprs[id].kind, self.infer.look(found), self.infer.look(expected.ty));
        match kinds {
            (ExprKind::Assign { .. }, _, _) if expected.ty == TypeId::BOOL => {
                Some("write `==` to compare".into())
            }
            (ExprKind::Loop { body, .. }, _, _) if self.repeats_always(*body) => {
                Some("write `loop { … }`, which only ends with a `break`".into())
            }
            (ExprKind::Int { value, .. }, Look::Open(..), Look::Known(Type::Float(_))) => {
                Some(format!("write `{value}.0`"))
            }
            (_, Look::Known(from), Look::Known(to)) if from.is_number() && to.is_number() => {
                Some(match expected.because {
                    // Convert the smaller of two operands, so that nothing is lost.
                    Because::SameAs(other) if size(from) > size(to) => self.conversion(other, found),
                    _ => self.conversion(id, expected.ty),
                })
            }
            (_, found_kind, _) => match (expected.because, found_kind) {
                (Because::NoReturnType(_), Look::Known(_)) => {
                    Some(format!("give the function a return type: `-> {}`", self.name_of(found)))
                }
                (Because::NoReturnType(_), Look::Open(..)) => Some("give the function a return type".into()),
                _ => None,
            },
        }
    }

    /// Suggests a `let mut`, a conversion, a `*` or a `&`.
    fn how_to_fit_pointer(&mut self, id: ExprId, found: TypeId, expected: TypeId) -> Option<String> {
        let (from, to) = (self.pointer(found), self.pointer(expected));
        if let (Some((from, false)), Some((to, true))) = (from, to)
            && let ExprKind::AddressOf(place) = self.body.exprs[id].kind
            && let Access::Variable(variable) = self.access(place)
            && self.infer.could_unify(from, to)
        {
            return Some(self.how_to_make_mutable(variable));
        }
        let variable = self.named_variable(id);
        match (from, to, variable) {
            (Some(_), Some(_), _) => Some(self.conversion(id, expected)),
            (Some((to, _)), None, _) if self.infer.could_unify(to, expected) => Some(match variable {
                Some(_) => format!("write `*{}` for the value it points to", self.name_or(id, "")),
                None => "write `*` in front of it for the value it points to".into(),
            }),
            (None, Some((to, needs_mutable)), Some(variable)) if self.infer.could_unify(found, to) => {
                Some(self.how_to_take_address(id, variable, needs_mutable))
            }
            _ => None,
        }
    }

    /// Suggests `&` for the variable that `id` names.
    fn how_to_take_address(&mut self, id: ExprId, variable: Variable, needs_mutable: bool) -> String {
        let name = self.name_or(id, "");
        match self.can_change(variable) || !needs_mutable {
            true => format!("take its address with `&{name}`"),
            false => format!("{}, and take its address with `&{name}`", self.how_to_make_mutable(variable)),
        }
    }

    fn conversion(&mut self, id: ExprId, to: TypeId) -> String {
        let to = self.name_of(to);
        match self.name_or(id, "").as_str() {
            "" => format!("convert it with `as {to}`"),
            name => format!("convert it with `{name} as {to}`"),
        }
    }

    /// Reports a block that should have a value but ends without one.
    pub fn missing_value(&mut self, block: ExprId, last: Option<ExprId>, expected: Expected) {
        let name = self.describe(expected.ty);
        let last = last.filter(|last| {
            let ty = self.type_of(*last);
            self.infer.look(ty) != Look::Known(Type::Unit) && self.infer.could_unify(ty, expected.ty)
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

    /// Reports a `break` without a value where one is needed.
    pub fn missing_break_value(&mut self, id: ExprId, expected: Expected) {
        let name = self.describe(expected.ty);
        let message = format!("expected {name}, found `()`");
        let diagnostic =
            Diagnostic::error(Code::E0300, self.span(id), message).label("this `break` has no value");
        let diagnostic = self.explain(diagnostic, expected);
        self.out.push(diagnostic);
    }

    /// Whether `body` is that of a `while true`.
    fn repeats_always(&self, body: ExprId) -> bool {
        let kind = |id: ExprId| &self.body.exprs[id].kind;
        matches!(kind(self.value_of(body)), ExprKind::If { cond, .. } if matches!(kind(*cond), ExprKind::Bool(true)))
    }

    pub fn function_as_value(&mut self, id: ExprId, function: FnId) {
        let name = self.program.function_name(&self.program.fns[function], self.names);
        self.out.push(
            Diagnostic::error(
                Code::E0300,
                self.span(id),
                format!("expected a value, found the function `{name}`"),
            )
            .help(format!("call it with `{name}()`")),
        );
    }

    /// `takes` and `given` don't count the value that a method is called on.
    pub fn wrong_argument_count(
        &mut self,
        call: ExprId,
        name: &str,
        defined: Option<Span>,
        takes: usize,
        given: usize,
    ) {
        let arguments = if takes == 1 { "argument" } else { "arguments" };
        let were = if given == 1 { "was" } else { "were" };
        let message = format!("`{name}` takes {takes} {arguments}, but {given} {were} given");
        let error = Diagnostic::error(Code::E0301, self.span(call), message);
        self.out.push(match defined {
            Some(at) => error.also(at, "defined here"),
            None => error,
        });
    }

    pub fn not_a_function(&mut self, callee: ExprId, ty: TypeId) {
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

    pub fn wrong_operand(&mut self, op: &str, needs: Needs, ty: TypeId, operand: ExprId) {
        if let Type::Adt(adt) = self.infer.types.get(ty)
            && self.program.adts[adt].kind == AdtKind::Enum
        {
            let help = if self.program.adts[adt].is_plain_enum() {
                format!("write `{} as i32` for the number of its variant", self.name_or(operand, "value"))
            } else {
                "use a `match`, because it has variants with fields".into()
            };
            return self.does_not_work_on(op, ty, operand, help);
        }
        let works_on = match needs {
            Needs::Number => "numbers",
            Needs::SignedNumber => "signed numbers",
            Needs::Sum => "numbers and pointers",
            Needs::Order => "numbers, characters and pointers",
            Needs::Equality => "numbers, characters, text, pointers, `bool`, and enums without fields",
            Needs::Pointer if matches!(self.infer.look(ty), Look::Known(Type::Slice { .. })) => {
                let name = self.name_or(operand, "slice");
                return self.does_not_work_on(
                    op,
                    ty,
                    operand,
                    format!("write `{name}[0]` for the first of its values"),
                );
            }
            Needs::Pointer => "pointers",
            Needs::Integer => "whole numbers",
            Needs::IntegerOrBool => "whole numbers and `bool`",
        };
        self.does_not_work_on(op, ty, operand, format!("`{op}` works on {works_on}"));
    }

    fn does_not_work_on(&mut self, op: &str, ty: TypeId, operand: ExprId, help: String) {
        if self.infer.has_error(ty) {
            return;
        }
        if ty == TypeId::NEVER {
            return self.never_has_a_value(op, operand);
        }
        let ty = self.name_of(ty);
        self.out.push(
            Diagnostic::error(Code::E0305, self.span(operand), format!("`{op}` doesn't work on `{ty}`"))
                .label(format!("this is `{ty}`"))
                .help(help),
        );
    }

    /// Reports an operation on something like `return` or an endless loop.
    pub fn never_has_a_value(&mut self, op: &str, operand: ExprId) {
        let message = format!("`{op}` needs a value, and this never has one");
        self.out.push(
            Diagnostic::error(Code::E0305, self.span(operand), message).label("nothing after this runs"),
        );
    }

    pub fn wrong_cast(&mut self, value: ExprId, from: TypeId, to: TypeId) {
        if self.infer.has_error(from) || self.infer.has_error(to) {
            return;
        }
        let is_test = to == TypeId::BOOL && self.infer.types.get(from).is_number();
        let is_address = match (self.infer.types.get(from), self.infer.types.get(to)) {
            (Type::Pointer { .. }, other) | (other, Type::Pointer { .. }) => matches!(other, Type::Int(_)),
            _ => false,
        };
        let help = match (self.infer.types.get(from), self.infer.types.get(to)) {
            _ if is_test => Some("compare it instead, such as `value != 0`"),
            _ if is_address => Some("convert it to `usize` first"),
            (Type::Int(_), Type::Char) => {
                Some("only a `u8` can become a `char`, so convert it to that first")
            }
            (Type::Str | Type::Slice { .. }, Type::Pointer { .. }) => Some("write `as_ptr()` instead"),
            (Type::Adt(adt), Type::Int(_)) if self.program.adts[adt].kind == AdtKind::Enum => {
                Some("use a `match`, because it has variants with fields")
            }
            (Type::Int(_), Type::Adt(adt)) if self.program.adts[adt].kind == AdtKind::Enum => {
                Some("use a `match`, because not every number has a variant")
            }
            _ => None,
        };
        let (from, to) = (self.name_of(from), self.name_of(to));
        let mut diagnostic = Diagnostic::error(
            Code::E0306,
            self.span(value),
            format!("`{from}` can't be converted to `{to}`"),
        )
        .label(format!("this is `{from}`"));
        diagnostic.help = help.map(Into::into);
        self.out.push(diagnostic);
    }

    pub fn literal_out_of_range(&mut self, literal: ExprId, whole: ExprId, id: TypeId) {
        let (ty, kind) = (self.name_of(id), self.infer.types.get(id));
        let sign = if literal == whole { "" } else { "-" };
        let at = self.span(whole);
        let mut diagnostic = match (&self.body.exprs[literal].kind, kind) {
            (ExprKind::Int { value, .. }, Type::Int(int)) => {
                Diagnostic::error(Code::E0308, at, format!("`{sign}{value}` doesn't fit in `{ty}`"))
                    .label(format!("`{ty}` holds {} to {}", int.min(), int.max()))
            }
            _ => Diagnostic::error(Code::E0308, at, format!("this number is too large for `{ty}`")),
        };
        if let ExprKind::Int { value, suffix: None } = self.body.exprs[literal].kind
            && id == TypeId::I32
            && let Some(larger) = larger_type(value, literal != whole)
        {
            diagnostic = diagnostic.help(format!("write `{sign}{value}{}`", self.name_of(larger)));
        }
        self.out.push(diagnostic);
    }

    /// Reports a number of values to move a pointer by that has the wrong type.
    pub fn wrong_count(&mut self, id: ExprId, ty: TypeId) {
        let found = self.describe(ty);
        let is_int = matches!(self.infer.look(ty), Look::Known(Type::Int(_)));
        let message = format!("expected `usize` or `isize`, found {found}");
        let mut diagnostic =
            Diagnostic::error(Code::E0300, self.span(id), message).label(format!("this is {found}"));
        diagnostic.help = is_int.then(|| self.conversion(id, TypeId::ISIZE));
        self.out.push(diagnostic);
    }

    /// Reports a value whose type is needed before anything has decided it. `example` is a type it could have.
    pub fn not_known_yet(&mut self, id: ExprId, label: &str, example: &str) {
        let mut diagnostic =
            Diagnostic::error(Code::E0304, self.span(id), "the type of this isn't known yet").label(label);
        if let ExprKind::Local(local) = self.body.exprs[id].kind {
            let name = self.names.get(self.body.locals[local].name.name);
            diagnostic = diagnostic.help(format!("write its type, such as `let {name}: {example}`"));
        }
        self.out.push(diagnostic);
    }

    pub fn type_too_deep(&mut self, at: Span) {
        self.has_deep_type = true;
        self.out.push(
            Diagnostic::error(Code::E0105, at, "the type of this is nested too deeply")
                .label(format!("more than {MAX_TYPE_DEPTH} levels")),
        );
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
