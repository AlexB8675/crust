//! Errors about fields, methods and functions that a type doesn't have.

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::{AdtKind, Shape};
use crust_resolve::{FnId, Search};
use crust_source::{Ident, Interner, Span};

use super::arrays::instead_in_c;
use crate::check::Checker;
use crate::infer::Look;
use crate::members::{Builtin, FoundFunction, Member, Separator};
use crate::types::{Adt, Type, TypeId, TypeStore};

/// The help for a mistake, if it is known without a search.
fn known<'a>(help: impl Into<Option<String>>) -> Search<'a> {
    let help = help.into();
    Box::new(|_| help)
}

impl<'a> Checker<'a> {
    pub fn no_such_field(&mut self, ty: TypeId, name: Ident) {
        let shown = self.names.get(name.name);
        let help = match self.find_visible_function(ty, name) {
            _ if self.find_builtin(ty, name.name).is_some() => known(format!("call it with `{shown}()`")),
            FoundFunction::Usable(function) if self.program.fns[function].has_receiver => {
                known(format!("call it with `{shown}()`"))
            }
            FoundFunction::Usable(function) => known(self.how_to_call(function)),
            FoundFunction::Broken | FoundFunction::Missing => match self.infer.look(ty) {
                Look::Known(Type::Tuple(parts)) => known(numbered_fields(self.infer.types.list(parts).len())),
                Look::Known(Type::Adt(adt)) => match self.infer.types.adt(adt) {
                    Adt { kind: AdtKind::Enum, .. } => {
                        known("a `match` gives the fields of a variant".to_string())
                    }
                    Adt { variants, .. } if variants[0].shape == Shape::Tuple => {
                        known(numbered_fields(variants[0].fields.len()))
                    }
                    _ => self.similar_member(ty, name, Separator::Dot),
                },
                _ => self.similar_member(ty, name, Separator::Dot),
            },
        };
        self.missing_member(ty, "field", name, help);
    }

    pub fn no_such_method(&mut self, ty: TypeId, name: Ident) {
        let help = match self.find_visible_function(ty, name) {
            FoundFunction::Usable(function) => known(self.how_to_call(function)),
            _ if self.has_visible_field(ty, name) => {
                known("it is a field: write it without parentheses".to_string())
            }
            _ => self.similar_member(ty, name, Separator::Dot),
        };
        self.missing_member(ty, "method", name, help);
    }

    pub fn no_such_function(&mut self, ty: TypeId, name: Ident) {
        let help = if self.has_visible_field(ty, name) {
            known(format!("it is a field: use it on a value, as in `a.{}`", self.names.get(name.name)))
        } else {
            self.similar_member(ty, name, Separator::Colons)
        };
        let what = match self.infer.look(ty) {
            Look::Known(Type::Adt(adt)) if self.infer.types.adt(adt).kind == AdtKind::Enum => {
                "variant or function"
            }
            _ => "function",
        };
        self.missing_member(ty, what, name, help);
    }

    fn has_visible_field(&mut self, ty: TypeId, name: Ident) -> bool {
        let field = self.find_field(ty, name.name);
        field.is_some_and(|(index, _)| self.can_use(ty, Member::Field(index)))
    }

    /// Finds a function to suggest, so one that can't be used here doesn't count.
    fn find_visible_function(&mut self, ty: TypeId, name: Ident) -> FoundFunction {
        match self.find_function(ty, name.name) {
            FoundFunction::Usable(function) if !self.can_use(ty, Member::Function(function)) => {
                FoundFunction::Missing
            }
            found => found,
        }
    }

    /// Reports a member that a type doesn't have, unless it may be in an `impl` block that couldn't be read.
    fn missing_member(&mut self, ty: TypeId, what: &str, name: Ident, help: Search<'a>) {
        if let Look::Known(Type::Adt(adt)) = self.infer.look(ty) {
            let module = &self.program.modules.modules[self.program.adts[adt].module];
            if self.program.lost[module.library].may_have(name.name) {
                return;
            }
        }
        let message = format!("{} has no {what} `{}`", self.describe(ty), self.names.get(name.name));
        self.out.push_with_search(Diagnostic::error(Code::E0311, name.span, message), help);
    }

    /// Explains how to call a function that isn't a method.
    fn how_to_call(&self, function: FnId) -> String {
        let function = &self.program.fns[function];
        let owner = self.program.name_in(
            self.body.module,
            function.owner.expect("it was found in a type"),
            self.names,
        );
        let written = format!("{}::{}()", owner.name, self.names.get(function.name.name));
        match owner.missing_use {
            None => format!("it has no `self`: call it with `{written}`"),
            Some(_) => format!("it has no `self`: {}", owner.how_to_write(&written)),
        }
    }

    fn similar_member(&mut self, ty: TypeId, name: Ident, after: Separator) -> Search<'a> {
        let (program, names, members, module) = (self.program, self.names, self.members, self.body.module);
        let written = names.get(name.name);
        match self.infer.look(ty) {
            Look::Known(Type::Adt(adt)) => Box::new(move |suggester| {
                let visible = members.visible(program, module, adt, after);
                let meant = suggester.closest(written, visible.map(|name| names.get(name)))?;
                if after == Separator::Colons && program.adts[adt].kind == AdtKind::Enum {
                    return Some(program.name_in(module, adt, names).did_you_mean(meant));
                }
                Some(format!("did you mean `{meant}`?"))
            }),
            Look::Known(ty) => {
                let all: Vec<_> = Builtin::of(ty).map(Builtin::name).collect();
                Box::new(move |suggester| match (suggester.closest(written, all.iter().copied()), &all[..]) {
                    (Some(meant), _) => Some(format!("did you mean `{meant}`?")),
                    (None, [others @ .., last]) => {
                        let others: Vec<_> = others.iter().map(|name| format!("`{name}()`")).collect();
                        Some(format!("it has {} and `{last}()`", others.join(", ")))
                    }
                    (None, []) => None,
                })
            }
            Look::Open(_) => known(None),
        }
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

/// Reports a C function that another module declares with different types.
pub fn declared_differently(names: &Interner, function: Ident, other: Span) -> Diagnostic {
    let message = format!("the C function `{}` is declared with different types", names.get(function.name));
    Diagnostic::error(Code::E0322, function.span, message)
        .label("this differs from another declaration")
        .also(other, "the other one is here")
        .help("use the same types in both; only what a pointer points to can differ")
}
