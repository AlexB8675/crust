//! Decides which functions and global variables a program needs. Generic functions will be specialized here.
//!
//! See `docs/compiler/mono.md`.

use std::ptr;

use crust_mir::{GlobalId, Program, Rvalue, StatementKind, TerminatorKind};
use crust_resolve::FnId;
use crust_typeck::ConstValue;
use rustc_hash::FxHashSet;

/// The parts of a program that can be used while it runs, in the order in which they are found.
#[derive(Debug)]
pub struct Reachable {
    /// `main` comes first.
    pub functions: Vec<FnId>,
    /// The global variables, and the constants that are in memory.
    pub globals: Vec<GlobalId>,
}

pub fn reachable(program: &Program, main: FnId) -> Reachable {
    let mut functions = Found::default();
    let mut globals = Found::default();
    functions.add(main);
    while let Some(id) = functions.next() {
        for block in program.fns[id].body.iter().flat_map(|body| body.blocks.iter()) {
            for statement in &block.statements {
                if let StatementKind::Assign { value: Rvalue::AddressOfGlobal(id), .. } = statement.kind {
                    globals.add(id);
                }
            }
            if let TerminatorKind::Call { callee, .. } = block.terminator.kind {
                functions.add(callee);
            }
        }
    }
    let mut seen = FxHashSet::default();
    while let Some(id) = globals.next() {
        add_addresses(&program.global(id).value, &mut seen, &mut globals);
    }
    Reachable { functions: functions.all, globals: globals.all }
}

/// Adds the global variables whose addresses are in a value. `seen` has the shared parts that were looked at.
fn add_addresses(value: &ConstValue, seen: &mut FxHashSet<*const ConstValue>, globals: &mut Found<GlobalId>) {
    match value {
        ConstValue::Address(address) => globals.add(GlobalId::Static(address.of)),
        ConstValue::Slice { start: part, .. } | ConstValue::Repeat { value: part, .. } => {
            add_addresses(part, seen, globals);
        }
        ConstValue::Aggregate { fields, .. } if seen.insert(ptr::from_ref(&**fields).cast()) => {
            fields.iter().for_each(|field| add_addresses(field, seen, globals));
        }
        _ => {}
    }
}

/// Things to look at, each of them once.
struct Found<T> {
    all: Vec<T>,
    seen: FxHashSet<T>,
    next: usize,
}

impl<T> Default for Found<T> {
    fn default() -> Self {
        Self { all: Vec::new(), seen: FxHashSet::default(), next: 0 }
    }
}

impl<T: Copy + Eq + std::hash::Hash> Found<T> {
    fn add(&mut self, id: T) {
        if self.seen.insert(id) {
            self.all.push(id);
        }
    }

    /// The first one that hasn't been looked at.
    fn next(&mut self) -> Option<T> {
        let next = self.all.get(self.next).copied();
        self.next += usize::from(next.is_some());
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crust_diagnostics::Diagnostics;
    use crust_mir::BuildOptions;
    use crust_source::{Interner, SourceMap};

    /// The names of the functions and of the globals that `main` needs.
    fn reached(source: &str) -> [Vec<String>; 2] {
        let (mut sources, mut names, mut out) =
            (SourceMap::default(), Interner::default(), Diagnostics::default());
        let id = sources.add("test.crust".into(), source.into());
        let tokens = crust_syntax::lex(id, &sources, &mut names, &mut out);
        let files = crust_source::IdVec::from_iter([Some(crust_syntax::parse(&tokens, &names, &mut out))]);
        let tree = crust_resolve::ModuleTree::single_file(id);
        let resolutions = crust_resolve::resolve(&tree, &files, &names, &mut out);
        let hir = crust_hir::lower(&tree, &files, &resolutions, &names, &mut out);
        let typed = crust_typeck::check(&hir, &names, &mut out);
        assert!(!out.has_errors(), "{source}");
        let program = crust_mir::build(&hir, &typed, &names, BuildOptions { overflow_checks: false });
        let Reachable { functions, globals } = reachable(&program, program.main.unwrap());
        let functions = functions.iter().map(|id| program.fns[*id].name);
        let globals = globals.iter().map(|id| program.global(*id).name);
        let text = |name: crust_source::Ident| names.get(name.name).to_string();
        [functions.map(text).collect(), globals.map(text).collect()]
    }

    fn names(source: &str) -> Vec<String> {
        let [functions, globals] = reached(source);
        assert!(globals.is_empty());
        functions
    }

    #[test]
    fn only_reachable_functions_are_kept() {
        assert_eq!(
            names("fn b() { } fn c() { b(); } fn a() { b(); } fn main() { a(); }"),
            ["main", "a", "b"]
        );
    }

    #[test]
    fn every_function_is_listed_once() {
        let source = "extern \"C\" { fn get() -> i32; fn unused(); }
            fn even(n: i32) -> bool { if n == 0 { true } else { odd(n - 1) } }
            fn odd(n: i32) -> bool { if n == 0 { false } else { even(n - 1) } }
            fn main() -> i32 { if odd(get()) { main() } else { get() } }";
        assert_eq!(names(source), ["main", "get", "odd", "even"]);
    }

    #[test]
    fn only_reachable_globals_are_kept() {
        let source = "struct Node { value: i32, next: *const Node }
            static A: Node = Node { value: 1, next: &B }; static B: Node = Node { value: 2, next: &A };
            static mut UNUSED: i32 = 1; const N: i32 = 3; const LIST: [i32; 2] = [1, 2];
            static PARTS: [*const [i32]; 1] = [&TABLE[..]]; static TABLE: [i32; 2] = LIST;
            const ALL: [[*const Node; 1]; 5] = [[&A]; 5];
            fn unused() { UNUSED = 2; }
            fn get() -> i32 { PARTS[0][1] }
            fn main() { let a = N + ALL[1][0].value + get(); }";
        let [functions, globals] = reached(source);
        assert_eq!(functions, ["main", "get"]);
        assert_eq!(globals, ["ALL", "PARTS", "A", "TABLE", "B"]);
    }

    #[test]
    fn shared_parts_are_looked_at_once() {
        // Without that, this takes minutes.
        let mut source = String::from("static X: i32 = 1; const C0: [*const i32; 2] = [&X, &X]; ");
        for index in 1..24 {
            let inner = "[".repeat(index) + "[*const i32; 2]" + &"; 2]".repeat(index);
            source += &format!("const C{index}: {inner} = [C{0}, C{0}]; ", index - 1);
        }
        source += "fn main() { let a = C23[1]; }";
        assert_eq!(reached(&source)[1], ["C23", "X"]);
    }
}
