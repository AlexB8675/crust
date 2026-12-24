//! Finds values that no arm of a `match` covers, and patterns that no value gets to.
//!
//! Every arm is a row of tests on parts of the value. The search looks at the first test of the first row and splits
//! the possible values into classes, such as one for each variant. Each class keeps the rows that can still fit, and
//! the search goes on there. Where the first row has no test left, it fits all values that are still possible, and the
//! rows below are never reached. Where no row is left, a value is missing. This is the algorithm from "Warnings for
//! pattern matching" (Maranget, 2007).
//!
//! Many ways through the search often leave the same rows with the same tests. Each such list is looked at once, which
//! keeps the search short for all patterns that people write.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::Range;

use crust_hir::{AdtKind, Shape};
use crust_source::{IdVec, Interner, Symbol};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::patterns::{Pattern, PatternKind};
use crate::types::{Type, TypeId, TypeStore};

/// How many tests are looked at for one `match`. Those that people write need a few thousand at most, but the work can
/// double with every part of the value.
const MOST_STEPS: usize = 1_000_000;

/// The length after which the description of a value is cut.
const LONGEST_VALUE: usize = 160;

/// The numbers of all characters. Those between the two ranges aren't characters.
const CHARS: [(i128, i128); 2] = [(0, 0xD7FF), (0xE000, 0x10_FFFF)];

/// What the search has found out about a `match` or a `let`.
pub(crate) struct Coverage {
    pub missing: Option<Missing>,
    /// The arms and alternatives that some value gets to.
    reached: FxHashSet<*const Pattern>,
    /// Whether the search looked at everything that could reach a pattern.
    is_complete: bool,
}

/// What isn't covered.
pub(crate) enum Missing {
    /// Values that fit this pattern.
    Value(String),
    /// The search took too long.
    Unknown,
}

crust_source::define_id!(
    /// A part of the matched value.
    struct PartId
);

/// A step from a part to one inside it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Step {
    Field { variant: u32, index: u32 },
    Deref,
}

/// An arm, or one of its alternatives, with the tests that are left.
#[derive(Clone)]
struct Row<'p> {
    /// In the order of the source, at most one for each part.
    tests: Vec<(PartId, &'p Pattern)>,
    has_guard: bool,
    /// The arm, and the alternatives that were chosen in it.
    chosen: Vec<&'p Pattern>,
}

impl Row<'_> {
    /// Whether it fits all values that are still possible.
    fn fits_everything(&self) -> bool {
        self.tests.is_empty() && !self.has_guard
    }
}

/// Values of one part between which no test makes a difference.
#[derive(Clone, Copy)]
enum Class {
    /// For several variants that no row mentions, this is the first one.
    Variant(u32),
    Range(i128, i128),
    Float(f64),
    Text(Symbol),
    /// All other numbers or texts.
    Other,
}

/// Something that one way through the search has decided. Each leads to the one before it.
struct Decision {
    part: PartId,
    class: Class,
    before: Option<usize>,
}

/// The rows that could fit after some decisions.
struct Branch<'p> {
    rows: Vec<Row<'p>>,
    decided: Option<usize>,
}

struct Search<'a, 'p, T> {
    types: &'a T,
    names: &'a Interner,
    /// The type of each part that a pattern mentions. The first one is the whole value.
    parts: IdVec<PartId, TypeId>,
    inside: FxHashMap<(PartId, Step), PartId>,
    decisions: Vec<Decision>,
    todo: Vec<Branch<'p>>,
    /// The lists of rows that have been looked at.
    seen: FxHashSet<Vec<usize>>,
    reached: FxHashSet<*const Pattern>,
    steps: usize,
}

