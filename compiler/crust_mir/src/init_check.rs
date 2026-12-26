//! Checks that variables have a value before they are used, and that only `mut` ones are changed.
//!
//! Only variables declared without a value need an analysis: the others have one wherever they can be used.
//! For the few that do, the check follows every path through the function. It takes them in groups, so that
//! even a function with a very large number of them needs little memory.

use std::collections::BTreeSet;
use std::ops::Range;

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{Id, IdVec, Interner, Span};
use crust_typeck::{Type, Types, VariableKind, change_of_immutable};
use rustc_hash::FxHashSet;

use crate::BitSet;
use crate::mir::*;

/// Reports E0303 and E0307. Runs before [`simplify`](crate::simplify), which removes the marks it reads.
pub fn check_initialized(program: &Program, types: &Types, names: &Interner, out: &mut Diagnostics) {
    out.map(
        program.fns.iter(),
        |function| function.span.length(),
        |function, out| {
            if let Some(body) = &function.body {
                check_body(body, types, names, out);
            }
        },
    );
}

fn check_body(body: &Body, types: &Types, names: &Interner, out: &mut Diagnostics) {
    let mut checker = Checker::new(body, types, names);
    let mut entries = Entries::default();
    while checker.next_group() {
        checker.analyze(&mut entries);
        checker.report(&entries, out);
    }
}

/// What is known at the start of each block, or `None` for those where no variable of the group is declared yet.
type Entries = Vec<Option<State>>;

/// What is known at one point of a function about the variables of a group.
#[derive(Clone, Copy, Default)]
struct State {
    /// Those that have a value on every path leading here.
    always: BitSet,
    /// Those that have a value on at least one path leading here.
    sometimes: BitSet,
}

impl State {
    /// Takes in another path that leads here, and returns whether that changed anything.
    fn join(&mut self, other: &Self) -> bool {
        let fewer = self.always.intersect(&other.always);
        let more = self.sometimes.union(&other.sometimes);
        fewer || more
    }
}

struct Checker<'a> {
    body: &'a Body,
    types: &'a Types,
    names: &'a Interner,
    /// Counts the variables declared without a value. All other slots have `None`.
    tracked: IdVec<Slot, Option<usize>>,
    /// The blocks that declare them, in the same order.
    declared_in: Vec<BlockId>,
    /// The current group, as numbers in `tracked`. The first one also stands for all slots with `None`.
    group: Option<Range<usize>>,
    order: Vec<BlockId>,
    /// Where each block is in `order`.
    positions: IdVec<BlockId, usize>,
}

impl<'a> Checker<'a> {
    fn new(body: &'a Body, types: &'a Types, names: &'a Interner) -> Self {
        let mut tracked: IdVec<_, _> = body.slots.iter().map(|_| None).collect();
        let mut declared_in = Vec::new();
        for (id, block) in body.blocks.iter_enumerated() {
            for statement in &block.statements {
                if let StatementKind::Declare(slot) = statement.kind {
                    tracked[slot] = Some(declared_in.len());
                    declared_in.push(id);
                }
            }
        }
        let order = body.reverse_postorder();
        let mut positions: IdVec<BlockId, usize> = body.blocks.iter().map(|_| 0).collect();
        for (position, block) in order.iter().enumerate() {
            positions[*block] = position;
        }
        Self { body, types, names, tracked, declared_in, group: None, order, positions }
    }

    /// Goes on to the next group of variables, unless there are none left.
    fn next_group(&mut self) -> bool {
        let start = self.group.as_ref().map_or(0, |group| group.end);
        let end = self.declared_in.len().min(start + BitSet::LIMIT);
        let has_next = self.group.is_none() || start < end;
        self.group = Some(start..end);
        has_next
    }

    /// The place of a variable in the sets, if it is in the current group.
    fn index(&self, slot: Slot) -> Option<usize> {
        let (group, tracked) = (self.group.as_ref()?, self.tracked[slot]?);
        group.contains(&tracked).then(|| tracked - group.start)
    }

