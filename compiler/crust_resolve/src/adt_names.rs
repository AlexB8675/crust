//! How to write the name of a struct or an enum in a module, for errors that say what to write.

use crust_source::{IdVec, Interner, Symbol};
use rustc_hash::FxHashMap;

use crate::{AdtId, ModuleId, ModuleTree};

/// The first name that each struct and enum has in every module that defines it or brings it in.
pub type AdtNames = IdVec<ModuleId, FxHashMap<AdtId, Symbol>>;

/// How code in one module can write a struct or an enum.
pub struct AdtName {
    pub name: String,
    /// The path that needs a `use` first.
    pub missing_use: Option<String>,
}

impl AdtName {
    /// `known` is the name that it has in `module`, if there is one. `owner` defines it as `name`.
    pub fn new(
        tree: &ModuleTree,
        names: &Interner,
        module: ModuleId,
        known: Option<Symbol>,
        (owner, name): (ModuleId, Symbol),
    ) -> Self {
        let missing_use = known.is_none().then(|| {
            let library = tree.modules[module].library;
            tree.path_from(library, owner, names.get(name), names)
        });
        Self { name: names.get(known.unwrap_or(name)).into(), missing_use }
    }

    /// The help to write `written`, which starts with the name.
    pub fn how_to_write(&self, written: &str) -> String {
        match &self.missing_use {
            None => format!("write `{written}`"),
            Some(path) => format!("add `use {path};`, and write `{written}`"),
        }
    }

    /// The help for something like a variant that was probably meant.
    pub fn did_you_mean(&self, member: &str) -> String {
        let written = format!("{}::{member}", self.name);
        if self.missing_use.is_some() {
            return self.how_to_write(&written);
        }
        format!("did you mean `{written}`?")
    }
}
