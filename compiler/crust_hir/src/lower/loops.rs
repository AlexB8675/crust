//! Loops, and which one a `break` or `continue` belongs to.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Id, Ident, Span, Symbol};
use crust_syntax::ast;

use super::Lowerer;
use crate::hir::{ExprId, ExprKind, LoopId, LoopSource};

/// A loop that `break` and `continue` can belong to.
pub(super) struct LoopScope {
    pub id: LoopId,
    label: Option<Symbol>,
    source: LoopSource,
    /// Whether a `break` with a value was reported here. The loop was meant to have a value then.
    has_wrong_value: bool,
}

impl<'p> Lowerer<'_, 'p> {
    /// Lowers what is inside a new loop.
    pub(super) fn enter_loop<T>(
        &mut self,
        label: Option<Ident>,
        source: LoopSource,
        inside: impl FnOnce(&mut Self) -> T,
    ) -> (LoopScope, T) {
        let id = LoopId::from_index(self.loop_count);
        self.loop_count += 1;
        let label = label.map(|label| label.name);
        self.loops.push(LoopScope { id, label, source, has_wrong_value: false });
        let needs_label = std::mem::replace(&mut self.needs_label, false);
        let inside = inside(self);
        self.needs_label = needs_label;
        (self.loops.pop().expect("it was added above"), inside)
    }

    /// Lowers the condition of a `while`.
    pub(super) fn loop_condition(&mut self, cond: &'p ast::Expr) -> ExprId {
        self.needs_label = true;
        let cond = self.expr(cond);
        self.needs_label = false;
        cond
    }

    /// `while cond { … }` becomes `loop { if cond { … } else { break; } }`. `step` makes the `if` from the block that
    /// leaves the loop.
    pub(super) fn while_loop(
        &mut self,
        LoopScope { id, has_wrong_value, .. }: LoopScope,
        span: Span,
        step: impl FnOnce(ExprId) -> ExprKind,
    ) -> ExprKind {
        let leave = self.push(ExprKind::Break { target: id, value: None }, span);
        let leave = self.push(ExprKind::Block { stmts: vec![leave], tail: None }, span);
        let step = self.push(step(leave), span);
        let body = self.push(ExprKind::Block { stmts: Vec::new(), tail: Some(step) }, span);
        let kind = ExprKind::Loop { id, source: LoopSource::While, body };
        if has_wrong_value {
            let repeat = self.push(kind, span);
            return self.broken(vec![repeat], span);
        }
        kind
    }

    pub(super) fn break_loop(
        &mut self,
        label: Option<Ident>,
        value: Option<&'p ast::Expr>,
        span: Span,
    ) -> ExprKind {
        let value = value.map(|value| self.expr(value));
        let Some(scope) = self.find_loop(label, "break", span) else {
            return self.broken(value.into_iter().collect(), span);
        };
        let target = scope.id;
        if scope.source == LoopSource::Loop || value.is_none() {
            return ExprKind::Break { target, value };
        }
        scope.has_wrong_value = true;
        let error = Diagnostic::error(Code::E0324, span, "only a `loop` can have a value");
        let error = error.label("this leaves a `while`");
        self.out.push(
            error.help("a `while` or a `for` can also end without a `break`; use a variable for the value"),
        );
        let leave = self.push(ExprKind::Break { target, value: None }, span);
        ExprKind::Block { stmts: value.into_iter().collect(), tail: Some(leave) }
    }

    /// Finds the loop that a `break` or `continue` belongs to, and reports it if there is none.
    pub(super) fn find_loop(
        &mut self,
        label: Option<Ident>,
        word: &str,
        span: Span,
    ) -> Option<&mut LoopScope> {
        let found = match label {
            Some(label) => self.loops.iter().rposition(|scope| scope.label == Some(label.name)),
            None => self.loops.len().checked_sub(1).filter(|_| !self.needs_label),
        };
        if found.is_none() {
            let error = match label {
                Some(label) => self.unknown_label(label),
                None if self.needs_label => {
                    let message = format!("in the condition of a `while`, `{word}` needs a label");
                    let help =
                        format!("write `{word} 'name`, and `'name:` in front of the loop that is meant");
                    Diagnostic::error(Code::E0203, span, message).help(help)
                }
                None => {
                    let message = format!("`{word}` can only be used inside the body of a loop");
                    Diagnostic::error(Code::E0203, span, message)
                }
            };
            self.out.push(error);
        }
        found.map(|index| &mut self.loops[index])
    }

    fn unknown_label(&self, label: Ident) -> Diagnostic {
        let name = self.names.get(label.name);
        let labels = self.loops.iter().filter_map(|scope| scope.label);
        let mut labels: Vec<_> = labels.map(|label| format!("`'{}`", self.names.get(label))).collect();
        let help = match (labels.pop(), labels.as_slice()) {
            (None, _) if name.chars().count() == 1 => {
                format!("write `'{name}'` for the character, or `'{name}:` in front of a loop")
            }
            (None, _) => format!("write `'{name}:` in front of the loop that is meant"),
            (Some(only), []) => format!("the loop around this is called {only}"),
            (Some(last), others) => {
                format!("the loops around this are called {} and {last}", others.join(", "))
            }
        };
        let message = format!("there is no loop called `'{name}` around this");
        Diagnostic::error(Code::E0213, label.span, message).help(help)
    }
}
