//! Lowers expressions that make structs, and checks that every field gets one value.

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::AdtId;
use crust_source::{Ident, Span};
use crust_syntax::ast::{self, FieldValue};

use super::Lowerer;
use crate::hir::*;

/// How many missing fields an error lists.
const MOST_NAMES: usize = 3;

impl Lowerer<'_, '_> {
    /// Lowers `P { x: 1 }`. `adt` is `None` if there is no struct with this name, which was reported.
    pub(super) fn struct_literal(
        &mut self,
        adt: Option<AdtId>,
        name: Ident,
        fields: &[FieldValue],
        span: Span,
    ) -> ExprKind {
        let values: Vec<_> = fields.iter().map(|field| self.expr(&field.value)).collect();
        let Some(adt) = adt else { return self.broken(values, span) };
        let adts = self.adts;
        let variant = &adts.all[adt].variants[0];
        if variant.shape == Shape::Tuple {
            let shown = self.names.get(name.name);
            let message = format!("the fields of `{shown}` have no names");
            let error = Diagnostic::error(Code::E0314, name.span, message);
            self.out.push(error.help(format!("write `{shown}(…)`")));
            return self.broken(values, span);
        }

        let mut given: Vec<Option<Span>> = vec![None; variant.fields.len()];
        let mut found = Vec::with_capacity(fields.len());
        let mut is_broken = false;
        for (field, &value) in fields.iter().zip(&values) {
            let Some(&index) = adts.fields.get(&(adt, field.name.name)) else {
                self.unknown_field(name, field.name, &variant.fields);
                is_broken = true;
                continue;
            };
            if let Some(first) = given[index as usize].replace(field.name.span) {
                self.field_given_twice(field.name, first);
                is_broken = true;
            }
            found.push((index, value));
        }
        let missing = variant.fields.iter().zip(&given).filter(|(_, given)| given.is_none());
        let missing: Vec<_> = missing.filter_map(|(field, _)| field.name).collect();
        // A field with a wrong name is probably the missing one.
        if !is_broken && !missing.is_empty() {
            self.missing_fields(name, &missing);
            is_broken = true;
        }
        if is_broken {
            return self.broken(values, span);
        }
        ExprKind::Construct { adt, variant: 0, fields: found }
    }

    /// Lowers `Meters(1.5)`, where `callee` is the name of a struct.
    pub(super) fn tuple_struct(&mut self, adt: AdtId, callee: &ast::Expr, args: &[ast::Expr]) -> ExprKind {
        let values: Vec<_> = args.iter().map(|arg| self.expr(arg)).collect();
        let adts = self.adts;
        let Adt { name, variants } = &adts.all[adt];
        if variants[0].shape != Shape::Tuple {
            self.struct_as_value(adt, callee.span);
            return self.broken(values, callee.span);
        }
        let takes = variants[0].fields.len();
        if values.len() == takes {
            return ExprKind::Construct { adt, variant: 0, fields: (0..).zip(values).collect() };
        }
        // The parser puts an error at the end if it couldn't read all values.
        if !args.last().is_some_and(|arg| matches!(arg.kind, ast::ExprKind::Error)) {
            let noun = if takes == 1 { "value" } else { "values" };
            let were = if values.len() == 1 { "was" } else { "were" };
            let shown = self.names.get(name.name);
            let message = format!("`{shown}` takes {takes} {noun}, but {} {were} given", values.len());
            let error = Diagnostic::error(Code::E0301, callee.span, message);
            self.out.push(error.also(name.span, "defined here"));
        }
        self.broken(values, callee.span)
    }

    /// Lowers the name of a struct that stands alone. That is a value only if the struct has no fields.
    pub(super) fn struct_name(&mut self, adt: AdtId, span: Span) -> ExprKind {
        if self.adts.all[adt].variants[0].shape == Shape::Unit {
            return ExprKind::Construct { adt, variant: 0, fields: Vec::new() };
        }
        self.struct_as_value(adt, span);
        ExprKind::Error
    }

    /// An unknown value that still has the expressions in it, so that they are checked.
    pub(super) fn broken(&mut self, stmts: Vec<ExprId>, span: Span) -> ExprKind {
        let tail = Some(self.push(ExprKind::Error, span));
        ExprKind::Block { stmts, tail }
    }

    fn struct_as_value(&mut self, adt: AdtId, span: Span) {
        let Adt { name, variants } = &self.adts.all[adt];
        let name = self.names.get(name.name);
        let help = match variants[0].shape {
            Shape::Unit => format!("write `{name}`, without parentheses"),
            Shape::Tuple => format!("write `{name}(…)`"),
            Shape::Named => format!("write `{name} {{ … }}`"),
        };
        let message = format!("expected a value, found the struct `{name}`");
        self.out.push(Diagnostic::error(Code::E0300, span, message).help(help));
    }

    fn unknown_field(&mut self, ty: Ident, field: Ident, known: &[Field]) {
        let names = self.names;
        let (ty, wanted) = (names.get(ty.name), names.get(field.name));
        let message = format!("`{ty}` has no field `{wanted}`");
        let mut error = Diagnostic::error(Code::E0311, field.span, message);
        let known = known.iter().filter_map(|field| field.name).map(|name| names.get(name.name));
        error.help = self.suggester.closest(wanted, known).map(|meant| format!("did you mean `{meant}`?"));
        self.out.push(error);
    }

    fn field_given_twice(&mut self, field: Ident, first: Span) {
        let message = format!("the field `{}` has two values", self.names.get(field.name));
        let error = Diagnostic::error(Code::E0314, field.span, message).label("given again here");
        self.out.push(error.also(first, "first given here"));
    }

    fn missing_fields(&mut self, ty: Ident, missing: &[Ident]) {
        let shown = missing.iter().take(MOST_NAMES).map(|name| format!("`{}`", self.names.get(name.name)));
        let mut shown: Vec<_> = shown.collect();
        if missing.len() > MOST_NAMES {
            shown.push(format!("{} more", missing.len() - MOST_NAMES));
        }
        let (last, others) = shown.split_last().expect("something is missing");
        let message = match others {
            [] => format!("the field {last} has no value"),
            _ => format!("the fields {} and {last} have no value", others.join(", ")),
        };
        self.out.push(Diagnostic::error(Code::E0314, ty.span, message).label("missing here"));
    }
}