impl Coverage {
    /// Looks at the patterns for a value of type `ty`. `has_guard` says which of them have an `if`.
    pub fn check(
        types: &impl TypeStore,
        names: &Interner,
        ty: TypeId,
        patterns: &[Pattern],
        has_guard: &[bool],
    ) -> Self {
        let mut parts = IdVec::new();
        let whole = parts.push(ty);
        let mut search = Search {
            types,
            names,
            parts,
            inside: FxHashMap::default(),
            decisions: Vec::new(),
            todo: Vec::new(),
            seen: FxHashSet::default(),
            reached: FxHashSet::default(),
            steps: 0,
        };
        let mut rows = Vec::with_capacity(patterns.len());
        for (pattern, has_guard) in patterns.iter().zip(has_guard) {
            let mut tests = Vec::new();
            search.add_tests(whole, pattern, &mut tests);
            rows.push(Row { tests, has_guard: *has_guard, chosen: vec![pattern] });
        }
        let is_covered = rows.iter().any(Row::fits_everything) || search.has_no_values(ty);
        search.todo.push(Branch { rows, decided: None });

        let to_reach = patterns.iter().map(count_reachable).sum();
        let mut missing = None;
        while (search.reached.len() < to_reach || (missing.is_none() && !is_covered))
            && let Some(branch) = search.todo.pop()
        {
            let decided = branch.decided;
            if !search.look_at(branch) && missing.is_none() && !is_covered {
                missing = Some(Missing::Value(search.describe(whole, decided)));
            }
            if search.took_too_long() {
                let missing = missing.or((!is_covered).then_some(Missing::Unknown));
                return Self { missing, reached: search.reached, is_complete: false };
            }
        }
        Self { missing, reached: search.reached, is_complete: true }
    }

    /// Calls `report` for this arm if no value gets to it, or else for the alternatives in it that none gets to.
    pub fn for_each_never_reached(&self, arm: &Pattern, report: &mut impl FnMut(&Pattern)) {
        if !self.is_complete {
            return;
        }
        match self.reached.contains(&std::ptr::from_ref(arm)) {
            true => self.never_reached_inside(arm, report),
            false => report(arm),
        }
    }

    fn never_reached_inside(&self, pattern: &Pattern, report: &mut impl FnMut(&Pattern)) {
        match &pattern.kind {
            PatternKind::Or(alternatives) => {
                alternatives.iter().for_each(|inner| self.for_each_never_reached(inner, report));
            }
            _ => pattern.parts().for_each(|inner| self.never_reached_inside(inner, report)),
        }
    }
}

/// How many patterns can be marked as reached: an arm, and all alternatives inside it.
fn count_reachable(arm: &Pattern) -> usize {
    match &arm.kind {
        PatternKind::Or(alternatives) => 1 + alternatives.iter().map(count_reachable).sum::<usize>(),
        // The parts of a pattern are reached together with it.
        _ => 1 + arm.parts().map(|inner| count_reachable(inner) - 1).sum::<usize>(),
    }
}

