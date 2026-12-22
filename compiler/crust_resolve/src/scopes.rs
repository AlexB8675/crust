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
}

/// Marks where a scope started.
pub struct ScopeStart(usize);

impl Scopes {
    pub fn enter(&self) -> ScopeStart {
        ScopeStart(self.defined.len())
    }

    /// Ends the scope: every name means again what it meant before.
    pub fn leave(&mut self, start: ScopeStart) {
        for (ident, before) in self.defined.drain(start.0..).rev() {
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

    /// The names in the open scopes, in the order they were defined.
    pub fn names(&self) -> impl Iterator<Item = Symbol> {
        self.defined.iter().map(|(ident, _)| ident.name)
    }
}
