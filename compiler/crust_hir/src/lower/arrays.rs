//! Lowers slices, ranges and the lengths of arrays.

use crust_diagnostics::{Code, Diagnostic};
use crust_resolve::PrimitiveType;
use crust_source::Span;
use crust_syntax::ast;

use super::Lowerer;
use super::types::TypeLowerer;
use crate::hir::*;

impl Lowerer<'_, '_> {
    /// Lowers `&base[from..to]`, or reports `&base[from..=to]`. The range is at `at`.
    pub(super) fn slice(
        &mut self,
        base: &ast::Expr,
        from: Option<&ast::Expr>,
        to: Option<&ast::Expr>,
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
    pub(super) fn misplaced_range<'e>(
        &mut self,
        parts: impl IntoIterator<Item = &'e ast::Expr>,
        at: Span,
    ) -> ExprKind {
        let parts = parts.into_iter().map(|part| self.expr(part)).collect();
        let error = Diagnostic::error(Code::E0100, at, "a range can't be used here");
        self.out.push(error.help("write `&a[1..3]` for a part of an array, a slice or a text"));
        self.broken(parts, at)
    }
}

impl TypeLowerer<'_> {
    /// The length of an array, or `None` after an error.
    pub fn length(&mut self, len: &ast::Expr) -> Option<u64> {
        let (message, help) = match &len.kind {
            ast::ExprKind::Int { value, suffix: Some(suffix) }
                if self.names.get(*suffix) != PrimitiveType::Usize.name() =>
            {
                ("the length of an array must be a `usize`".into(), Some(format!("write `{value}`")))
            }
            ast::ExprKind::Int { value, .. } => match u64::try_from(*value) {
                Ok(value) => return Some(value),
                Err(_) => (format!("`{value}` is too large for a length"), None),
            },
            ast::ExprKind::Error => return None,
            // An unknown name has been reported.
            ast::ExprKind::Path(_) if self.is_unknown(len.id) => return None,
            _ => ("the length of an array must be a whole number, written out".into(), None),
        };
        let mut error = Diagnostic::error(Code::E0310, len.span, message);
        error.help = help;
        self.errors.push(error);
        None
    }
}
