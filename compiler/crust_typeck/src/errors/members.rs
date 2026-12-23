//! Errors about fields, methods and functions that a type doesn't have.

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::Shape;
use crust_resolve::FnId;
use crust_source::{Ident, Span};

use super::arrays::instead_in_c;
use crate::check::Checker;
use crate::infer::Look;
use crate::members::{Builtin, FoundFunction};
use crate::types::{Type, TypeId, TypeStore};

impl Checker<'_> {
    pub fn no_such_field(&mut self, ty: TypeId, name: Ident) {
        let shown = self.names.get(name.name);
        let help = match self.find_function(ty, name.name) {
            _ if self.find_builtin(ty, name.name).is_some() => Some(format!("call it with `{shown}()`")),
            FoundFunction::Usable(function) if self.program.fns[function].has_receiver => {
                Some(format!("call it with `{shown}()`"))
            }
            FoundFunction::Usable(function) => Some(self.how_to_call(function)),
            FoundFunction::Broken | FoundFunction::Missing => match self.infer.look(ty) {
                Look::Known(Type::Tuple(parts)) => numbered_fields(self.infer.types.list(parts).len()),
                Look::Known(Type::Adt(adt))
                    if self.infer.types.adt(adt).variants[0].shape == Shape::Tuple =>
                {
                    numbered_fields(self.infer.types.adt(adt).variants[0].fields.len())
                }
                _ => self.similar_member(ty, name, false),
            },
        };
        self.missing_member(ty, "field", name, help);
    }

    pub fn no_such_method(&mut self, ty: TypeId, name: Ident) {
        let help = match self.find_function(ty, name.name) {
            FoundFunction::Usable(function) => Some(self.how_to_call(function)),
            _ if self.find_field(ty, name.name).is_some() => {
                Some("it is a field: write it without parentheses".into())
            }
            _ => self.similar_member(ty, name, false),
        };
        self.missing_member(ty, "method", name, help);
    }

    pub fn no_such_function(&mut self, ty: TypeId, name: Ident) {
        let help = match self.find_field(ty, name.name) {
            Some(_) => {
                Some(format!("it is a field: use it on a value, as in `a.{}`", self.names.get(name.name)))
            }
            None => self.similar_member(ty, name, true),
        };
        self.missing_member(ty, "function", name, help);
    }

    fn missing_member(&mut self, ty: TypeId, what: &str, name: Ident, help: Option<String>) {
        let message = format!("{} has no {what} `{}`", self.describe(ty), self.names.get(name.name));
        let mut error = Diagnostic::error(Code::E0311, name.span, message);
        error.help = help;
        self.out.push(error);
    }

    /// Explains how to call a function that isn't a method.
    fn how_to_call(&self, function: FnId) -> String {
        let name = self.program.function_name(&self.program.fns[function], self.names);
        format!("it has no `self`: call it with `{name}()`")
    }

    fn similar_member(&mut self, ty: TypeId, name: Ident, only_functions: bool) -> Option<String> {
        let (names, members) = (self.names, self.members);
        let written = names.get(name.name);
        let meant = match self.infer.look(ty) {
            Look::Known(Type::Adt(adt)) => {
                let known = members.names(adt, only_functions).map(|name| names.get(name));
                self.suggester.closest(written, known)
            }
            Look::Known(ty) => {
                let closest = self.suggester.closest(written, Builtin::of(ty).map(Builtin::name));
                let all: Vec<_> = Builtin::of(ty).map(|known| format!("`{}()`", known.name())).collect();
                if let (None, [others @ .., last]) = (closest, &all[..]) {
                    return Some(format!("it has {} and {last}", others.join(", ")));
                }
                closest
            }
            Look::Open(_) => None,
        };
        meant.map(|meant| format!("did you mean `{meant}`?"))
    }
}

fn numbered_fields(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("it only has the field `0`".into()),
        2 => Some("it has the fields `0` and `1`".into()),
        _ => Some(format!("it has the fields `0` to `{}`", count - 1)),
    }
}

/// Reports a type that C has no equivalent for.
pub fn not_for_c(name: &str, ty: Type, at: Span) -> Diagnostic {
    Diagnostic::error(Code::E0318, at, format!("a C function can't take or return `{name}`"))
        .help(instead_in_c(ty))
}
