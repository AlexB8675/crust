//! The types of loops and of the values that leave them.

use crust_hir::{ExprId, ForValues, LoopId, LoopSource, Pattern};

use crate::check::{Because, Checker, Expected, Needs};
use crate::infer::{Kind, Look};
use crate::types::{Type, TypeId, TypeStore};

/// What is known about a loop while its body is checked.
#[derive(Clone, Copy)]
pub(crate) struct LoopType {
    id: LoopId,
    /// The type that its value needs to have outside of it, if anything says so.
    expected: Option<Expected>,
    /// The type of the values so far, and where it comes from. Those that never arrive don't count.
    found: Option<Expected>,
    has_error: bool,
    /// Whether the loop is in code that nothing reaches, inside of the next loop around it.
    is_unreachable: bool,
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
        let has_value = source == LoopSource::Loop;
        let LoopType { found, has_error, .. } = self.loop_body(loop_id, body, expected.filter(|_| has_value));
        if !has_value {
            return self.fit(id, TypeId::UNIT, expected);
        }
        self.diverges |= found.is_none() && !has_error;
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
                self.for_values.insert(id, ty);
                let is_from_end = self.type_of(from) == TypeId::NEVER;
                self.matched(ty, Because::Place(if is_from_end { to } else { from }))
            }
            ForValues::Each(values) => {
                let all = self.expr(values, None);
                let one = self.one_of(values, all);
                self.for_values.insert(id, one);
                self.matched(one, Because::Each(values, one))
            }
        };
        self.pattern_for_all(id, pattern, matched);
        self.loop_body(loop_id, body, None);
    }

    /// The type of what a `for` takes out of `values` in a round.
    fn one_of(&mut self, values: ExprId, all: TypeId) -> TypeId {
        let (open, pointer) = match self.infer.look(all) {
            Look::Known(Type::Array { of, .. }) => return of,
            Look::Known(Type::Error | Type::Never) => return all,
            Look::Known(Type::Slice { of, mutable }) => (None, Some((of, mutable))),
            Look::Known(Type::Pointer { to, mutable }) => match self.infer.look(to) {
                Look::Known(Type::Array { of, .. }) => (None, Some((of, mutable))),
                Look::Known(Type::Error) => return TypeId::ERROR,
                Look::Open(Kind::Any | Kind::Diverging) => (Some(to), None),
                _ => (None, None),
            },
            Look::Open(Kind::Any | Kind::Diverging) => (Some(all), None),
            _ => (None, None),
        };
        match (open, pointer) {
            (_, Some((to, mutable))) => return self.infer.types.intern(Type::Pointer { to, mutable }),
            (Some(open), _) => {
                self.not_known_yet(values, "its type is needed here", "*[i32]");
                self.infer.unify(open, TypeId::ERROR);
            }
            _ => self.not_a_list(values, all),
        }
        TypeId::ERROR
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

    /// Checks what a loop repeats. Returns what is known about its value then. Afterwards, `diverges` is as before.
    fn loop_body(&mut self, id: LoopId, body: ExprId, expected: Option<Expected>) -> LoopType {
        // The types in there are the same whether the loop is ever reached or not.
        let is_unreachable = std::mem::replace(&mut self.diverges, false);
        self.loops.push(LoopType { id, expected, found: None, has_error: false, is_unreachable });
        self.expr(body, Some(Expected { ty: TypeId::UNIT, because: Because::Always }));
        self.diverges = is_unreachable;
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
                let mut ty = self.expr(value, needed);
                if needed.is_none() {
                    // There can be a `break` for the same loop inside of the value, and it comes first.
                    ty = self.fit(value, ty, self.loops[index].found);
                    self.exprs[value] = ty;
                }
                // What this statement creates is gone after it.
                self.check_kept_addresses(value);
                (ty, Because::SameAs(self.value_of(value)))
            }
            None => (self.break_without_value(id, needed), Because::Break(self.body.exprs[id].span)),
        };
        let never_arrives = self.diverges || self.loops[index + 1..].iter().any(|inner| inner.is_unreachable);
        if never_arrives {
            return;
        }
        let found = self.loops[index].found;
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
