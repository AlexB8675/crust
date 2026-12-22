//! Decides which functions a program needs. Generic functions will be specialized here.
//!
//! See `docs/compiler/mono.md`.

use crust_mir::{Program, TerminatorKind};
use crust_resolve::FnId;
use crust_source::Id;

/// The functions that a program can call: `main`, then the others in the order in which they are found.
pub fn reachable(program: &Program, main: FnId) -> Vec<FnId> {
    let mut found = vec![false; program.fns.len()];
    found[main.index()] = true;
    let mut functions = vec![main];
    let mut next = 0;
    while let Some(id) = functions.get(next) {
        next += 1;
        let blocks = program.fns[*id].body.iter().flat_map(|body| body.blocks.iter());
        for block in blocks {
            if let TerminatorKind::Call { callee, .. } = block.terminator.kind
                && !std::mem::replace(&mut found[callee.index()], true)
            {
                functions.push(callee);
            }
        }
    }
    functions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crust_diagnostics::Diagnostics;
    use crust_mir::BuildOptions;
    use crust_source::{Interner, SourceMap};

    /// The names of the functions that `main` needs.
    fn names(source: &str) -> Vec<String> {
        let (mut sources, mut names, mut out) =
            (SourceMap::default(), Interner::default(), Diagnostics::default());
        let id = sources.add("test.crust".into(), source.into());
        let tokens = crust_syntax::lex(id, &sources, &mut names, &mut out);
        let expanded = crust_expand::expand(crust_syntax::parse(&tokens, &names, &mut out), &mut out);
        let resolutions = crust_resolve::resolve(&expanded.file, &names, &mut out);
        let hir = crust_hir::lower(&expanded, &resolutions, &names, &mut out);
        let mut typed = crust_typeck::check(&hir, &names, &mut out);
        assert!(!out.has_errors(), "{source}");
        let program = crust_mir::build(&hir, &mut typed, BuildOptions { overflow_checks: false });
        let functions = reachable(&program, program.main.unwrap());
        functions.iter().map(|id| names.get(program.fns[*id].name.name).to_string()).collect()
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
}
