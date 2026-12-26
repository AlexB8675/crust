//! Builds `match`, `if let`, and `let` with a pattern.
//!
//! Every arm becomes a row of tests, or one row for each of its alternatives. The rows are tried from the top. The
//! first test of the first row decides where the program goes on, and the rows below that make the same kind of test
//! go along: each to the one branch where it can still fit. This stops at the first row that could fit in several
//! branches. That one and those below are tried when a branch has no row left. So each row is placed once, and the
//! code is never larger than the patterns.

use std::collections::VecDeque;

use crust_hir::{Arm, BinaryOp, ExprId, LocalId, MatchSource};
use crust_source::{Id, IdVec, Span, Symbol};
use crust_typeck::{Pattern, PatternKind, Type, TypeId};
use rustc_hash::FxHashMap;

use super::{Builder, slot_of};
use crate::mir::*;

/// A range with more values than this is tested with comparisons. A smaller one becomes cases of a `switch`.
const MOST_CASES: i128 = 64;

/// How many rows are searched for a test that is made anyway. The limit keeps the time linear.
const MOST_COMPARED_ROWS: usize = 256;

crust_source::define_id!(
    /// A part of the matched value that a pattern looks at.
    struct PartId
);

#[derive(Clone, Copy)]
struct Part {
    place: Place,
    ty: TypeId,
}

/// The whole matched value.
const WHOLE: PartId = PartId(0);

/// The parts of the matched value, each stored once.
struct Parts {
    all: IdVec<PartId, Part>,
    inside: FxHashMap<(PartId, Projection), PartId>,
}

/// An arm, or one of its alternatives.
struct Row<'p> {
    /// The tests that are left, in the order of the source, at most one for each part.
    tests: Vec<Test<'p>>,
    /// The variables that get a value once all tests have passed.
    variables: Vec<Variable>,
    goal: Goal,
}

struct Test<'p> {
    part: PartId,
    kind: TestKind<'p>,
}

enum TestKind<'p> {
    /// The value is one of these, in rising order. For an enum, they are variants.
    Cases(Vec<i128>),
    /// The enum is this variant, and its fields fit too.
    Variant(u32, &'p [(u32, Pattern)]),
    /// The value is in this range, which has many values.
    Range(i128, i128),
    Float(f64),
    Text(Symbol),
    /// One of these fits. They define variables, or need more than a `switch`.
    Or(&'p [Pattern]),
}

/// What passing one test says about another one on the same part.
#[derive(Clone, Copy, PartialEq)]
enum Relation {
    Same,
    /// The other one fails.
    Disjoint,
    Unknown,
}

#[derive(Clone, Copy)]
struct Variable {
    local: LocalId,
    part: PartId,
    is_address: bool,
}

/// Where a row leads once it fits.
#[derive(Clone, Copy)]
enum Goal {
    Block(BlockId),
    /// To the guard with this number.
    Guard(usize),
}

/// The condition of an arm.
struct Guard {
    condition: ExprId,
    body: BlockId,
    scope: ScopeId,
    /// Whether it could change the matched value, so that everything known about that is lost.
    may_change: bool,
    /// `None` if only one row leads here.
    shared: Option<SharedGuard>,
}

/// A condition is built once, even if it is tried for several rows.
struct SharedGuard {
    start: BlockId,
    /// Holds the number of the row that led here.
    row: Slot,
    row_count: i128,
    /// Goes back to the rows below that one if the condition is false.
    failed: Option<BlockId>,
}

/// Rows that are tried at the start of a block.
struct Task<'p> {
    block: BlockId,
    rows: VecDeque<Row<'p>>,
    /// Where the program goes on if none of them fits.
    otherwise: BlockId,
}

/// What is known while one `match` is built.
struct Matcher<'p> {
    span: Span,
    parts: Parts,
    guards: Vec<Guard>,
    /// The blocks that are left, from the last one to the first.
    todo: Vec<Task<'p>>,
    /// Where values lead that don't exist.
    unreachable: BlockId,
}

impl<'p> Matcher<'p> {
    /// Whether nothing that is known before a row can be used after it.
    fn may_change_value(&self, row: &Row) -> bool {
        matches!(row.goal, Goal::Guard(guard) if self.guards[guard].may_change)
    }
}

