//! Lowers slices, ranges and the lengths of arrays.

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::PrimitiveType;
use crust_source::{Id, Span};
use crust_syntax::ast;

use super::Lowerer;
use super::types::TypeLowerer;
use crate::hir::*;

impl<'p> Lowerer<'_, 'p> {
    /// Lowers `&base[from..to]`, or reports `&base[from..=to]`. The range is at `at`.
    pub(super) fn slice(
        &mut self,
        base: &'p ast::Expr,
        from: Option<&'p ast::Expr>,
        to: Option<&'p ast::Expr>,
        inclusive: bool,
        at: Span,
    ) -> ExprKind {
        let base = self.expr(base);
        let (from, to) = (from.map(|from| self.expr(from)), to.map(|to| self.expr(to)));
        if inclusive {
            let error = Diagnostic::error(Code::E0100, at, "a slice always ends before its second number");
            self.out.push(error.help("write `..` and the number after the last one"));
            return self.broken([base].into_iter().chain(from).chain(to).collect(), at);
        }
        ExprKind::Slice { base, from, to }
    }

    /// Reports a range that isn't used to make a slice. `parts` are the expressions in it and beside it.
    pub(super) fn misplaced_range(
        &mut self,
        parts: impl IntoIterator<Item = &'p ast::Expr>,
        at: Span,
    ) -> ExprKind {
        let parts = parts.into_iter().map(|part| self.expr(part)).collect();
        let error = Diagnostic::error(Code::E0100, at, "a range can't be used here");
        self.out.push(error.help("write `&a[1..3]` for a part of an array, a slice or a text"));
        self.broken(parts, at)
    }
}

impl<'p> TypeLowerer<'p> {
    /// The length of an array. One that isn't just a number is lowered later, since it can use everything that the
    /// program defines.
    pub fn length(&mut self, len: &'p ast::Expr) -> Length {
        if let ast::ExprKind::Int { value, suffix } = len.kind
            && suffix.is_none_or(|suffix| self.names.get(suffix) == PrimitiveType::Usize.name())
            && let Ok(value) = u64::try_from(value)
        {
            return Length::Known(value);
        }
        self.lengths.push((self.module, len));
        Length::Calculated(LengthId::from_index(self.lengths.len() - 1))
    }
}
