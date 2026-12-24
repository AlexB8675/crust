//! Replaces macro calls and conditional code with the code they stand for.
//!
//! There are no macros yet, so this stage passes files through. See `docs/compiler/expand.md`.

use crust_diagnostics::Diagnostics;
use crust_source::{ExpansionId, IdVec, Span};
use crust_syntax::ast::File;

/// One macro call that was replaced.
pub struct Expansion {
    /// The macro call whose result contained this one.
    pub parent: ExpansionId,
    /// Where the macro was called.
    pub call_site: Span,
}

/// Every macro call in all files. The first entry stands for the code that no macro produced, and is `None`.
pub struct Expansions(pub IdVec<ExpansionId, Option<Expansion>>);

impl Default for Expansions {
    fn default() -> Self {
        let mut all = IdVec::new();
        let root = all.push(None);
        debug_assert_eq!(root, ExpansionId::ROOT);
        Self(all)
    }
}

/// Expands a file, and adds the macro calls in it to `expansions`.
pub fn expand(file: File, _expansions: &mut Expansions, _out: &mut Diagnostics) -> File {
    file
}

#[cfg(test)]
mod tests {
    use super::*;
    use crust_source::{Interner, SourceMap};
    use crust_syntax::{lex, parse, print_ast};

    #[test]
    fn expansion_leaves_a_file_without_macros_unchanged() {
        let (mut sources, mut names, mut out) =
            (SourceMap::default(), Interner::default(), Diagnostics::default());
        let id = sources.add("sum.crust".into(), include_str!("../../../tests/run/sum.crust").into());
        let tokens = lex(id, &sources, &mut names, &mut out);
        let file = parse(&tokens, &names, &mut out);
        let before = print_ast(&file, &names);
        let mut expansions = Expansions::default();
        let expanded = expand(file, &mut expansions, &mut out);
        assert_eq!(print_ast(&expanded, &names), before);
        assert_eq!(expansions.0.len(), 1);
        assert!(expansions.0[ExpansionId::ROOT].is_none());
        assert!(!out.has_errors());
    }
}
