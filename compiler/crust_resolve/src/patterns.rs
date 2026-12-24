//! Finds the variables that a pattern defines.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Symbol};
use crust_syntax::ast::{NodeId, Pattern, PatternKind};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::Resolution;
use crate::bodies::Resolver;
use crate::names::Wanted;

/// The variables that a pattern defines.
#[derive(Default)]
struct Variables {
    /// In source order.
    all: Vec<(Ident, NodeId)>,
    /// The position of each name in `all`.
    known: FxHashMap<Symbol, usize>,
    /// Those that may have been meant as variants, because some enum has one of this name.
    like_variants: Vec<(Ident, NodeId)>,
    /// Whether something in the pattern has a syntax error, so that variables may be missing.
    is_incomplete: bool,
}

impl Variables {
    fn find(&self, name: Symbol) -> Option<(Ident, NodeId)> {
        self.known.get(&name).map(|&index| self.all[index])
    }

    /// Adds a variable, or returns the one that already has this name.
    fn add(&mut self, name: Ident, id: NodeId) -> Option<(Ident, NodeId)> {
        let known = self.find(name.name);
        if known.is_none() {
            self.known.insert(name.name, self.all.len());
            self.all.push((name, id));
        }
        known
    }
}

impl Resolver<'_> {
    /// Resolves the names in a pattern, and makes its variables visible.
    pub(super) fn pattern(&mut self, pattern: &Pattern) {
        let mut variables = Variables::default();
        self.variables(pattern, &mut variables);
        self.scopes.is_incomplete |= variables.is_incomplete;
        for (name, id) in variables.all {
            self.scopes.define(name, id);
        }
    }

    fn variables(&mut self, pattern: &Pattern, found: &mut Variables) {
        match &pattern.kind {
            PatternKind::Bind { id, mutable, name } => {
                let item = self.entry(name.name).map(|entry| entry.target.resolution);
                let is_unit_struct = |adt| self.known.unit_structs.contains(&adt);
                match item {
                    Some(item @ Resolution::Adt(adt)) if !mutable && is_unit_struct(adt) => {
                        self.result.names.insert(*id, item);
                    }
                    Some(item @ (Resolution::Const(_) | Resolution::Variant(..))) if !mutable => {
                        self.result.names.insert(*id, item);
                    }
                    Some(Resolution::Static(_)) if !mutable => {
                        self.global_as_pattern(*name);
                        self.result.names.insert(*id, Resolution::Error);
                    }
                    _ => {
                        if !mutable && self.owner_of_variant(name.name).is_some() {
                            found.like_variants.push((*name, *id));
                        }
                        self.variable(*name, *id, found);
                    }
                }
            }
            PatternKind::Pointer(inner) => self.variables(inner, found),
            PatternKind::Tuple(patterns) => {
                patterns.iter().for_each(|pattern| self.variables(pattern, found));
            }
            PatternKind::Path { id, path } => self.path(*id, path, Wanted::Pattern),
            PatternKind::TupleStruct { id, path, fields } => {
                self.path(*id, path, Wanted::Shape);
                fields.iter().for_each(|field| self.variables(field, found));
            }
            PatternKind::Struct { id, path, fields, .. } => {
                self.path(*id, path, Wanted::Shape);
                fields.iter().for_each(|field| self.variables(&field.pattern, found));
            }
            PatternKind::Or(alternatives) => self.alternatives(alternatives, found),
            PatternKind::Error => found.is_incomplete = true,
            PatternKind::Range { from, to } => self.exprs([&**from, to]),
            PatternKind::Any | PatternKind::Literal(_) => {}
        }
    }

    fn variable(&mut self, name: Ident, id: NodeId, found: &mut Variables) {
        if let Some((first, _)) = found.add(name, id) {
            self.defined_twice("variable", name, first.span);
        }
    }

    /// Finds the variables that every alternative defines. In the later ones, a name refers to the variable of the
    /// first alternative. Where the alternatives differ, a name that some enum has as a variant isn't a variable.
    fn alternatives(&mut self, alternatives: &[Pattern], found: &mut Variables) {
        let mut first = Variables::default();
        let mut missing = None;
        for (index, alternative) in alternatives.iter().enumerate() {
            let mut variables = Variables::default();
            self.variables(alternative, &mut variables);
            first.is_incomplete |= variables.is_incomplete;
            first.like_variants.append(&mut variables.like_variants);
            if index > 0 && missing.is_none() {
                let unknown = first.all.iter().find(|(name, _)| variables.find(name.name).is_none());
                missing = unknown.map(|(name, _)| (*name, alternative.span));
            }
            for (name, id) in variables.all {
                if let Some((_, first)) = first.add(name, id) {
                    self.result.names.insert(id, Resolution::Local(first));
                } else if index > 0 && missing.is_none() {
                    missing = Some((name, alternatives[0].span));
                }
            }
        }
        if missing.is_some() && !first.like_variants.is_empty() {
            let mut reported = FxHashSet::default();
            for (name, id) in std::mem::take(&mut first.like_variants) {
                self.variant_as_variable(name);
                self.result.names.insert(id, Resolution::Error);
                reported.insert(name.name);
            }
            first.all.retain(|(name, _)| !reported.contains(&name.name));
            first.is_incomplete = true;
        }
        // The later ones of the same name refer to the first one.
        let mut like_variants = std::mem::take(&mut first.like_variants);
        like_variants.retain(|(name, id)| first.find(name.name).is_some_and(|(_, first)| first == *id));
        found.like_variants.append(&mut like_variants);
        if let Some((name, alternative)) = missing
            && !first.is_incomplete
        {
            let message =
                format!("the variable `{}` isn't in every alternative", self.known.names.get(name.name));
            let error = Diagnostic::error(Code::E0321, alternative, message).label("missing here");
            self.out
                .push(error.also(name.span, "defined here").help("write `_` for a value that isn't needed"));
        }
        found.is_incomplete |= first.is_incomplete;
        first.all.into_iter().for_each(|(name, id)| self.variable(name, id, found));
    }

    pub(super) fn global_as_pattern(&mut self, name: Ident) {
        let message = format!("the global variable `{}` can't be a pattern", self.known.names.get(name.name));
        let error = Diagnostic::error(Code::E0310, name.span, message).label("not a constant");
        self.out.push(error.help("compare it with `==`"));
    }

    /// Reports a new variable that has the name of a variant.
    fn variant_as_variable(&mut self, name: Ident) {
        let owner = self.owner_of_variant(name.name).expect("it was found");
        let owner = self.known.adt_name(self.module, owner);
        let shown = self.known.names.get(name.name);
        let message = format!("`{shown}` is a new variable here, not a variant");
        let error = Diagnostic::error(Code::E0320, name.span, message).label("this fits every value");
        self.out.push(error.help(owner.how_to_write(&format!("{}::{shown}", owner.name))));
    }
}
