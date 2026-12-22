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

pub struct Expanded {
    pub file: File,
    /// Every macro call. The first entry stands for the code that no macro produced, and is `None`.
    pub expansions: IdVec<ExpansionId, Option<Expansion>>,
}

/// Expands a file.
pub fn expand(file: File, _out: &mut Diagnostics) -> Expanded {
    let mut expansions = IdVec::new();
    let root = expansions.push(None);
    debug_assert_eq!(root, ExpansionId::ROOT);
    Expanded { file, expansions }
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
        let expanded = expand(file, &mut out);
        assert_eq!(print_ast(&expanded.file, &names), before);
        assert_eq!(expanded.expansions.len(), 1);
        assert!(expanded.expansions[ExpansionId::ROOT].is_none());
        assert!(!out.has_errors());
    }
}