    /// Works out what is known at the start of each block, beginning where the variables are declared. No path
    /// around such a block leads to where they are used.
    ///
    /// Taking the earliest open block in reverse postorder means that a block without loops around it is
    /// visited once, after everything that leads to it.
    fn analyze(&self, entries: &mut Entries) {
        entries.clear();
        entries.resize(self.body.blocks.len(), None);
        let declared_in = &self.declared_in[self.group.clone().unwrap_or_default()];
        let mut open: BTreeSet<_> = declared_in.iter().map(|block| self.positions[*block]).collect();
        while let Some(position) = open.pop_first() {
            let id = self.order[position];
            let block = &self.body.blocks[id];
            let mut state = entries[id.index()].unwrap_or_default();
            for statement in &block.statements {
                self.apply(statement, &mut state);
            }
            for target in block.terminator.kind.targets() {
                let changed = match &mut entries[target.index()] {
                    Some(entry) => entry.join(&state),
                    entry => {
                        *entry = Some(state);
                        true
                    }
                };
                if changed {
                    open.insert(self.positions[target]);
                }
            }
        }
    }

    fn apply(&self, statement: &Statement, state: &mut State) {
        match statement.kind {
            StatementKind::Declare(slot) => {
                if let Some(variable) = self.index(slot) {
                    state.always.remove(variable);
                    state.sometimes.remove(variable);
                }
            }
            StatementKind::Change(slot) => {
                if let Some(variable) = self.index(slot) {
                    state.always.insert(variable);
                    state.sometimes.insert(variable);
                }
            }
            StatementKind::Read(_) | StatementKind::Assign { .. } | StatementKind::SetVariant { .. } => {}
        }
    }

    /// Goes through each block once more, now that everything is known. Each variable is reported at most
    /// once for each kind of error.
    fn report(&self, entries: &Entries, out: &mut Diagnostics) {
        let (mut reported_reads, mut reported_changes) = (FxHashSet::default(), FxHashSet::default());
        for (block, entry) in self.body.blocks.iter().zip(entries) {
            let mut state = entry.unwrap_or_default();
            for statement in &block.statements {
                let error = match statement.kind {
                    StatementKind::Read(slot) => {
                        self.read(slot, statement.span, &state).filter(|_| reported_reads.insert(slot))
                    }
                    StatementKind::Change(slot) => {
                        self.change(slot, statement.span, &state).filter(|_| reported_changes.insert(slot))
                    }
                    StatementKind::Declare(_)
                    | StatementKind::Assign { .. }
                    | StatementKind::SetVariant { .. } => None,
                };
                if let Some(error) = error {
                    out.push(error);
                }
                self.apply(statement, &mut state);
            }
        }
    }

    /// Whether a variable has a value on every path, and whether it has one on any. `None` for a variable that
    /// belongs to another group.
    fn has_value(&self, slot: Slot, state: &State) -> Option<(bool, bool)> {
        if self.tracked[slot].is_none() {
            return self.group.as_ref().is_some_and(|group| group.start == 0).then_some((true, true));
        }
        let variable = self.index(slot)?;
        Some((state.always.contains(variable), state.sometimes.contains(variable)))
    }

    fn read(&self, slot: Slot, span: Span, state: &State) -> Option<Diagnostic> {
        let (always, sometimes) = self.has_value(slot, state)?;
        if always {
            return None;
        }
        let declared = self.body.slots[slot].name?;
        let name = self.names.get(declared.name);
        let message = if sometimes {
            format!("`{name}` might not have a value here")
        } else {
            format!("`{name}` has no value yet")
        };
        let error = Diagnostic::error(Code::E0303, span, message).label("used here");
        Some(error.also(declared.span, "declared here without a value"))
    }

