//! Errors about changing something that can't change, and about addresses that are kept too long.

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::{ExprId, ExprKind, LocalId};
use crust_resolve::ConstId;
use crust_source::{Id, Ident, Interner, Span, Symbol};

use crate::check::Checker;
use crate::pointers::Variable;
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
        VariableKind::Local | VariableKind::Static => "declared here without `mut`",
        VariableKind::Parameter { .. } => "a parameter",
    };
    let help = how_to_make_mutable(variable, kind, names);
    Diagnostic::error(Code::E0307, at, message).label(label).also(variable.span, declared).help(help)
}

#[derive(Clone, Copy)]
pub enum VariableKind {
    Local,
    /// A global variable.
    Static,
    Parameter {
        is_pointer: bool,
    },
}

fn how_to_make_mutable(variable: Ident, kind: VariableKind, names: &Interner) -> String {
    let name = names.get(variable.name);
    match kind {
        VariableKind::Local => format!("declare it as `mut {name}`"),
        VariableKind::Static => format!("write `static mut {name}`"),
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
        match local.index() < self.param_count {
            true => VariableKind::Parameter { is_pointer: self.pointer(ty).is_some() },
            false => VariableKind::Local,
        }
    }

    fn name_and_kind(&mut self, variable: Variable) -> (Ident, VariableKind) {
        match variable {
            Variable::Local(local) => (self.body.locals[local].name, self.variable_kind(local)),
            Variable::Static(id) => (self.program.statics[id].name, VariableKind::Static),
        }
    }

    pub fn how_to_make_mutable(&mut self, variable: Variable) -> String {
        let (name, kind) = self.name_and_kind(variable);
        how_to_make_mutable(name, kind, self.names)
    }

    pub fn change_of_immutable(&mut self, at: ExprId, label: String, variable: Variable) {
        let (variable, kind) = self.name_and_kind(variable);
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

    /// Reports that `id`, the address of `place`, is kept.
    pub fn address_of_temporary(&mut self, id: ExprId, place: ExprId) {
        let message = "this points to a value that is gone after this statement";
        let error = Diagnostic::error(Code::E0316, self.span(id), message);
        self.out.push(match self.constant_around(place) {
            Some(constant) => {
                let name = self.names.get(self.program.consts[constant].name.name);
                let help = format!("only a global variable has an address that stays: write `static {name}`");
                error.label("each use of a constant is a new value").help(help)
            }
            None => error
                .label("address of a temporary value")
                .help("store the value in a variable first, and take the address of that"),
        });
    }

    /// The constant that a place is, or is a part of.
    fn constant_around(&self, mut place: ExprId) -> Option<ConstId> {
        loop {
            place = match self.body.exprs[place].kind {
                ExprKind::Const(constant) => return Some(constant),
                ExprKind::Field { base, .. } | ExprKind::Index { base, .. } => base,
                _ => return None,
            }
        }
    }
}
