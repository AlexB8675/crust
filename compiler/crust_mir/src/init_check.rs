//! Checks that variables have a value before they are used, and that only `mut` ones are changed.
//!
//! Only variables declared without a value need an analysis: the others have one wherever they can be used.
//! For the few that do, the check follows every path through the function.

use std::collections::BTreeSet;

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{Id, IdVec, Interner, Span};

use crate::BitSet;
use crate::mir::*;

/// Reports E0303 and E0307. Runs before [`simplify`](crate::simplify), which removes the marks it reads.
pub fn check_initialized(program: &Program, names: &Interner, out: &mut Diagnostics) {
    for body in program.fns.iter().filter_map(|function| function.body.as_ref()) {
        let checker = Checker::new(body, names);
        let entries = checker.analyze();
        checker.report(&entries, out);
    }
}

/// What is known at one point of a function about the variables declared without a value.
#[derive(Clone)]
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
    names: &'a Interner,
    /// The number of each variable declared without a value, and `None` for all other slots.
    tracked: IdVec<Slot, Option<usize>>,
    tracked_count: usize,
}

impl<'a> Checker<'a> {
    fn new(body: &'a Body, names: &'a Interner) -> Self {
        let mut tracked: IdVec<_, _> = body.slots.iter().map(|_| None).collect();
        let mut tracked_count = 0;
        for statement in body.blocks.iter().flat_map(|block| &block.statements) {
            if let StatementKind::Declare(slot) = statement.kind {
                tracked[slot] = Some(tracked_count);
                tracked_count += 1;
            }
        }
        Self { body, names, tracked, tracked_count }
    }

    /// Works out what is known at the start of each block. Blocks that can't be reached get `None`.
    ///
    /// Taking the earliest open block in reverse postorder means that a block without loops around it is
    /// visited once, after everything that leads to it.
    fn analyze(&self) -> IdVec<BlockId, Option<State>> {
        let order = self.body.reverse_postorder();
        let mut positions: IdVec<BlockId, usize> = self.body.blocks.iter().map(|_| 0).collect();
        for (position, block) in order.iter().enumerate() {
            positions[*block] = position;
        }

        let nothing = BitSet::new(self.tracked_count);
        let mut entries: IdVec<BlockId, Option<State>> = self.body.blocks.iter().map(|_| None).collect();
        entries[BlockId::ENTRY] = Some(State { always: nothing.clone(), sometimes: nothing });
        let mut open = BTreeSet::from([positions[BlockId::ENTRY]]);
        while let Some(position) = open.pop_first() {
            let block = &self.body.blocks[order[position]];
            let mut state =
                entries[order[position]].clone().expect("a block is opened after its entry is set");
            for statement in &block.statements {
                self.apply(statement, &mut state);
            }
            for target in block.terminator.kind.targets() {
                let changed = match &mut entries[target] {
                    Some(entry) => entry.join(&state),
                    entry => {
                        *entry = Some(state.clone());
                        true
                    }
                };
                if changed {
                    open.insert(positions[target]);
                }
            }
        }
        entries
    }

    fn apply(&self, statement: &Statement, state: &mut State) {
        match statement.kind {
            StatementKind::Declare(slot) => {
                if let Some(variable) = self.tracked[slot] {
                    state.always.remove(variable);
                    state.sometimes.remove(variable);
                }
            }
            StatementKind::Change(slot) => {
                if let Some(variable) = self.tracked[slot] {
                    state.always.insert(variable);
                    state.sometimes.insert(variable);
                }
            }
            StatementKind::Read(_) | StatementKind::Assign { .. } => {}
        }
    }

    /// Goes through each block once more, now that everything is known. Each variable is reported at most
    /// once for each kind of error.
    fn report(&self, entries: &IdVec<BlockId, Option<State>>, out: &mut Diagnostics) {
        let mut reported_reads = BitSet::new(self.body.slots.len());
        let mut reported_changes = BitSet::new(self.body.slots.len());
        for (id, block) in self.body.blocks.iter_enumerated() {
            let Some(mut state) = entries[id].clone() else { continue };
            for statement in &block.statements {
                let (error, slot, reported) = match statement.kind {
                    StatementKind::Read(slot) => {
                        (self.read(slot, statement.span, &state), slot, &mut reported_reads)
                    }
                    StatementKind::Change(slot) => {
                        (self.change(slot, statement.span, &state), slot, &mut reported_changes)
                    }
                    _ => (None, Slot::RETURN, &mut reported_reads),
                };
                if let Some(error) = error
                    && !reported.contains(slot.index())
                {
                    reported.insert(slot.index());
                    out.push(error);
                }
                self.apply(statement, &mut state);
            }
        }
    }

    /// Whether a variable has a value on every path, and whether it has one on any.
    fn has_value(&self, slot: Slot, state: &State) -> (bool, bool) {
        match self.tracked[slot] {
            Some(variable) => (state.always.contains(variable), state.sometimes.contains(variable)),
            None => (true, true),
        }
    }

    fn read(&self, slot: Slot, span: Span, state: &State) -> Option<Diagnostic> {
        let (always, sometimes) = self.has_value(slot, state);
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
        let (always, sometimes) = self.has_value(slot, state);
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
        let error = Diagnostic::error(Code::E0307, span, message).label("changed here");
        let is_parameter = slot.index() <= self.body.param_count as usize;
        Some(if is_parameter {
            error
                .also(declared.span, "a parameter")
                .help(format!("copy it first: `let mut {name} = {name};`"))
        } else {
            error.also(declared.span, "declared here without `mut`").help(format!("write `let mut {name}`"))
        })
    }
}

#[cfg(test)]
mod tests {
    use crust_diagnostics::Code::*;
    use crust_diagnostics::{Code, Diagnostic};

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
        assert_eq!(changed.help.as_deref(), Some("write `let mut x`"));
        assert_eq!((changed.primary.span.start, changed.primary.span.end), (20, 25));
        assert_eq!(changed.secondary[0].span.start, 13);
        assert_eq!(changed.message, "`x` can't be changed");
        let repeated = error("fn f() { let x: i32; while true { x = 1; } }");
        assert_eq!(repeated.message, "`x` might already have a value here, and can't be changed");
        let parameter = error("fn f(a: i32) { a += 2; }");
        assert_eq!(parameter.help.as_deref(), Some("copy it first: `let mut a = a;`"));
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
}