impl Builder<'_> {
    /// Builds a `let` with a pattern that isn't just a name.
    pub(super) fn let_pattern(&mut self, id: ExprId, init: ExprId, span: Span) {
        let body_types = self.body_types;
        let Some(patterns) = body_types.patterns.get(&id) else { return self.expr_into(None, init) };
        let place = self.matched_place(init, false);
        self.whole_pattern(&patterns[0], place, span);
    }

    /// Copies what a pattern takes from a place into its variables. The pattern fits every value.
    pub(super) fn whole_pattern(&mut self, pattern: &Pattern, place: Place, span: Span) {
        if self.current.is_none() {
            return;
        }
        let (mut matcher, next) = (self.matcher(place, span), self.new_block());
        let mut rows = VecDeque::new();
        self.add_rows(&mut matcher.parts, WHOLE, pattern, Goal::Block(next), &mut rows);
        let otherwise = matcher.unreachable;
        self.build_rows(matcher, rows, otherwise);
        self.enter(next);
    }

    /// Builds a `match` or an `if let`. An `if let` without `else` does nothing if its only arm doesn't fit.
    pub(super) fn match_into(
        &mut self,
        target: Option<Place>,
        id: ExprId,
        value: ExprId,
        arms: &[Arm],
        source: MatchSource,
    ) {
        let (body_types, span) = (self.body_types, self.span(id));
        let Some(patterns) = body_types.patterns.get(&id) else { return self.expr_into(None, value) };
        let writes = |arm: &Arm| arm.guard.is_some_and(|guard| self.may_write[guard.index()]);
        let guard_writes: Vec<_> = arms.iter().map(writes).collect();
        let place = self.matched_place(value, guard_writes.contains(&true));
        if self.current.is_none() {
            return;
        }
        let can_change = self.can_change(place) || patterns.iter().any(follows_pointer);

        let mut matcher = self.matcher(place, self.span(value));
        let outer = self.scope;
        let bodies = arms.iter().map(|arm| {
            self.open_scope(&arm.pattern);
            (self.new_block(), std::mem::replace(&mut self.scope, outer))
        });
        let bodies: Vec<_> = bodies.collect();
        let split = patterns.iter().zip(arms).map(|(pattern, arm)| match arm.guard {
            Some(_) => pattern.combinations(),
            None => Vec::new(),
        });
        let split: Vec<_> = split.collect();
        let mut rows = VecDeque::new();
        for (index, arm) in arms.iter().enumerate() {
            let (body, scope) = bodies[index];
            let Some(condition) = arm.guard else {
                let goal = Goal::Block(body);
                self.add_rows(&mut matcher.parts, WHOLE, &patterns[index], goal, &mut rows);
                continue;
            };
            let goal = Goal::Guard(matcher.guards.len());
            let combinations = &split[index];
            matcher.guards.push(Guard {
                condition,
                body,
                scope,
                may_change: can_change && guard_writes[index],
                shared: (combinations.len() > 1).then(|| SharedGuard {
                    start: self.new_block(),
                    row: self.temporary(TypeId::U32),
                    row_count: 0,
                    failed: None,
                }),
            });
            for pattern in combinations {
                rows.extend(self.row(&mut matcher.parts, WHOLE, pattern, goal));
            }
        }

        let end = self.new_block();
        let is_checked = self.options.checks && matcher.guards.iter().any(|guard| guard.may_change);
        let otherwise = match (source, arms) {
            (MatchSource::IfLet, [_]) => end,
            _ if is_checked => self.new_block(),
            _ => matcher.unreachable,
        };
        self.build_rows(matcher, rows, otherwise);
        if is_checked {
            self.enter(otherwise);
            self.panic_unless(Operand::Bool(false), PanicKind::MatchedValueChanged, span);
            self.terminate(TerminatorKind::Unreachable, span);
        }
        // Each body goes right behind its test, and whatever comes after the `match` behind all of them.
        let mut last = self.last;
        for (arm, (body, scope)) in arms.iter().zip(bodies) {
            let test = self.blocks[body].test.unwrap_or(last);
            self.last = test;
            self.enter(body);
            self.scope = scope;
            self.expr_into(target, arm.body);
            self.goto(end, span);
            self.scope = outer;
            if test == last {
                last = self.last;
            }
        }
        self.last = last;
        self.enter(end);
    }

    /// Runs what leads to a matched value, and returns where it lies. `may_write` says whether a condition could
    /// change the way there.
    fn matched_place(&mut self, value: ExprId, may_write: bool) -> Place {
        let place = self.place(value);
        self.mark_read(value);
        self.keep_place(place, self.span(value), may_write)
    }

    fn matcher<'p>(&mut self, place: Place, span: Span) -> Matcher<'p> {
        let whole = Part { place, ty: self.place_type(place) };
        Matcher {
            span,
            parts: Parts { all: [whole].into_iter().collect(), inside: FxHashMap::default() },
            guards: Vec::new(),
            todo: Vec::new(),
            unreachable: self.new_block(),
        }
    }

    /// Adds a row for each alternative of a pattern.
    fn add_rows<'p>(
        &mut self,
        parts: &mut Parts,
        part: PartId,
        pattern: &'p Pattern,
        goal: Goal,
        rows: &mut VecDeque<Row<'p>>,
    ) {
        match &pattern.kind {
            PatternKind::Or(alternatives) => {
                alternatives.iter().for_each(|inner| self.add_rows(parts, part, inner, goal, rows));
            }
            _ => rows.extend(self.row(parts, part, pattern, goal)),
        }
    }

    /// Turns a pattern into a row, or returns `None` if no value fits it.
    fn row<'p>(
        &mut self,
        parts: &mut Parts,
        part: PartId,
        pattern: &'p Pattern,
        goal: Goal,
    ) -> Option<Row<'p>> {
        let mut row = Row { tests: Vec::new(), variables: Vec::new(), goal };
        self.add_tests(parts, part, pattern, &mut row).then_some(row)
    }

    /// Adds what a pattern tests and defines to a row. Returns `false` if no value fits it.
    fn add_tests<'p>(
        &mut self,
        parts: &mut Parts,
        part: PartId,
        pattern: &'p Pattern,
        row: &mut Row<'p>,
    ) -> bool {
        let ty = parts.all[part].ty;
        let count = self.value_count(ty);
        let kind = match &pattern.kind {
            _ if let Some(cases) = cases(pattern) => {
                if cases.is_empty() {
                    return false;
                }
                if cases.len() as i128 == count {
                    return true;
                }
                TestKind::Cases(cases)
            }
            PatternKind::Any => return true,
            PatternKind::Bind { local, is_address } => {
                row.variables.push(Variable { local: *local, part, is_address: *is_address });
                return true;
            }
            PatternKind::Deref(count, inner) => {
                let target = (0..*count).fold(part, |part, _| self.part(parts, part, Projection::Deref));
                return self.add_tests(parts, target, inner, row);
            }
            PatternKind::Fields(fields) => {
                return fields.iter().all(|(index, field)| {
                    let part = self.part(parts, part, Projection::Field(*index));
                    self.add_tests(parts, part, field, row)
                });
            }
            PatternKind::Variant { variant, fields } if count == 1 => {
                return self.add_field_tests(parts, part, *variant, fields, row);
            }
            PatternKind::Range(from, to) if to - from + 1 == count => return true,
            PatternKind::Variant { variant, fields } => TestKind::Variant(*variant, fields),
            PatternKind::Range(from, to) => TestKind::Range(*from, *to),
            PatternKind::Float(value) => TestKind::Float(*value),
            PatternKind::Text(text) => TestKind::Text(*text),
            PatternKind::Or(alternatives) => TestKind::Or(alternatives),
        };
        row.tests.push(Test { part, kind });
        true
    }

    fn add_field_tests<'p>(
        &mut self,
        parts: &mut Parts,
        part: PartId,
        variant: u32,
        fields: &'p [(u32, Pattern)],
        row: &mut Row<'p>,
    ) -> bool {
        fields.iter().all(|(field, pattern)| {
            let part = self.part(parts, part, Projection::VariantField { variant, field: *field });
            self.add_tests(parts, part, pattern, row)
        })
    }

    /// The part one step further.
    fn part(&mut self, parts: &mut Parts, from: PartId, step: Projection) -> PartId {
        if let Some(known) = parts.inside.get(&(from, step)) {
            return *known;
        }
        let Part { place, ty } = parts.all[from];
        let part =
            parts.all.push(Part { place: self.project(place, step), ty: step.leads_to(ty, self.types) });
        parts.inside.insert((from, step), part);
        part
    }

    /// How many values a type has that a `switch` can tell apart: all numbers, or the variants of an enum. 0 for
    /// types that need other tests.
    fn value_count(&self, ty: TypeId) -> i128 {
        match self.types.get(ty) {
            Type::Int(ty) => ty.max() - ty.min() + 1,
            Type::Bool => 2,
            Type::Adt(adt) => self.types.adt(adt).variants.len() as i128,
            _ => 0,
        }
    }

    /// Builds the tests of all rows. If none fits, the program goes on in `otherwise`.
    fn build_rows<'p>(&mut self, mut matcher: Matcher<'p>, rows: VecDeque<Row<'p>>, otherwise: BlockId) {
        let start = self.new_block();
        self.goto(start, matcher.span);
        matcher.todo.push(Task { block: start, rows, otherwise });
        while let Some(Task { block, mut rows, otherwise }) = matcher.todo.pop() {
            self.enter(block);
            if self.current.is_none() {
                continue;
            }
            let Some(mut first) = rows.pop_front() else {
                self.goto(otherwise, matcher.span);
                continue;
            };
            if first.tests.is_empty() {
                self.finish_row(&mut matcher, &first, rows, otherwise);
                continue;
            }
            let test = first.tests.remove(0);
            match test.kind {
                TestKind::Cases(_) | TestKind::Variant(..) => {
                    first.tests.insert(0, test);
                    rows.push_front(first);
                    self.switch(&mut matcher, rows, otherwise);
                }
                TestKind::Range(..) | TestKind::Float(_) | TestKind::Text(_) => {
                    self.condition(&mut matcher, &test, first, rows, otherwise);
                }
                TestKind::Or(alternatives) => {
                    self.alternatives(&mut matcher, (test.part, alternatives), first, rows, otherwise);
                }
            }
        }
    }

    /// The block where the rows are tried that are left, or `otherwise` if there are none.
    fn rest<'p>(
        &mut self,
        matcher: &mut Matcher<'p>,
        rows: VecDeque<Row<'p>>,
        otherwise: BlockId,
    ) -> BlockId {
        if rows.is_empty() {
            return otherwise;
        }
        let block = self.new_block();
        matcher.todo.push(Task { block, rows, otherwise });
        block
    }

    /// Goes on from a row whose tests have all passed. `rows` are those below it.
    fn finish_row<'p>(
        &mut self,
        matcher: &mut Matcher<'p>,
        row: &Row<'p>,
        rows: VecDeque<Row<'p>>,
        otherwise: BlockId,
    ) {
        for variable in &row.variables {
            let Part { place, ty } = matcher.parts.all[variable.part];
            let value = match variable.is_address {
                true => self.address_of_place(place),
                false if ty == TypeId::UNIT => Rvalue::Use(Operand::Unit),
                false => Rvalue::Use(Operand::Copy(place)),
            };
            self.assign(slot_of(variable.local).into(), value, matcher.span);
        }
        let guard = match row.goal {
            Goal::Block(block) => {
                self.blocks[block].test = self.current;
                return self.goto(block, matcher.span);
            }
            Goal::Guard(guard) => guard,
        };
        let rest = self.rest(matcher, rows, otherwise);
        let (span, unreachable) = (matcher.span, matcher.unreachable);
        let Guard { condition, body, scope, ref mut shared, .. } = matcher.guards[guard];
        let Some(shared) = shared else { return self.guard(condition, scope, body, rest) };

        let number = shared.row_count;
        shared.row_count += 1;
        self.assign(shared.row.into(), Rvalue::Use(Operand::Int(number, TypeId::U32)), span);
        self.goto(shared.start, span);
        let failed = *shared.failed.get_or_insert_with(|| {
            let failed = self.new_block();
            self.enter(shared.start);
            self.guard(condition, scope, body, failed);
            self.enter(failed);
            let value = Operand::Copy(shared.row.into());
            self.terminate(TerminatorKind::Switch { value, cases: Vec::new(), otherwise: unreachable }, span);
            failed
        });
        // The condition may never finish, and then nothing goes on from there.
        if let Some(Terminator { kind: TerminatorKind::Switch { cases, .. }, .. }) =
            &mut self.blocks[failed].terminator
        {
            cases.push((number, rest));
            self.blocks[rest].is_target = true;
        }
    }

    /// Builds the condition of an arm, where the variables of its pattern can be used.
    fn guard(&mut self, condition: ExprId, scope: ScopeId, body: BlockId, failed: BlockId) {
        let outer = std::mem::replace(&mut self.scope, scope);
        self.branch(condition, body, failed);
        self.scope = outer;
        self.blocks[body].test = Some(self.last);
    }

    /// Builds a `switch` for the first test of the first row. The rows below that test the same part go along.
    fn switch<'p>(&mut self, matcher: &mut Matcher<'p>, mut rows: VecDeque<Row<'p>>, otherwise: BlockId) {
        let part = rows[0].tests[0].part;
        let mut branches: Vec<(usize, VecDeque<Row>)> = Vec::new();
        // The branch of each case.
        let mut known: FxHashMap<i128, usize> = FxHashMap::default();
        while let Some(row) = rows.front()
            && let Some(at) = row.tests.iter().position(|test| test.part == part)
        {
            let one;
            let cases = match &row.tests[at].kind {
                TestKind::Cases(cases) => &cases[..],
                TestKind::Variant(variant, _) => {
                    one = [i128::from(*variant)];
                    &one
                }
                _ => break,
            };
            let branch = known.get(&cases[0]).copied();
            let is_one_branch = cases.iter().all(|case| known.get(case).copied() == branch);
            if !is_one_branch || branch.is_some_and(|branch| branches[branch].0 != cases.len()) {
                break;
            }
            let branch = branch.unwrap_or_else(|| {
                known.extend(cases.iter().map(|case| (*case, branches.len())));
                branches.push((cases.len(), VecDeque::new()));
                branches.len() - 1
            });
            let mut row = rows.pop_front().expect("it is there");
            let ends_here = matcher.may_change_value(&row);
            let mut after = std::mem::take(&mut row.tests);
            let fits = match after.remove(at).kind {
                TestKind::Variant(variant, fields) => {
                    self.add_field_tests(&mut matcher.parts, part, variant, fields, &mut row)
                }
                _ => true,
            };
            if fits {
                row.tests.append(&mut after);
                branches[branch].1.push_back(row);
            }
            if ends_here {
                break;
            }
        }

        let Part { place, ty } = matcher.parts.all[part];
        let is_complete = known.len() as i128 == self.value_count(ty);
        let rest = self.rest(matcher, rows, otherwise);
        let blocks: Vec<_> = branches.iter().map(|_| self.new_block()).collect();
        let value = match self.types.get(ty) {
            Type::Adt(_) => self.store(Rvalue::VariantOf(place), TypeId::U32, matcher.span),
            _ => Operand::Copy(place),
        };
        let mut cases: Vec<_> = known.into_iter().map(|(case, branch)| (case, blocks[branch])).collect();
        cases.sort_unstable_by_key(|(case, _)| *case);
        let otherwise = if is_complete { matcher.unreachable } else { rest };
        self.terminate(TerminatorKind::Switch { value, cases, otherwise }, matcher.span);
        // The first branch is built first.
        for (block, (_, rows)) in blocks.into_iter().zip(branches).rev() {
            matcher.todo.push(Task { block, rows, otherwise: rest });
        }
    }

    /// Builds a test that passes or fails, for the row `first`. The rows below that make the same test go along.
    fn condition<'p>(
        &mut self,
        matcher: &mut Matcher<'p>,
        test: &Test<'p>,
        first: Row<'p>,
        mut rows: VecDeque<Row<'p>>,
        otherwise: BlockId,
    ) {
        let mut ends_here = matcher.may_change_value(&first);
        let mut passing = VecDeque::from([first]);
        let mut at = 0;
        for _ in 0..MOST_COMPARED_ROWS {
            if ends_here || at == rows.len() {
                break;
            }
            let tests = &rows[at].tests;
            let same = tests.iter().position(|other| other.part == test.part);
            match same.map(|index| (index, test.kind.relation(&tests[index].kind))) {
                // The rows that were skipped are above this one, and must not be tried again after its condition.
                Some((_, Relation::Same)) if at > 0 && matcher.may_change_value(&rows[at]) => break,
                Some((index, Relation::Same)) => {
                    let mut row = rows.remove(at).expect("it is there");
                    row.tests.remove(index);
                    ends_here = matcher.may_change_value(&row);
                    passing.push_back(row);
                }
                Some((_, Relation::Disjoint)) => at += 1,
                Some((_, Relation::Unknown)) | None => break,
            }
        }

        let cond = self.test(matcher.parts.all[test.part], &test.kind, matcher.span);
        let rest = self.rest(matcher, rows, otherwise);
        let then = self.new_block();
        self.terminate(TerminatorKind::If { cond, then, otherwise: rest }, matcher.span);
        matcher.todo.push(Task { block: then, rows: passing, otherwise: rest });
    }

    /// Calculates whether a value passes a test.
    fn test(&mut self, part: Part, kind: &TestKind, span: Span) -> Operand {
        let (value, ty) = (Operand::Copy(part.place), part.ty);
        let passes = match *kind {
            TestKind::Range(from, to) => {
                let (min, max) = match self.types.get(ty) {
                    Type::Int(ty) => (ty.min(), ty.max()),
                    _ => (0, u32::from(char::MAX).into()),
                };
                let end = |value: i128| match self.types.get(ty) {
                    Type::Char => {
                        let value = u32::try_from(value).ok().and_then(char::from_u32);
                        Operand::Char(value.expect("a range of characters starts and ends with one"))
                    }
                    _ => Operand::Int(value, ty),
                };
                let from = (from > min).then(|| Rvalue::Binary(BinaryOp::Ge, value, end(from)));
                let to = (to < max).then(|| Rvalue::Binary(BinaryOp::Le, value, end(to)));
                match (from, to) {
                    (Some(from), Some(to)) => {
                        let from = self.store(from, TypeId::BOOL, span);
                        let to = self.store(to, TypeId::BOOL, span);
                        Rvalue::Binary(BinaryOp::BitAnd, from, to)
                    }
                    (Some(only), None) | (None, Some(only)) => only,
                    (None, None) => Rvalue::Use(Operand::Bool(true)),
                }
            }
            TestKind::Float(number) => Rvalue::Binary(BinaryOp::Eq, value, Operand::Float(number, ty)),
            TestKind::Text(text) => Rvalue::TextEqual(value, Operand::Str(text)),
            TestKind::Cases(_) | TestKind::Variant(..) | TestKind::Or(_) => {
                unreachable!("these have several branches")
            }
        };
        self.store(passes, TypeId::BOOL, span)
    }

    /// Tries the alternatives for one part in turn. All of them lead to one block, which goes on with the row
    /// `first`.
    fn alternatives<'p>(
        &mut self,
        matcher: &mut Matcher<'p>,
        (part, alternatives): (PartId, &'p [Pattern]),
        first: Row<'p>,
        rows: VecDeque<Row<'p>>,
        otherwise: BlockId,
    ) {
        let rest = self.rest(matcher, rows, otherwise);
        let (start, fits) = (self.new_block(), self.new_block());
        self.goto(start, matcher.span);
        let mut rows = VecDeque::new();
        for alternative in alternatives {
            self.add_rows(&mut matcher.parts, part, alternative, Goal::Block(fits), &mut rows);
        }
        matcher.todo.push(Task { block: fits, rows: VecDeque::from([first]), otherwise: rest });
        matcher.todo.push(Task { block: start, rows, otherwise: rest });
    }
}

