//! The modules of a program and of the libraries that it uses.

use crust_source::{FileId, IdVec, Interner, Span, Symbol};
use rustc_hash::FxHashMap;

crust_source::define_id!(
    /// A module, numbered library by library, parents before those below them.
    pub struct ModuleId
);

crust_source::define_id!(
    /// The program or a library.
    pub struct LibraryId
);

impl LibraryId {
    /// The program itself. When only a library is checked, it takes this place.
    pub const PROGRAM: Self = Self(0);
}

#[derive(Clone, Debug)]
pub struct Module {
    /// For the module at the top, the name of its library.
    pub name: Symbol,
    pub library: LibraryId,
    /// `None` for the module at the top of a library.
    pub parent: Option<ModuleId>,
    /// `None` if it is only a folder with other modules in it.
    pub file: Option<FileId>,
    /// The modules directly below it, in the order they were added.
    pub children: Vec<ModuleId>,
}

#[derive(Clone, Debug)]
pub struct Library {
    /// Empty for a single file, which has no name.
    pub name: Symbol,
    /// The module at the top.
    pub root: ModuleId,
    /// The libraries whose names can be used in it, each with the place in its `crust.toml` that lists it.
    pub uses: Vec<(LibraryId, Span)>,
}

#[derive(Clone, Debug, Default)]
pub struct ModuleTree {
    pub modules: IdVec<ModuleId, Module>,
    /// The program comes first.
    pub libraries: IdVec<LibraryId, Library>,
    /// The module with a name directly below another one.
    children: FxHashMap<(ModuleId, Symbol), ModuleId>,
}

impl ModuleTree {
    /// The tree of a program that is a single file.
    pub fn single_file(file: FileId) -> Self {
        let mut tree = Self::default();
        tree.add_library(Symbol::EMPTY, Some(file));
        tree
    }

    /// Adds a library with the module at its top. The first one is the program.
    pub fn add_library(&mut self, name: Symbol, file: Option<FileId>) -> LibraryId {
        let library = self.libraries.next_id();
        let root = self.modules.push(Module { name, library, parent: None, file, children: Vec::new() });
        self.libraries.push(Library { name, root, uses: Vec::new() })
    }

    /// Adds a module directly below another one, which has none with this name yet.
    pub fn add_module(&mut self, parent: ModuleId, name: Symbol, file: Option<FileId>) -> ModuleId {
        let library = self.modules[parent].library;
        let id =
            self.modules.push(Module { name, library, parent: Some(parent), file, children: Vec::new() });
        self.modules[parent].children.push(id);
        let known = self.children.insert((parent, name), id);
        debug_assert!(known.is_none(), "two modules have the same name");
        id
    }

    /// The module with this name directly below another one.
    pub fn child(&self, parent: ModuleId, name: Symbol) -> Option<ModuleId> {
        self.children.get(&(parent, name)).copied()
    }

    /// The module at the top of the library that a module belongs to.
    pub fn root_of(&self, module: ModuleId) -> ModuleId {
        self.libraries[self.modules[module].library].root
    }

    /// The library with this name that can be used in a module.
    pub fn used_library(&self, module: ModuleId, name: Symbol) -> Option<&Library> {
        let uses = &self.libraries[self.modules[module].library].uses;
        uses.iter().map(|(library, _)| &self.libraries[*library]).find(|library| library.name == name)
    }

    /// Whether `library` can use the names of `other`.
    pub fn lists(&self, library: LibraryId, other: LibraryId) -> bool {
        self.libraries[library].uses.iter().any(|(listed, _)| *listed == other)
    }

    /// Whether a module is `outer`, or somewhere below it.
    pub fn is_inside(&self, module: ModuleId, outer: ModuleId) -> bool {
        let mut parents = std::iter::successors(Some(module), |module| self.modules[*module].parent);
        parents.any(|module| module == outer)
    }

    /// The path of a module as `use` lines in `library` have it, such as `shapes::round`. Empty for the module at the
    /// top of the same library.
    pub fn module_path(&self, library: LibraryId, module: ModuleId, names: &Interner) -> String {
        self.join(module, names, |top| top.library != library)
    }

    /// The path of something in a module, as `use` lines in `library` have it.
    pub fn path_from(&self, library: LibraryId, module: ModuleId, name: &str, names: &Interner) -> String {
        append(self.module_path(library, module, names), name)
    }

    /// The path of something in a module, starting with the name of its program or library. This is unique.
    pub fn full_path(&self, module: ModuleId, name: &str, names: &Interner) -> String {
        append(self.join(module, names, |_| true), name)
    }

    /// Joins the names of a module and of those above it. `is_shown` decides about the one at the top.
    fn join(&self, module: ModuleId, names: &Interner, is_shown: impl Fn(&Module) -> bool) -> String {
        let parents = std::iter::successors(Some(module), |module| self.modules[*module].parent);
        let shown = parents
            .map(|module| &self.modules[module])
            .filter(|module| module.parent.is_some() || module.name != Symbol::EMPTY && is_shown(module));
        let mut parts: Vec<&str> = shown.map(|module| names.get(module.name)).collect();
        parts.reverse();
        parts.join("::")
    }
}

fn append(mut path: String, name: &str) -> String {
    if !path.is_empty() {
        path += "::";
    }
    path + name
}
