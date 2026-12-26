//! Loops become blocks that lead back.

use crust_hir::{BinaryOp, ExprId, ForValues, LoopId, Pattern, PatternKind};
use crust_source::{Id, Span};
use crust_typeck::TypeId;

use super::{Builder, slot_of};
use crate::mir::*;

/// Where `break` and `continue` lead in one loop.
pub(super) struct LoopBlocks {
    id: LoopId,
    pub next_round: BlockId,
    pub exit: BlockId,
    /// Where the value of the loop goes.
    pub target: Option<Place>,
}

impl Builder<'_> {
    pub(super) fn blocks_of(&self, target: LoopId) -> &LoopBlocks {
        let found = self.loops.iter().rfind(|blocks| blocks.id == target);
        found.expect("lowering reports `break` and `continue` outside their loop")
    }

    /// Builds a loop that only ends with a `break`.
    pub(super) fn loop_into(&mut self, target: Option<Place>, id: LoopId, body: ExprId, span: Span) {
        let (start, exit) = (self.new_block(), self.new_block());
        self.goto(start, span);
        self.enter(start);
        self.round(LoopBlocks { id, next_round: start, exit, target }, body);
        self.goto(start, span);
        self.enter(exit);
    }

    /// Builds what a loop repeats.
    fn round(&mut self, blocks: LoopBlocks, body: ExprId) {
        self.loops.push(blocks);
        self.expr_into(None, body);
        self.loops.pop();
    }

    pub(super) fn for_loop(
        &mut self,
        id: ExprId,
        loop_id: LoopId,
        pattern: &Pattern,
        values: ForValues,
        body: ExprId,
    ) {
        let ForValues::Range { from, to, inclusive } = values else {
            unreachable!("only programs without errors are built")
        };
        // The body could change what the ends are read from. The step relies on ends that stay the same.
        let first = self.operand_before(from, self.may_write[to.index()]);
        let last = self.operand_before(to, self.may_write[body.index()]);
        if self.current.is_none() {
            return;
        }
        let (ty, span) = (self.type_of(from), pattern.span.to(self.span(to)));
        let counter = self.temporary_with(Rvalue::Use(first), ty, span);
        let count = Count { counter, last, inclusive, span };
        self.count(count, loop_id, body, |builder| builder.loop_variables(id, pattern, counter.into(), span));
    }

    /// Runs the body of a loop for each number that `count` has. In each round, `start_round` comes first.
    ///
    /// The counter never goes past the last number. If it did, it could overflow when that is the largest one of its
    /// type. So `a..=b` finds out whether it is there before it counts on.
    fn count(&mut self, count: Count, id: LoopId, body: ExprId, start_round: impl FnOnce(&mut Self)) {
        let Count { counter, last, inclusive, span } = count;
        let [test, round, step, exit] = std::array::from_fn(|_| self.new_block());
        if inclusive {
            self.compare(counter, BinaryOp::Le, last, [round, exit], span);
        } else {
            self.goto(test, span);
            self.enter(test);
            self.compare(counter, BinaryOp::Lt, last, [round, exit], span);
        }
        self.enter(round);
        let outer = self.scope;
        start_round(self);
        self.round(LoopBlocks { id, next_round: step, exit, target: None }, body);
        self.goto(step, span);
        self.scope = outer;
        self.enter(step);
        if inclusive {
            let count_on = self.new_block();
            self.compare(counter, BinaryOp::Eq, last, [exit, count_on], span);
            self.enter(count_on);
        }
        self.assign(counter.into(), Rvalue::Next(Operand::Copy(counter.into())), span);
        self.goto(if inclusive { round } else { test }, span);
        self.enter(exit);
    }

    /// Goes to the first block if the comparison is true, and to the second one if it is false.
    fn compare(
        &mut self,
        left: Slot,
        op: BinaryOp,
        right: Operand,
        [then, otherwise]: [BlockId; 2],
        span: Span,
    ) {
        let cond = self.store(Rvalue::Binary(op, Operand::Copy(left.into()), right), TypeId::BOOL, span);
        self.terminate(TerminatorKind::If { cond, then, otherwise }, span);
    }

    /// Gives the variables of a `for` their values for one round.
    fn loop_variables(&mut self, id: ExprId, pattern: &Pattern, value: Place, span: Span) {
        let body_types = self.body_types;
        if let PatternKind::Bind(local) = pattern.kind {
            self.assign(slot_of(local).into(), Rvalue::Use(Operand::Copy(value)), span);
        } else if let Some(patterns) = body_types.patterns.get(&id) {
            self.whole_pattern(&patterns[0], value, span);
        }
        self.open_scope(pattern);
    }
}

/// How a loop counts, from the value that the counter has at first.
struct Count {
    counter: Slot,
    last: Operand,
    /// Whether the last number is part of it.
    inclusive: bool,
    /// The head of the loop. A debugger stops there in every round.
    span: Span,
}