impl<'p, T: TypeStore> Search<'_, 'p, T> {
    /// If so, the search ends here, whatever it has found.
    fn took_too_long(&self) -> bool {
        self.steps > MOST_STEPS
    }

    /// Whether the type is an enum without variants, or a pointer to one.
    fn has_no_values(&self, mut ty: TypeId) -> bool {
        while let Type::Pointer { to, .. } = self.types.get(ty) {
            ty = to;
        }
        matches!(self.types.get(ty), Type::Adt(adt) if self.types.adt(adt).variants.is_empty())
    }

    /// The part that a step leads to from `from`.
    fn part(&mut self, from: PartId, step: Step) -> PartId {
        if let Some(known) = self.inside.get(&(from, step)) {
            return *known;
        }
        let ty = match (self.types.get(self.parts[from]), step) {
            (Type::Pointer { to, .. }, Step::Deref) => to,
            (Type::Tuple(parts), Step::Field { index, .. }) => self.types.list(parts)[index as usize],
            (Type::Adt(adt), Step::Field { variant, index }) => {
                self.types.adt(adt).variants[variant as usize].fields[index as usize].ty
            }
            (ty, _) => unreachable!("{ty:?} has nothing like that inside it"),
        };
        let part = self.parts.push(ty);
        self.inside.insert((from, step), part);
        part
    }

    /// Adds the tests that a pattern makes on a part of the value.
    fn add_tests(&mut self, part: PartId, pattern: &'p Pattern, tests: &mut Vec<(PartId, &'p Pattern)>) {
        self.steps += 1;
        match &pattern.kind {
            PatternKind::Any | PatternKind::Bind { .. } => {}
            PatternKind::Deref(count, inner) => {
                let part = (0..*count).fold(part, |part, _| self.part(part, Step::Deref));
                self.add_tests(part, inner, tests);
            }
            PatternKind::Fields(fields) => self.add_field_tests(part, 0, fields, tests),
            PatternKind::Variant { variant, fields } if self.variant_count(part) == 1 => {
                self.add_field_tests(part, *variant, fields, tests);
            }
            PatternKind::Variant { .. }
            | PatternKind::Range(..)
            | PatternKind::Float(_)
            | PatternKind::Text(_)
            | PatternKind::Or(_) => tests.push((part, pattern)),
        }
    }

    fn add_field_tests(
        &mut self,
        part: PartId,
        variant: u32,
        fields: &'p [(u32, Pattern)],
        tests: &mut Vec<(PartId, &'p Pattern)>,
    ) {
        for (index, field) in fields {
            let part = self.part(part, Step::Field { variant, index: *index });
            self.add_tests(part, field, tests);
        }
    }

    fn variant_count(&self, part: PartId) -> usize {
        match self.types.get(self.parts[part]) {
            Type::Adt(adt) => self.types.adt(adt).variants.len(),
            _ => 0,
        }
    }

    /// Goes on with one list of rows: finds a row that fits all values, or splits the values into classes that are
    /// looked at later. Returns `false` if no row is left for some values.
    fn look_at(&mut self, Branch { mut rows, decided }: Branch<'p>) -> bool {
        let is_reached = |row: &Row| row.tests.is_empty();
        let with_guards = rows.iter().take_while(|row| is_reached(row) && row.has_guard).count();
        for row in rows.drain(..with_guards) {
            self.reach(&row);
        }
        let Some(first) = rows.first() else { return false };
        let Some(&(part, _)) = first.tests.first() else {
            self.reach(&rows[0]);
            return true;
        };
        if !self.seen.insert(key(&rows)) {
            return true;
        }

        let rows = self.choose_alternatives(part, rows);
        if self.took_too_long() {
            return true;
        }
        if !rows.iter().flat_map(|row| &row.tests).any(|(tested, _)| *tested == part) {
            // The alternatives only look at parts inside this one.
            self.todo.push(Branch { rows, decided });
            return true;
        }
        let classes = self.classes(part, &rows);
        let mut sorted: Vec<Vec<Row>> = classes.iter().map(|_| Vec::new()).collect();
        // The classes that no row covers yet.
        let mut open: BTreeSet<usize> = (0..classes.len()).collect();
        for mut row in rows {
            let test =
                row.tests.iter().position(|(tested, _)| *tested == part).map(|at| row.tests.remove(at).1);
            let fitting = test.map_or(0..classes.len(), |test| fitting(test, &classes));
            if let Some(PatternKind::Variant { variant, fields }) = test.map(|test| &test.kind) {
                let mut tests = Vec::new();
                self.add_field_tests(part, *variant, fields, &mut tests);
                tests.append(&mut row.tests);
                row.tests = tests;
            }
            if self.took_too_long() {
                return true;
            }
            let still_open: Vec<usize> = open.range(fitting).copied().collect();
            for class in still_open {
                self.steps += 1 + row.tests.len();
                if row.fits_everything() {
                    open.remove(&class);
                }
                sorted[class].push(row.clone());
            }
        }
        // The first class is looked at first, so that errors name the first value that is missing.
        for (class, rows) in classes.into_iter().zip(sorted).rev() {
            self.decisions.push(Decision { part, class, before: decided });
            self.todo.push(Branch { rows, decided: Some(self.decisions.len() - 1) });
        }
        true
    }

    fn reach(&mut self, row: &Row) {
        self.reached.extend(row.chosen.iter().map(|pattern| std::ptr::from_ref(*pattern)));
    }

    /// Turns each row that has alternatives for a part into one row for each of them. Rows are missing if that takes
    /// too long.
    fn choose_alternatives(&mut self, part: PartId, rows: Vec<Row<'p>>) -> Vec<Row<'p>> {
        let mut done = Vec::with_capacity(rows.len());
        // The rows that are left, from the last to the first.
        let mut todo = rows;
        todo.reverse();
        while let Some(mut row) = todo.pop() {
            let alternatives =
                row.tests.iter().enumerate().find_map(|(at, (tested, test))| match &test.kind {
                    PatternKind::Or(alternatives) if *tested == part => Some((at, alternatives)),
                    _ => None,
                });
            let Some((at, alternatives)) = alternatives else {
                done.push(row);
                continue;
            };
            let after = row.tests.split_off(at + 1);
            row.tests.pop();
            for alternative in alternatives.iter().rev() {
                if self.took_too_long() {
                    return done;
                }
                let mut row = row.clone();
                self.add_tests(part, alternative, &mut row.tests);
                self.steps += row.tests.len() + after.len();
                row.tests.extend(&after);
                row.chosen.push(alternative);
                todo.push(row);
            }
        }
        done
    }

    /// Splits the values of a part into classes, so that each test on it fits all values of a class or none.
    fn classes(&self, part: PartId, rows: &[Row]) -> Vec<Class> {
        let tests = rows.iter().flat_map(|row| &row.tests).filter(|(tested, _)| *tested == part);
        let tests = tests.map(|(_, test)| &test.kind);
        let ranges = |all: &[(i128, i128)]| {
            let mut starts: BTreeSet<i128> = all.iter().map(|(from, _)| *from).collect();
            for test in tests.clone() {
                if let PatternKind::Range(from, to) = test
                    && from <= to
                {
                    starts.extend([*from, *to + 1]);
                }
            }
            let next = starts.iter().skip(1).map(|next| next - 1).chain([i128::MAX]);
            let mut classes = Vec::with_capacity(starts.len());
            for (from, to) in starts.iter().zip(next) {
                if let Some((_, end)) = all.iter().find(|(start, end)| (start..=end).contains(&from)) {
                    classes.push(Class::Range(*from, to.min(*end)));
                }
            }
            classes
        };
        match self.types.get(self.parts[part]) {
            Type::Int(ty) => ranges(&[(ty.min(), ty.max())]),
            Type::Bool => ranges(&[(0, 1)]),
            Type::Char => ranges(&CHARS),
            Type::Adt(adt) => {
                let mentioned = tests.filter_map(|test| match test {
                    PatternKind::Variant { variant, .. } => Some(*variant),
                    _ => None,
                });
                let mut variants: BTreeSet<u32> = mentioned.collect();
                let all = 0..self.types.adt(adt).variants.len() as u32;
                variants.extend(all.into_iter().find(|variant| !variants.contains(variant)));
                variants.into_iter().map(Class::Variant).collect()
            }
            Type::Float(_) => {
                let mut values: Vec<f64> = tests
                    .filter_map(|test| match test {
                        // This makes -0.0 the same as 0.0.
                        PatternKind::Float(value) => Some(*value + 0.0),
                        _ => None,
                    })
                    .collect();
                values.sort_by(f64::total_cmp);
                values.dedup();
                values.into_iter().map(Class::Float).chain([Class::Other]).collect()
            }
            _ => {
                let mentioned = tests.filter_map(|test| match test {
                    PatternKind::Text(text) => Some(*text),
                    _ => None,
                });
                let texts: BTreeSet<Symbol> = mentioned.collect();
                texts.into_iter().map(Class::Text).chain([Class::Other]).collect()
            }
        }
    }

    /// Describes the values of a part that some decisions leave, as a pattern.
    fn describe(&self, whole: PartId, decided: Option<usize>) -> String {
        let decisions = std::iter::successors(decided, |at| self.decisions[*at].before);
        let classes = decisions.map(|at| (self.decisions[at].part, self.decisions[at].class)).collect();
        let mut out = String::new();
        self.write_value(whole, &classes, &mut out);
        out
    }

    fn write_value(&self, mut part: PartId, classes: &FxHashMap<PartId, Class>, out: &mut String) {
        while let Some(target) = self.inside.get(&(part, Step::Deref)) {
            part = *target;
        }
        let ty = self.types.get(self.parts[part]);
        match (classes.get(&part), ty) {
            (Some(Class::Range(from, to)), _) => {
                self.write_number(*from, ty, out);
                if from != to {
                    out.push_str("..=");
                    self.write_number(*to, ty, out);
                }
            }
            (Some(Class::Float(value)), _) => out.push_str(&format!("{value:?}")),
            (Some(Class::Text(text)), _) => out.push_str(&format!("{:?}", self.names.get(*text))),
            (Some(Class::Other), _) => out.push('_'),
            (Some(Class::Variant(variant)), _) => self.write_fields(part, *variant, classes, out),
            (None, Type::Tuple(_) | Type::Adt(_)) if self.is_known(part, classes) => {
                self.write_fields(part, 0, classes, out);
            }
            (None, _) => out.push('_'),
        }
    }

    /// Whether something about the value of a part or a part inside it has been decided.
    fn is_known(&self, part: PartId, classes: &FxHashMap<PartId, Class>) -> bool {
        if let Some(class) = classes.get(&part) {
            return !matches!(class, Class::Other);
        }
        if let Some(target) = self.inside.get(&(part, Step::Deref)) {
            return self.is_known(*target, classes);
        }
        let fields = match self.types.get(self.parts[part]) {
            Type::Tuple(parts) => self.types.list(parts).len(),
            Type::Adt(adt) => match &self.types.adt(adt).variants[..] {
                [only] => only.fields.len(),
                _ => 0,
            },
            _ => 0,
        };
        (0..fields as u32).any(|index| {
            let field = self.inside.get(&(part, Step::Field { variant: 0, index }));
            field.is_some_and(|field| self.is_known(*field, classes))
        })
    }

    /// Writes a tuple, or a struct or variant with its name.
    fn write_fields(&self, part: PartId, variant: u32, classes: &FxHashMap<PartId, Class>, out: &mut String) {
        let ty = self.types.get(self.parts[part]);
        let (names, count, shape) = match ty {
            Type::Adt(id) => {
                let adt = self.types.adt(id);
                let definition = &adt.variants[variant as usize];
                out.push_str(self.names.get(adt.name.name));
                if adt.kind == AdtKind::Enum {
                    out.push_str("::");
                    out.push_str(self.names.get(definition.name.name));
                }
                let names: Vec<_> = definition.fields.iter().filter_map(|field| field.name).collect();
                (names, definition.fields.len(), definition.shape)
            }
            Type::Tuple(parts) => (Vec::new(), self.types.list(parts).len(), Shape::Tuple),
            _ => unreachable!("only these have fields"),
        };
        let field = |index| self.inside.get(&(part, Step::Field { variant, index: index as u32 }));
        match shape {
            Shape::Unit => {}
            Shape::Tuple => {
                out.push('(');
                for index in 0..count {
                    out.push_str(if index > 0 { ", " } else { "" });
                    if out.len() > LONGEST_VALUE {
                        out.push('…');
                        break;
                    }
                    match field(index) {
                        Some(field) => self.write_value(*field, classes, out),
                        None => out.push('_'),
                    }
                }
                out.push_str(if count == 1 && matches!(ty, Type::Tuple(_)) { ",)" } else { ")" });
            }
            Shape::Named => {
                out.push_str(" { ");
                let known = (0..count).filter_map(|index| Some((index, *field(index)?)));
                let known: Vec<_> = known.filter(|(_, field)| self.is_known(*field, classes)).collect();
                for (index, field) in &known {
                    if out.len() > LONGEST_VALUE {
                        out.push_str("… }");
                        return;
                    }
                    out.push_str(self.names.get(names[*index].name));
                    out.push_str(": ");
                    self.write_value(*field, classes, out);
                    out.push_str(", ");
                }
                match known.len() {
                    0 if count == 0 => out.push('}'),
                    all if all == count => {
                        out.truncate(out.len() - 2);
                        out.push_str(" }");
                    }
                    _ => out.push_str(".. }"),
                }
            }
        }
    }

    fn write_number(&self, value: i128, ty: Type, out: &mut String) {
        match ty {
            Type::Bool => out.push_str(if value == 0 { "false" } else { "true" }),
            Type::Char => {
                let value = u32::try_from(value).ok().and_then(char::from_u32);
                out.push_str(&format!("{:?}", value.expect("the classes only have characters")));
            }
            _ => out.push_str(&value.to_string()),
        }
    }
}

/// The classes that a test fits. They are next to each other.
fn fitting(test: &Pattern, classes: &[Class]) -> Range<usize> {
    match &test.kind {
        PatternKind::Range(from, to) if from > to => 0..0,
        PatternKind::Range(from, to) => {
            let ends_before = |class: &Class| matches!(class, Class::Range(_, end) if end < from);
            let starts_before = |class: &Class| matches!(class, Class::Range(start, _) if start <= to);
            classes.partition_point(ends_before)..classes.partition_point(starts_before)
        }
        test => {
            let at = classes.binary_search_by(|class| match (class, test) {
                (Class::Variant(known), PatternKind::Variant { variant, .. }) => known.cmp(variant),
                (Class::Float(known), PatternKind::Float(value)) => known.total_cmp(&(value + 0.0)),
                (Class::Text(known), PatternKind::Text(text)) => known.cmp(text),
                (Class::Other, _) => Ordering::Greater,
                _ => unreachable!("the tests on a part are all of the same kind"),
            });
            let at = at.expect("each test has a class");
            at..at + 1
        }
    }
}

/// Something that is equal for two lists of rows if the search would go on in the same way.
fn key(rows: &[Row]) -> Vec<usize> {
    let mut key = Vec::new();
    let address = |pattern: &Pattern| std::ptr::from_ref(pattern).addr();
    for row in rows {
        // No pattern has the address 0.
        key.extend(row.chosen.iter().map(|pattern| address(pattern)).chain([0]));
        key.extend(row.tests.iter().map(|(_, test)| address(test)).chain([0]));
    }
    key
}
