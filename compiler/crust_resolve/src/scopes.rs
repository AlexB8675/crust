//! The variables that are visible at one point of a function.

use crust_source::{Ident, Symbol};
use crust_syntax::ast::NodeId;
use rustc_hash::FxHashMap;

/// A stack of scopes. Finding a name takes one hash lookup, however many scopes are open.
#[derive(Default)]
pub struct Scopes {
    visible: FxHashMap<Symbol, NodeId>,
    /// Every definition in the open scopes, with what the name meant before it.
    defined: Vec<(Ident, Option<NodeId>)>,
    /// Whether a pattern in the open scopes has a syntax error, so that it could define any name.
    pub is_incomplete: bool,
}

/// Marks where a scope started.
pub struct ScopeStart {
    defined: usize,
    is_incomplete: bool,
}

impl Scopes {
    pub fn enter(&self) -> ScopeStart {
        ScopeStart { defined: self.defined.len(), is_incomplete: self.is_incomplete }
    }

    /// Ends the scope: every name means again what it meant before.
    pub fn leave(&mut self, start: ScopeStart) {
        self.is_incomplete = start.is_incomplete;
        for (ident, before) in self.defined.drain(start.defined..).rev() {
            match before {
                Some(id) => self.visible.insert(ident.name, id),
                None => self.visible.remove(&ident.name),
            };
        }
    }

    pub fn define(&mut self, ident: Ident, id: NodeId) {
        let before = self.visible.insert(ident.name, id);
        self.defined.push((ident, before));
    }

    pub fn find(&self, name: Symbol) -> Option<NodeId> {
        self.visible.get(&name).copied()
    }

    /// The names in the open scopes, in the order they were defined. There are at most `most`, the last ones.
    pub fn last_names(&self, most: usize) -> Vec<Symbol> {
        let first = self.defined.len().saturating_sub(most);
        self.defined[first..].iter().map(|(ident, _)| ident.name).collect()
    }
}