    fn change(&self, slot: Slot, span: Span, state: &State) -> Option<Diagnostic> {
        let (always, sometimes) = self.has_value(slot, state)?;
        let decl = &self.body.slots[slot];
        if !sometimes || decl.mutable {
            return None;
        }
        let declared = decl.name?;
        let name = self.names.get(declared.name);
        let message = if always {
            format!("`{name}` can't be changed")
        } else {
            format!("`{name}` might already have a value here, and can't be changed")
        };
        let kind = if slot.index() <= self.body.param_count as usize {
            VariableKind::Parameter { is_pointer: matches!(self.types.get(decl.ty), Type::Pointer { .. }) }
        } else {
            VariableKind::Local
        };
        Some(change_of_immutable(message, span, "changed here", declared, kind, self.names))
    }
}

#[cfg(test)]
mod tests {
    use crust_diagnostics::Code::*;

    use super::*;
    use crate::tests::check_errors;

    fn codes(source: &str) -> Vec<Code> {
        check_errors(source).iter().map(|error| error.code).collect()
    }

    fn error(source: &str) -> Diagnostic {
        let mut errors = check_errors(source);
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        errors.remove(0)
    }

    #[test]
    fn initialization_and_mutability() {
        for (source, want) in [
            ("fn f() -> i32 { let x: i32; x }", vec![E0303]),
            ("fn f(a: bool) -> i32 { let x; if a { x = 1; } x }", vec![E0303]),
            ("fn f(a: bool) -> i32 { let x; if a { x = 1; } else { x = 2; } x }", vec![]),
            ("fn f(a: bool) -> i32 { let x; if a { x = 1; } else { return 0; } x }", vec![]),
            ("fn f() { let x = 1; x = 2; }", vec![E0307]),
            ("fn f(a: i32) { a = 2; }", vec![E0307]),
            ("fn f() { let x: i32; while true { x = 1; } }", vec![E0307]),
            ("fn f() { let mut x = 1; x += 1; }", vec![]),
        ] {
            assert_eq!(codes(source), want, "{source}");
        }
    }

    #[test]
    fn loops() {
        for (source, want) in [
            ("fn f(a: bool) { while a { let x = 1; } }", vec![]),
            ("fn f(a: bool) { while a { let x; x = 1; } }", vec![]),
            ("fn f(a: bool) { let x: i32; while a { x = 1; break; } }", vec![]),
            ("fn f(a: bool) -> i32 { let x: i32; while a { x = 1; break; } x }", vec![E0303]),
            ("fn f() -> i32 { let x: i32; while true { x = 1; break; } x }", vec![]),
            ("fn f(a: bool) -> i32 { let mut x: i32; while a { x = 1; } x }", vec![E0303]),
            ("fn f(a: bool) { let mut x: i32; while a { x = 1; x; } }", vec![]),
            ("fn f(a: bool) { while a { let mut x: i32; if a { x; } x = 1; } }", vec![E0303]),
            ("fn f(a: bool) { let x: i32; while a { while a { if a { x = 1; } } } }", vec![E0307]),
            ("fn f(a: bool) { let x: i32; x = 1; while a { let y: i32; if a { y = x; } } }", vec![]),
            (
                "fn f(a: bool) { let x: i32; while a { let y: i32; y = 1; if a { x; } x = 2; } }",
                vec![E0303, E0307],
            ),
            ("fn f(a: bool) { if a { let x: i32; x = 1; x; } else { let y: i32; y; } }", vec![E0303]),
            ("fn f() -> i32 { let x: i32; loop { x = 1; break; } x }", vec![]),
            ("fn f() { let x: i32; loop { x = 1; } }", vec![E0307]),
            ("fn f(a: bool) -> i32 { let x: i32; loop { if a { x = 1; break; } } x }", vec![]),
            ("fn f(a: bool) -> i32 { let x: i32; loop { if a { break; } x = 1; break; } x }", vec![E0303]),
            (
                "fn f(a: bool) -> i32 { let x; 'l: loop { loop { x = 1; if a { break 'l; } } } x }",
                vec![E0307],
            ),
            ("fn f(a: bool) -> i32 { let x: i32; x = loop { if a { break 1; } break 2; }; x }", vec![]),
            ("fn f() -> i32 { let x: i32; loop { break x; } }", vec![E0303]),
            ("fn f() -> i32 { let x: i32; loop { } x }", vec![]),
            // Even over `0..3`, nobody promises a round.
            ("fn f() -> i32 { let x; for i in 0..3 { x = i; break; } x }", vec![E0303]),
            ("fn f() { let x; for i in 0..3 { x = i; } }", vec![E0307]),
            ("fn f() { let x: i32; for i in 0..x { } }", vec![E0303]),
            ("fn f() { let x: i32; for i in x..=3 { } }", vec![E0303]),
            ("fn f() { let x; for i in 0..({ x = 3; x }) { x; } x; }", vec![]),
            ("fn f() { for i in 0..3 { i = 5; } }", vec![E0307]),
            ("fn f() { for mut i in 0..3 { i = 5; } }", vec![]),
            ("fn f(a: bool) { for i in 0..3 { let x; if a { continue; } x = i; x; } }", vec![]),
        ] {
            assert_eq!(codes(source), want, "{source}");
        }
    }