impl TestKind<'_> {
    /// What is known about another test on the same part once this one has passed.
    fn relation(&self, other: &Self) -> Relation {
        let (is_same, is_disjoint) = match (self, other) {
            (TestKind::Range(from, to), TestKind::Range(other_from, other_to)) => {
                ((from, to) == (other_from, other_to), to < other_from || other_to < from)
            }
            (TestKind::Range(from, to), TestKind::Cases(cases)) => {
                (false, !cases.iter().any(|case| (from..=to).contains(&case)))
            }
            (TestKind::Float(value), TestKind::Float(other)) => (value == other, value != other),
            (TestKind::Text(text), TestKind::Text(other)) => (text == other, text != other),
            _ => (false, false),
        };
        match (is_same, is_disjoint) {
            (true, _) => Relation::Same,
            (_, true) => Relation::Disjoint,
            _ => Relation::Unknown,
        }
    }
}

/// The values that fit a pattern without variables, in rising order. `None` if there are too many, or if it needs
/// more than a `switch`.
fn cases(pattern: &Pattern) -> Option<Vec<i128>> {
    match &pattern.kind {
        PatternKind::Range(from, to) if to - from < MOST_CASES => Some((*from..=*to).collect()),
        PatternKind::Variant { variant, fields } => {
            let fits_all = |(_, field): &(_, Pattern)| matches!(field.kind, PatternKind::Any);
            fields.iter().all(fits_all).then(|| vec![(*variant).into()])
        }
        PatternKind::Or(alternatives) => {
            let mut all = Vec::new();
            for alternative in alternatives {
                all.append(&mut cases(alternative)?);
            }
            all.sort_unstable();
            all.dedup();
            Some(all)
        }
        _ => None,
    }
}

/// Whether a pattern looks at something behind a pointer in the matched value.
fn follows_pointer(pattern: &Pattern) -> bool {
    matches!(pattern.kind, PatternKind::Deref(..)) || pattern.parts().any(follows_pointer)
}
