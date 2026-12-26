//! The types of loops and of the values that leave them.

use crust_hir::{ExprId, LoopId, LoopSource};

use crate::check::{Because, Checker, Expected};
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

impl Checker<'_> {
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
        let outside = expected.filter(|_| has_value);
        self.loops.push(LoopType { id: loop_id, expected: outside, found: None, has_error: false });
        self.expr(body, Some(Expected { ty: TypeId::UNIT, because: Because::Always }));
        let LoopType { found, has_error, .. } = self.loops.pop().expect("it was added above");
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
