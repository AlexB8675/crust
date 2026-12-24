//! Errors about arrays, slices, characters and text.

use crust_diagnostics::{Code, Diagnostic};
use crust_hir::{ExprId, ExprKind};

use crate::check::Checker;
use crate::infer::{Kind, Look};
use crate::pointers::{Access, Variable};
use crate::types::{IntType, Type, TypeId};

/// Longer texts are left out of suggestions.
const LONGEST_TEXT: usize = 20;

impl Checker<'_> {
    pub fn cannot_index(&mut self, op: &str, ty: TypeId, base: ExprId) {
        let help = match op {
            "[]" => "`[]` works on arrays, slices and pointers",
            _ => "only arrays, slices, text and pointers have parts",
        };
        self.does_not_work_on(op, ty, base, help.into());
    }

    /// Reports `text[index]`. A character of a text has no fixed size, so there is no quick way to find one.
    pub fn index_of_text(&mut self, base: ExprId, index: ExprId) {
        let index = match &self.body.exprs[index].kind {
            ExprKind::Int { value, .. } => value.to_string(),
            _ => self.name_or(index, "…"),
        };
        let base_name = self.name_or(base, "");
        let help = format!("write `{base_name}.as_bytes()[{index}]` for a byte of the text");
        self.does_not_work_on("[]", TypeId::STR, base, help);
    }

    pub fn slice_without_end(&mut self, base: ExprId) {
        let (ty, name) = (self.describe(self.type_of(base)), self.name_or(base, "pointer"));
        let message = "a pointer doesn't say where its values end";
        self.out.push(
            Diagnostic::error(Code::E0305, self.span(base), message)
                .label(format!("this is {ty}"))
                .help(format!("write where the slice ends, as in `&{name}[..3]`")),
        );
    }

    /// Reports an empty array, when nothing says what it could hold.
    pub fn unknown_element(&mut self, id: ExprId) {
        let message = "the type of this array can't be worked out";
        self.out.push(
            Diagnostic::error(Code::E0304, self.span(id), message)
                .label("it has no values")
                .help("give it a type, as in `let a: [i32; 0] = [];`"),
        );
    }

    /// The name of a variable or a constant, or something else if `id` isn't one.
    pub fn name_or(&self, id: ExprId, other: &str) -> String {
        let name = match self.body.exprs[id].kind {
            ExprKind::Local(local) => self.body.locals[local].name,
            ExprKind::Static(id) => self.program.statics[id].name,
            ExprKind::Const(id) => self.program.consts[id].name,
            _ => return other.into(),
        };
        self.names.get(name.name).into()
    }

    /// The variable that an expression names.
    pub fn named_variable(&self, id: ExprId) -> Option<Variable> {
        match self.body.exprs[id].kind {
            ExprKind::Local(local) => Some(Variable::Local(local)),
            ExprKind::Static(id) => Some(Variable::Static(id)),
            _ => None,
        }
    }

    /// Suggests a way to turn an array, a slice, a character or a text into what is needed.
    pub fn how_to_fit_slice(&mut self, id: ExprId, found: TypeId, expected: TypeId) -> Option<String> {
        let to = match self.infer.look(expected) {
            Look::Known(to) => to,
            Look::Open(_) => return None,
        };
        let from = match self.infer.look(found) {
            Look::Known(from) => from,
            Look::Open(Kind::Int) if to == Type::Char => return Some(self.conversion(id, expected)),
            Look::Open(_) => return None,
        };
        let name = self.name_or(id, "");
        let literal = match self.body.exprs[id].kind {
            ExprKind::Str(text) => Some(self.names.get(text)),
            _ => None,
        };
        Some(match (from, to) {
            (Type::Char, Type::Int(_)) | (Type::Int(IntType::U8), Type::Char) => {
                self.conversion(id, expected)
            }
            (Type::Str, Type::Char) => {
                let mut characters = literal?.chars();
                let (only, None) = (characters.next()?, characters.next()) else { return None };
                format!("write `{only:?}` for a character")
            }
            (Type::Char, Type::Str) => {
                let ExprKind::Char(value) = self.body.exprs[id].kind else { return None };
                format!("write `{:?}` for a text", value.to_string())
            }
            (Type::Str, Type::Pointer { to, mutable: false }) if self.infer.could_unify(to, TypeId::U8) => {
                match literal {
                    Some(text) if text.contains('\0') => {
                        "C would take the zero in it for the end of the text".into()
                    }
                    Some(text) if text.len() <= LONGEST_TEXT => {
                        format!("write `c{text:?}` for text that C can read")
                    }
                    Some(_) => "write a `c` in front of it for text that C can read".into(),
                    None => "C needs a zero byte at the end of a text, which a `str` doesn't have".into(),
                }
            }
            (Type::Str, Type::Slice { of, mutable: false }) if self.infer.could_unify(of, TypeId::U8) => {
                format!("write `{name}.as_bytes()` for its bytes")
            }
            (Type::Slice { of, mutable }, Type::Pointer { to, mutable: needs_mutable })
                if self.infer.could_unify(of, to) =>
            {
                let cast = match needs_mutable && !mutable {
                    true => format!(" as {}", self.name_of(expected)),
                    false => String::new(),
                };
                format!("write `{name}.as_ptr(){cast}` for a pointer to its first value")
            }
            // They only differ in whether the values can be changed.
            (Type::Slice { of: from, .. }, Type::Slice { of: to, .. })
                if self.infer.could_unify(from, to) =>
            {
                let variable = match self.body.exprs[id].kind {
                    ExprKind::Slice { base, .. } => self.accessed_variable(base),
                    _ => None,
                };
                self.how_to_change_through(id, variable, expected)
            }
            (Type::Pointer { to: from, .. }, Type::Slice { of: to, .. }) => match self.infer.look(from) {
                Look::Known(Type::Array { of, .. }) if self.infer.could_unify(of, to) => {
                    let variable = match self.body.exprs[id].kind {
                        ExprKind::AddressOf(place) => match self.access(place) {
                            Access::Variable(variable) => Some(variable),
                            _ => None,
                        },
                        _ => None,
                    };
                    self.how_to_change_through(id, variable, expected)
                }
                _ if self.infer.could_unify(from, to) => {
                    let name = self.name_or(id, "pointer");
                    format!("write how many values it has, as in `&{name}[..3]`")
                }
                _ => return None,
            },
            (Type::Array { of: from, .. }, Type::Slice { of: to, mutable })
                if self.infer.could_unify(from, to) =>
            {
                let Some(variable) = self.named_variable(id) else {
                    return Some("write `&` in front of it for a slice of its values".into());
                };
                self.how_to_take_address(id, variable, mutable)
            }
            _ => return None,
        })
    }

    /// The variable that the values in `base` are a part of.
    fn accessed_variable(&mut self, base: ExprId) -> Option<Variable> {
        match self.access_to_values(base) {
            Access::Variable(variable) => Some(variable),
            _ => None,
        }
    }

    /// Suggests a way to be able to change the values that a slice or pointer leads to.
    fn how_to_change_through(&mut self, id: ExprId, variable: Option<Variable>, needed: TypeId) -> String {
        match variable {
            Some(variable) => self.how_to_make_mutable(variable),
            None => self.conversion(id, needed),
        }
    }
}

/// What a C function can use instead of a type that C doesn't have.
pub fn instead_in_c(ty: Type) -> &'static str {
    match ty {
        Type::Str => "take a `*const u8`, and pass a text such as `c\"abc\"`",
        Type::Slice { .. } => "take a pointer and the number of values",
        Type::Array { .. } => "take a pointer to the first value",
        _ => "use numbers, `bool` or pointers",
    }
}
