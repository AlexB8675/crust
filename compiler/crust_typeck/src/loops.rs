//! The types of loops and of the values that leave them.

use crust_hir::{ExprId, ForValues, LoopId, LoopSource, Pattern};

use crate::check::{Because, Checker, Expected, Needs};
use crate::types::TypeId;

/// What is known about a loop while its body is checked.
#[derive(Clone, Copy)]
pub(crate) struct LoopType {
    id: LoopId,
    /// The type that its value needs to have outside of it, if anything says so.
    expected: Option<Expected>,
    /// The type of the values so far, and where it comes from. Those that never arrive don't count.
    found: Option<Expected>,
    has_error: bool,
}

impl<'a> Checker<'a> {
    /// Checks a `loop` or a `while`, and returns the type of its value.
    pub fn loop_expr(
        &mut self,
        id: ExprId,
        (loop_id, source): (LoopId, LoopSource),
        body: ExprId,
        expected: Option<Expected>,
    ) -> TypeId {
        let before = self.diverges;
        let has_value = source == LoopSource::Loop;
        let LoopType { found, has_error, .. } = self.loop_body(loop_id, body, expected.filter(|_| has_value));
        if !has_value {
            self.diverges = before;
            return self.fit(id, TypeId::UNIT, expected);
        }
        self.diverges = before || (found.is_none() && !has_error);
        match found {
            _ if has_error => TypeId::ERROR,
            Some(found) => found.ty,
            None => TypeId::NEVER,
        }
    }

    /// Checks a `for`, which has no value.
    pub fn for_loop(
        &mut self,
        id: ExprId,
        loop_id: LoopId,
        pattern: &'a Pattern,
        values: ForValues,
        body: ExprId,
    ) {
        let matched = match values {
            ForValues::Range { from, to, inclusive } => {
                let ty = self.range(from, to, inclusive);
                self.matched(from, ty)
            }
            ForValues::Each(values) => {
                let ty = self.expr(values, None);
                let is_known = !matches!(ty, TypeId::NEVER | TypeId::ERROR);
                if is_known {
                    self.not_a_list(values, ty);
                }
                self.matched(values, if is_known { TypeId::ERROR } else { ty })
            }
        };
        self.pattern_for_all(id, pattern, matched);
        let before = self.diverges;
        self.loop_body(loop_id, body, None);
        self.diverges = before;
    }

    /// Checks the ends of a range, and returns the type that both have.
    fn range(&mut self, from: ExprId, to: ExprId, inclusive: bool) -> TypeId {
        let op = if inclusive { "..=" } else { ".." };
        let first = self.expr(from, None);
        let fits = self.operand(op, Needs::Integer, first, from);
        if fits && first != TypeId::NEVER {
            return match self.expr(to, Some(Expected { ty: first, because: Because::SameAs(from) })) {
                TypeId::ERROR => TypeId::ERROR,
                _ => first,
            };
        }
        let second = self.expr(to, None);
        let both_fit = fits && self.operand(op, Needs::Integer, second, to);
        if both_fit { second } else { TypeId::ERROR }
    }

    /// Checks what a loop repeats. Returns what is known about its value then.
    fn loop_body(&mut self, id: LoopId, body: ExprId, expected: Option<Expected>) -> LoopType {
        self.loops.push(LoopType { id, expected, found: None, has_error: false });
        self.expr(body, Some(Expected { ty: TypeId::UNIT, because: Because::Always }));
        self.loops.pop().expect("it was added above")
    }

    /// Checks the value of a `break`, which must fit those of the others for the same loop.
    pub fn break_expr(&mut self, id: ExprId, target: LoopId, value: Option<ExprId>) {
        let index = self.loops.iter().rposition(|known| known.id == target);
        let index = index.expect("lowering reports a `break` outside its loop");
        let LoopType { expected, found, .. } = self.loops[index];
        let needed = expected.or(found);
        let (ty, because) = match value {
            Some(value) => {
                let ty = self.expr(value, needed);
                // What this statement creates is gone after it.
                self.check_kept_addresses(value);
                (ty, Because::SameAs(self.value_of(value)))
            }
            None => (self.break_without_value(id, needed), Because::Break(self.body.exprs[id].span)),
        };
        if self.diverges {
            return;
        }
        let found = match found {
            _ if ty == TypeId::ERROR => {
                self.loops[index].has_error = true;
                return;
            }
            Some(first) if self.either(first.ty, ty) == first.ty => first,
            _ => Expected { ty, because },
        };
        self.loops[index].found = Some(found);
    }

    fn break_without_value(&mut self, id: ExprId, needed: Option<Expected>) -> TypeId {
        match needed {
            Some(needed) if !self.infer.unify(TypeId::UNIT, needed.ty) => {
                self.missing_break_value(id, needed);
                TypeId::ERROR
            }
            _ => TypeId::UNIT,
        }
    }
}