    #[test]
    fn every_way_to_use_a_variable() {
        for (source, want) in [
            ("fn f() { let x: i32; x; }", vec![E0303]),
            ("fn f() { let x: i32; -x; }", vec![E0303]),
            ("fn f() { let x: i32; 1 + x; }", vec![E0303]),
            ("fn f() { let x: i32; x as u8; }", vec![E0303]),
            ("fn f(a: i32) { let x: i32; f(x); }", vec![E0303]),
            ("fn f() -> i32 { let x: i32; return x; }", vec![E0303]),
            ("fn f() { let x: bool; if x { } }", vec![E0303]),
            ("fn f() { let x: bool; if !x && true { } }", vec![E0303]),
            ("fn f() { let mut x: i32; x += 1; }", vec![E0303]),
            ("fn f() { let mut x: i32; x = x + 1; }", vec![E0303]),
            ("fn f() { let x: (); x }", vec![E0303]),
            ("fn f() { let x: (); x = { }; x }", vec![]),
            ("fn f(a: bool) -> bool { let x: bool; a && { x = true; true } && x }", vec![]),
            ("fn f() { let x: i32; let p = &x; }", vec![E0303]),
            ("fn f() { let p: *i32; *p; }", vec![E0303]),
            ("fn f() { let p: *i32; *p = 1; }", vec![E0303]),
            ("fn f() { let p: *i32; p[0] += 1; }", vec![E0303]),
            ("fn f() { let p: **i32; &**p; }", vec![E0303]),
            ("fn f() { let p: *(); *p; }", vec![E0303]),
            ("fn f(p: *i32) { *p = 1; p[1] = 2; }", vec![]),
            ("fn f(p: **i32) { *p = *p + 1; }", vec![]),
            ("fn f() { let mut x: i32; x = 1; let p = &x; *p = 2; }", vec![]),
            ("fn f() { let t: (i32, i32); t.0; }", vec![E0303]),
            ("fn f() { let t: ((i32, i32), i32); t.0.1; }", vec![E0303]),
            ("fn f() { let mut t: (i32, i32); t.0 = 1; }", vec![E0303]),
            ("fn f() { let mut t: (i32, i32); t.0 += 1; }", vec![E0303]),
            ("fn f() { let t: (i32, i32); &t.0; }", vec![E0303]),
            ("fn f() { let p: *(i32, i32); p.0 = 1; }", vec![E0303]),
            ("fn f() { let mut t: (i32, i32); t = (1, 2); t.0 = 3; t.1; }", vec![]),
            ("fn f() { let t: (i32, i32); t = (1, 2); let u = (t, 3); u.0.1; }", vec![]),
            ("fn f() { let t: (i32, i32); t = (1, 2); t = (3, 4); }", vec![E0307]),
        ] {
            assert_eq!(codes(source), want, "{source}");
        }
    }

