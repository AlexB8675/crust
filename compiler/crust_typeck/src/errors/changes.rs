//! Errors about changing something that can't change, and about addresses that are kept too long.

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::{ExprId, ExprKind, LocalId};
use crust_source::{Id, Ident, Interner, Span, Symbol};

use crate::check::Checker;
use crate::types::{Type, TypeId, TypeStore};

/// Reports a change of a variable without `mut`. The check for initialization uses this too.
pub fn change_of_immutable(
    message: String,
    at: Span,
    label: impl Into<String>,
    variable: Ident,
    kind: VariableKind,
    names: &Interner,
) -> Diagnostic {
    let declared = match kind {
        VariableKind::Local => "declared here without `mut`",
        VariableKind::Parameter { .. } => "a parameter",
    };
    let help = how_to_make_mutable(variable, kind, names);
    Diagnostic::error(Code::E0307, at, message).label(label).also(variable.span, declared).help(help)
}

#[derive(Clone, Copy)]
pub enum VariableKind {
    Local,
    Parameter { is_pointer: bool },
}

fn how_to_make_mutable(variable: Ident, kind: VariableKind, names: &Interner) -> String {
    let name = names.get(variable.name);
    match kind {
        VariableKind::Local => format!("write `let mut {name}`"),
        VariableKind::Parameter { is_pointer } if variable.name == Symbol::SELF_VALUE => {
            let copy = "copy it first: `let mut copy = self;`";
            if is_pointer {
                copy.into()
            } else {
                format!("write `*self` to change the value itself, or {copy}")
            }
        }
        VariableKind::Parameter { .. } => format!("copy it first: `let mut {name} = {name};`"),
    }
}

impl Checker<'_> {
    fn variable_kind(&mut self, local: LocalId) -> VariableKind {
        let ty = self.local_type(local);
        match local.index() < self.function.params.len() {
            true => VariableKind::Parameter { is_pointer: self.pointer(ty).is_some() },
            false => VariableKind::Local,
        }
    }

    pub fn how_to_make_mutable(&mut self, local: LocalId) -> String {
        let kind = self.variable_kind(local);
        how_to_make_mutable(self.body.locals[local].name, kind, self.names)
    }

    pub fn change_of_immutable(&mut self, at: ExprId, label: String, local: LocalId) {
        let kind = self.variable_kind(local);
        let variable = self.body.locals[local].name;
        let message = format!("`{}` can't be changed", self.names.get(variable.name));
        self.out.push(change_of_immutable(message, self.span(at), label, variable, kind, self.names));
    }

    /// Reports a change through `pointer`, or through the last of several pointers that start there, whose type
    /// is `last`.
    pub fn changed_through_const(&mut self, at: ExprId, label: String, pointer: ExprId, last: TypeId) {
        let last = self.infer.shallow(last);
        let needed = match self.infer.types.get(last) {
            Type::Pointer { to, .. } => Type::Pointer { to, mutable: true },
            Type::Slice { of, .. } => Type::Slice { of, mutable: true },
            other => other,
        };
        let needed = self.infer.types.intern(needed);
        let (ty, needed) = (self.name_of(self.type_of(pointer)), self.name_of(needed));
        let message = "this can't be changed through a `*const` pointer";
        let mut diagnostic = Diagnostic::error(Code::E0315, self.span(at), message).label(label);
        diagnostic.help = Some(format!("only a `{needed}` can change what it points to"));
        if let ExprKind::Local(local) = self.body.exprs[pointer].kind {
            let name = self.body.locals[local].name;
            diagnostic = diagnostic.also(name.span, format!("`{}` is `{ty}`", self.names.get(name.name)));
            if name.name == Symbol::SELF_VALUE {
                diagnostic.help = Some("write `*self`, which can change the value".into());
            }
        }
        self.out.push(diagnostic);
    }

    /// Reports a part of a calculated value on the left side of an assignment.
    pub fn change_of_temporary(&mut self, place: ExprId) {
        self.out.push(
            Diagnostic::error(Code::E0100, self.span(place), "this can't be assigned to")
                .help("only variables and what pointers point to can change"),
        );
    }

    pub fn address_of_temporary(&mut self, id: ExprId) {
        self.out.push(
            Diagnostic::error(
                Code::E0316,
                self.span(id),
                "this points to a value that is gone after this statement",
            )
            .label("address of a temporary value")
            .help("store the value in a variable first, and take the address of that"),
        );
    }
}
