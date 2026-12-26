//! Errors and warnings about patterns.

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::{self as hir, ExprId, ExprKind};
use crust_resolve::AdtId;
use crust_source::{Ident, Span};

use crate::check::Checker;
use crate::coverage::{Coverage, Missing};
use crate::infer::{Kind, Look};
use crate::patterns::{Matched, Pattern, PatternKind};
use crate::types::{Type, TypeId};

impl Checker<'_> {
    pub fn pattern_mismatch(&mut self, span: Span, found: TypeId, matched: Matched) {
        self.mismatch_at(span, found, matched, None);
    }

    pub fn literal_mismatch(&mut self, literal: ExprId, found: TypeId, matched: Matched) {
        let wanted = self.infer.look(matched.expected().ty);
        let help = match (&self.body.exprs[literal].kind, wanted) {
            (ExprKind::Int { value, .. }, Look::Known(Type::Float(_))) => Some(format!("write `{value}.0`")),
            _ => None,
        };
        self.mismatch_at(self.span(literal), found, matched, help);
    }

    fn mismatch_at(&mut self, span: Span, found: TypeId, matched: Matched, help: Option<String>) {
        let expected = matched.expected();
        if self.infer.has_error(found) || self.infer.has_error(expected.ty) {
            return;
        }
        let (found, wanted) = (self.describe(found), self.describe(expected.ty));
        let error = Diagnostic::error(Code::E0300, span, format!("expected {wanted}, found {found}"));
        let mut error = self.explain(error.label(format!("this is {found}")), expected);
        error.help = help;
        self.out.push(error);
    }

    pub fn range_of(&mut self, span: Span, ty: TypeId) {
        let ty = self.describe(ty);
        let error = Diagnostic::error(Code::E0300, span, "only whole numbers and characters have ranges");
        self.out.push(
            error.label(format!("this is a range of {ty}")).help("compare it in an `if` after the pattern"),
        );
    }

    pub fn not_a_pointer(&mut self, span: Span, matched: Matched) {
        let ty = self.describe(matched.expected().ty);
        let error = Diagnostic::error(Code::E0300, span, format!("expected {ty}, found a pointer"));
        let error = self.explain(error.label("`&` in a pattern fits a pointer"), matched.expected());
        self.out.push(error.help("leave out the `&`"));
    }

    pub fn unknown_pointer(&mut self, span: Span) {
        let error = Diagnostic::error(Code::E0304, span, "the type of this isn't known yet");
        self.out.push(error.label("used as a pointer here"));
    }

    /// Reports `mut n` for the address of a value.
    pub fn mutable_address(&mut self, span: Span, name: Ident, ty: TypeId) {
        let (name, ty) = (self.names.get(name.name), self.name_of(ty));
        let message = format!("`{name}` is the address of the value here, not a copy that can change");
        let error = Diagnostic::error(Code::E0300, span, message).label(format!("this is `{ty}`"));
        let help = format!("write `&mut {name}` to copy the value, or `{name}` for a pointer to it");
        self.out.push(error.help(help));
    }

    /// Reports a new variable that has the name of a variant.
    pub fn variant_as_variable(&mut self, adt: AdtId, name: Ident) {
        let owner = self.program.name_in(self.body.module, adt, self.names);
        let name_text = self.names.get(name.name);
        let variant = format!("{}::{name_text}", owner.name);
        let message = format!("`{name_text}` is a new variable here, not the variant `{variant}`");
        let error = Diagnostic::error(Code::E0320, name.span, message).label("this fits every value");
        self.out.push(error.help(owner.how_to_write(&variant)));
    }

    /// Reports a value that a `for` can't go through.
    pub fn not_a_list(&mut self, values: ExprId, ty: TypeId) {
        let name = self.describe(ty);
        let error =
            Diagnostic::error(Code::E0323, self.span(values), format!("a `for` can't go through {name}"));
        let error = error.label(format!("this is {name}"));
        let kind = &self.body.exprs[values].kind;
        let number = match kind {
            ExprKind::Int { value, .. } => value.to_string(),
            _ => self.name_or(values, "n"),
        };
        let pointed_to = self.pointer(ty).map(|(to, _)| self.infer.look(to));
        let is_address = matches!(kind, ExprKind::AddressOf(_));
        let help = match (self.infer.look(ty), pointed_to) {
            (Look::Open(Kind::Int) | Look::Known(Type::Int(_)), _) => format!("write `0..{number}` to count"),
            (Look::Known(Type::Str), _) | (_, Some(Look::Known(Type::Str))) => {
                format!("write `{}.as_bytes()` for its bytes", self.name_or(values, "text"))
            }
            (_, Some(Look::Known(Type::Slice { .. } | Type::Pointer { .. }))) if is_address => {
                "leave out the `&`".into()
            }
            (_, Some(Look::Known(Type::Slice { .. } | Type::Pointer { .. }))) => {
                format!("write `*{}` for what it leads to", self.name_or(values, "pointer"))
            }
            (_, Some(_)) => {
                format!("write where the values end, as in `&{}[..3]`", self.name_or(values, "pointer"))
            }
            _ => "it goes through ranges, slices and arrays".into(),
        };
        self.out.push(error.help(help));
    }

    /// Reports an arm with a condition that would have to be tried too often.
    pub fn too_many_combinations(&mut self, span: Span, most: usize) {
        let error =
            Diagnostic::error(Code::E0105, span, "this pattern has too many combinations of alternatives");
        let error = error.label(format!("more than {most}, and the `if` is tried for each"));
        self.out.push(error.help("split the arm into several"));
    }

    /// Reports a value that a `match` or a `let` doesn't cover.
    pub fn report_missing(&mut self, id: ExprId, coverage: &Coverage) {
        let Some(missing) = &coverage.missing else { return };
        let expr = &self.body.exprs[id];
        let (at, is_match) = match &expr.kind {
            ExprKind::Match { value, .. } => (self.span(*value), true),
            ExprKind::Let { pattern, .. } | ExprKind::For { pattern, .. } => (pattern.span, false),
            _ => (expr.span, false),
        };
        let (message, label, help) = match (missing, is_match) {
            (Missing::Unknown, _) => (
                "this `match` is too complicated to check".into(),
                "it could miss a value",
                "add an arm with `_` at the end",
            ),
            (Missing::Value(value), true) => (
                format!("`{value}` is not covered"),
                "every value needs an arm",
                "add an arm for it, or one with `_` for everything that is left",
            ),
            (Missing::Value(value), false) => (
                format!("`{value}` is not covered"),
                "this must fit every value",
                match &expr.kind {
                    ExprKind::For { .. } => "write a name here, and a `match` in the loop",
                    _ => "write `if let` or `match` instead",
                },
            ),
        };
        let mut error = Diagnostic::error(Code::E0313, at, message).label(label).help(help);
        // This was probably meant to be a new variable.
        if let ExprKind::Let { pattern, .. } | ExprKind::For { pattern, .. } = &expr.kind
            && let hir::PatternKind::Literal(literal) = pattern.kind
            && let ExprKind::Const(constant) = self.body.exprs[literal].kind
        {
            let name = self.program.consts[constant].name;
            error = error.also(name.span, format!("`{}` is a constant", self.names.get(name.name)));
            error.help = Some("use another name for a new variable".into());
        }
        self.out.push(error);
    }

    /// Warns about each arm and each alternative that no value gets to.
    pub fn report_never_reached(&mut self, patterns: &[Pattern], coverage: &Coverage) {
        for pattern in patterns {
            coverage.for_each_never_reached(pattern, &mut |unused| {
                let warning = Diagnostic::warning(Code::W0001, unused.span, "this pattern is never reached");
                self.out.push(match empty_range(unused) {
                    Some(range) if range.start == unused.span.start && range.end == unused.span.end => {
                        warning.label("no value is in this range").help("write the smaller value first")
                    }
                    Some(range) => {
                        warning.also(range, "no value is in this range").help("write the smaller value first")
                    }
                    None => warning.label("the patterns before it cover all of its values"),
                });
            });
        }
    }
}

/// Finds a range without values that a value would have to be in to fit the pattern. If there is one in each of
/// several alternatives, this is the first.
fn empty_range(pattern: &Pattern) -> Option<Span> {
    match pattern.kind {
        PatternKind::Range(from, to) => (from > to).then_some(pattern.span),
        PatternKind::Or(ref alternatives) => {
            let ranges: Option<Vec<_>> = alternatives.iter().map(empty_range).collect();
            ranges?.first().copied()
        }
        _ => pattern.parts().find_map(empty_range),
    }
}