    #[test]
    fn each_variable_is_reported_once_per_kind() {
        assert_eq!(codes("fn f() { let x: i32; x; x; let y = 1; y = 2; y = 3; }"), [E0303, E0307]);
        assert_eq!(codes("fn f() { let x = 1; let x = 2; x = 3; }"), [E0307]);
    }

    #[test]
    fn explains_where_it_could_be_missing() {
        let source = "fn f(a: bool) -> i32 { let x; if a { x = 1; } x + 1 }";
        let missing = error(source);
        assert_eq!(missing.message, "`x` might not have a value here");
        assert_eq!((missing.primary.span.start, missing.primary.span.end), (46, 47));
        assert_eq!(missing.primary.text, "used here");
        assert_eq!(missing.secondary[0].span.start, 27);
        assert_eq!(missing.secondary[0].text, "declared here without a value");
        assert_eq!(error("fn f() { let x: i32; x; }").message, "`x` has no value yet");
    }

    #[test]
    fn immutable_help() {
        let changed = error("fn f() { let x = 1; x = 2; }");
        assert_eq!(changed.help.as_deref(), Some("declare it as `mut x`"));
        assert_eq!((changed.primary.span.start, changed.primary.span.end), (20, 25));
        assert_eq!(changed.secondary[0].span.start, 13);
        assert_eq!(changed.message, "`x` can't be changed");
        let repeated = error("fn f() { let x: i32; while true { x = 1; } }");
        assert_eq!(repeated.message, "`x` might already have a value here, and can't be changed");
        let parameter = error("fn f(a: i32) { a += 2; }");
        assert_eq!(parameter.help.as_deref(), Some("copy it first: `let mut a = a;`"));
    }

    #[test]
    fn methods_need_a_value() {
        let items =
            "struct P { x: i32 } impl P { fn get(self) -> i32 { self.x } fn grow(*self) { self.x += 1; }
            fn see(*const self) { } }";
        for (body, want) in [
            ("let p: P; p.get();", vec![E0303]),
            ("let mut p: P; p.grow();", vec![E0303]),
            ("let p: P; p.see();", vec![E0303]),
            ("let p: *P; p.grow();", vec![E0303]),
            ("let p: P; p = P { x: 1 }; p.see(); p.get();", vec![]),
        ] {
            assert_eq!(codes(&format!("{items} fn f() {{ {body} }}")), want, "{body}");
        }
    }

    #[test]
    fn changing_self() {
        let by_value = error("struct P { x: i32 } impl P { fn f(self) { self = P { x: 1 }; } }");
        let copy = "copy it first: `let mut copy = self;`";
        assert_eq!(by_value.help, Some(format!("write `*self` to change the value itself, or {copy}")));
        let pointer = error("struct P { x: i32 } impl P { fn f(*self, other: *P) { self = other; } }");
        assert_eq!(pointer.help.as_deref(), Some(copy));
    }

    #[test]
    fn large_functions_are_fast() {
        let mut source = String::from("fn f(a: bool) {");
        for index in 0..3_000 {
            source +=
                &format!("let x{index}: i32; if a {{ x{index} = 1; }} else {{ x{index} = 2; }} x{index};\n");
        }
        source += "}";
        let start = std::time::Instant::now();
        assert_eq!(codes(&source), []);
        assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
    }

    #[test]
    fn checks_need_little_memory() {
        let mut source = String::from("fn f(a: bool) {");
        for index in 0..30_000 {
            source += &format!("let x{index}: i32; if a {{ x{index} = 1; }}\n");
        }
        source += "x3; x29999; }";
        let built = crate::tests::unsimplified(&source, crate::tests::RELEASE);
        let body = built.program.fns.iter().next().unwrap().body.as_ref().unwrap();
        let bytes = body.blocks.len() * size_of::<Option<State>>();
        assert!(bytes < 50_000_000, "{bytes} bytes");
        let mut out = Diagnostics::default();
        let start = std::time::Instant::now();
        check_initialized(&built.program, &built.typed.types, &built.names, &mut out);
        assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
        assert_eq!(out.into_sorted().len(), 2);
    }
}
