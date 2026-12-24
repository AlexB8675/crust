//! Collects what every module defines, so that it can be used before its definition and in other modules.

use std::sync::OnceLock;

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{Id, IdVec, Ident, Interner, Span, Symbol};
use crust_syntax::ast::{File, FnItem, Item, Shape};
use crust_syntax::primitive;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::imports::{Imports, StepId};
use crate::{AdtId, FnId, LibraryId, ModuleId, ModuleTree, Resolution, Resolutions};

/// What a name in a module leads to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Target {
    pub resolution: Resolution,
    /// `"function"`, `"struct"`, `"enum"`, `"constant"`, `"global variable"`, `"variant"` or `"module"`
    pub what: &'static str,
    /// Whether its definition is `pub`.
    pub is_pub: bool,
    /// Where it is defined. Modules have no such place.
    pub defined: Option<Span>,
}

impl Target {
    /// Something with an error that has been reported.
    pub const ERROR: Self = Self { resolution: Resolution::Error, what: "name", is_pub: true, defined: None };

    pub fn module(module: ModuleId) -> Self {
        Self { resolution: Resolution::Module(module), what: "module", is_pub: true, defined: None }
    }
}

/// A name in a module.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    /// Where the module defines it or brings it in.
    pub name: Ident,
    /// Whether other modules can use it under this name.
    pub is_pub: bool,
    /// The `use` that brings it in. `target` is an error until that has been followed.
    pub import: Option<StepId>,
    /// Whether the module has another definition with this name. Then it is an error wherever it is used.
    pub is_clash: bool,
    pub target: Target,
}

/// Everything that has a name in a module.
#[derive(Default)]
pub(crate) struct Contents {
    pub entries: FxHashMap<Symbol, Entry>,
    /// The names in `entries`, in source order.
    pub names: Vec<Symbol>,
    /// Whether a part of its file couldn't be read, so that something with any name may be missing.
    pub is_incomplete: bool,
    /// Whether one of its `use` lines couldn't be read, so that any unknown name may come from there.
    pub has_broken_use: bool,
    /// The first name that each struct and enum has here.
    pub adt_names: FxHashMap<AdtId, Symbol>,
}

/// A variant of an enum, or a function in an `impl` block.
pub(crate) struct Member {
    pub defined: Span,
    pub what: &'static str,
    /// The position of a variant in its enum.
    pub index: u32,
}

pub(crate) struct KnownAdt {
    pub name: Ident,
    pub module: ModuleId,
    pub is_pub: bool,
    /// The names of its variants, in source order.
    pub variants: Vec<Symbol>,
}

/// What all modules define. It no longer changes when the bodies of functions are resolved.
pub(crate) struct Definitions<'a> {
    pub names: &'a Interner,
    pub tree: &'a ModuleTree,
    pub contents: IdVec<ModuleId, Contents>,
    pub adts: IdVec<AdtId, KnownAdt>,
    /// The structs without fields. In a pattern, their name isn't a new variable.
    pub unit_structs: FxHashSet<AdtId>,
    /// The variants of each enum.
    pub members: FxHashMap<(AdtId, Symbol), Member>,
    /// The enums that have a variant of this name.
    pub variants: FxHashMap<Symbol, Vec<AdtId>>,
    /// The names that stand for a library and also for something in the module at the top, which was reported.
    pub library_clashes: FxHashSet<(ModuleId, Symbol)>,
    by_name: OnceLock<ByName>,
}

/// The modules in which something with a name is defined, for suggestions.
struct ByName {
    items: FxHashMap<Symbol, Vec<ModuleId>>,
    modules: FxHashMap<Symbol, Vec<ModuleId>>,
}

/// Two definitions of the same name in one module.
struct Clash {
    module: ModuleId,
    first: Entry,
    second: Entry,
}

struct Collector<'a, 'o> {
    known: Definitions<'a>,
    imports: Imports,
    clashes: Vec<Clash>,
    module: ModuleId,
    out: &'o mut Diagnostics,
    result: Resolutions,
}

/// Collects the items of all modules, and follows every `use`.
pub(crate) fn collect<'a>(
    tree: &'a ModuleTree,
    files: &IdVec<ModuleId, Option<File>>,
    names: &'a Interner,
    out: &mut Diagnostics,
) -> (Definitions<'a>, Resolutions) {
    let known = Definitions {
        names,
        tree,
        contents: files.iter().map(|_| Contents::default()).collect(),
        adts: IdVec::new(),
        unit_structs: FxHashSet::default(),
        members: FxHashMap::default(),
        variants: FxHashMap::default(),
        library_clashes: FxHashSet::default(),
        by_name: OnceLock::new(),
    };
    let result = Resolutions {
        fns: IdVec::new(),
        adts: IdVec::new(),
        consts: IdVec::new(),
        statics: IdVec::new(),
        names: IdVec::new(),
        main: None,
    };
    let module = ModuleId::from_index(0);
    let mut collector =
        Collector { known, imports: Imports::default(), clashes: Vec::new(), module, out, result };
    for (module, file) in files.iter_enumerated() {
        collector.module = module;
        match file {
            Some(file) => file.items.iter().for_each(|item| collector.item(item)),
            None => collector.contents().is_incomplete = tree.modules[module].file.is_some(),
        }
    }
    collector.finish()
}

impl<'a> Collector<'a, '_> {
    fn contents(&mut self) -> &mut Contents {
        &mut self.known.contents[self.module]
    }

    /// Gives an item its id, and makes its name known.
    fn item(&mut self, item: &Item) {
        match item {
            Item::Use(item) => {
                self.contents().has_broken_use |= item.is_broken;
                let Some(tree) = &item.tree else { return };
                for (name, step) in self.imports.add(self.module, tree, item.is_pub) {
                    self.define(Entry {
                        name,
                        is_pub: item.is_pub,
                        import: Some(step),
                        is_clash: false,
                        target: Target::ERROR,
                    });
                }
            }
            Item::Fn(function) => {
                let id = self.function(function);
                let is_top = self.module == self.known.tree.libraries[LibraryId::PROGRAM].root;
                if is_top && self.known.names.get(function.name.name) == "main" {
                    self.result.main.get_or_insert(id);
                }
            }
            Item::Extern(block) => block.fns.iter().for_each(|function| _ = self.function(function)),
            Item::Impl(block) => {
                block.fns.iter().for_each(|function| _ = self.result.fns.push(function.name));
            }
            Item::Const(item) => {
                let id = self.result.consts.push(item.name);
                self.define_item("constant", item.name, item.is_pub, Resolution::Const(id), false);
            }
            Item::Static(item) => {
                let id = self.result.statics.push(item.name);
                self.define_item("global variable", item.name, item.is_pub, Resolution::Static(id), false);
            }
            Item::Struct(item) => {
                let id = self.adt("struct", item.name, item.is_pub, item.is_broken);
                if item.shape == Shape::Unit {
                    self.known.unit_structs.insert(id);
                }
            }
            Item::Enum(item) => {
                let id = self.adt("enum", item.name, item.is_pub, item.is_broken);
                for (index, variant) in (0..).zip(&item.variants) {
                    let name = variant.name;
                    let member = Member { defined: name.span, what: "variant", index };
                    if add_member(&mut self.known.members, id, name, member, self.known.names, self.out) {
                        self.known.variants.entry(name.name).or_default().push(id);
                        self.known.adts[id].variants.push(name.name);
                    }
                }
            }
            Item::Error(_) => self.contents().is_incomplete = true,
        }
    }

    fn adt(&mut self, what: &'static str, name: Ident, is_pub: bool, is_broken: bool) -> AdtId {
        let id = self.result.adts.push(name);
        self.known.adts.push(KnownAdt { name, module: self.module, is_pub, variants: Vec::new() });
        self.define_item(what, name, is_pub, Resolution::Adt(id), is_broken);
        id
    }

    fn function(&mut self, function: &FnItem) -> FnId {
        let id = self.result.fns.push(function.name);
        let is_broken = function.signature_is_broken;
        self.define_item("function", function.name, function.is_pub, Resolution::Fn(id), is_broken);
        id
    }

    /// Makes the name of an item known. One that is broken is an error wherever it is used.
    fn define_item(
        &mut self,
        what: &'static str,
        name: Ident,
        is_pub: bool,
        resolution: Resolution,
        is_broken: bool,
    ) {
        let mut target = Target { resolution, what, is_pub, defined: Some(name.span) };
        let is_built_in = self.is_built_in(name, target);
        if is_built_in && self.contents().entries.contains_key(&name.name) {
            return;
        }
        if is_built_in || is_broken {
            target.resolution = Resolution::Error;
        }
        self.define(Entry { name, is_pub, import: None, is_clash: false, target });
    }

    /// Whether something has the name of a built-in type, which is reported. A function can have it, since that is
    /// only used where a type can't be.
    fn is_built_in(&mut self, name: Ident, target: Target) -> bool {
        let shown = self.known.names.get(name.name);
        if primitive(shown).is_none() || matches!(target.resolution, Resolution::Fn(_) | Resolution::Error) {
            return false;
        }
        self.out.push(Diagnostic::error(Code::E0201, name.span, format!("`{shown}` is a built-in type")));
        true
    }

    /// Adds a name to the module. If that has it already, both count as errors wherever the name is used.
    fn define(&mut self, entry: Entry) {
        let contents = &mut self.known.contents[self.module];
        if let Some(first) = contents.entries.get_mut(&entry.name.name) {
            self.clashes.push(Clash { module: self.module, first: *first, second: entry });
            first.is_clash = true;
            return;
        }
        contents.entries.insert(entry.name.name, entry);
        contents.names.push(entry.name.name);
    }

    /// Follows every `use`, and checks what depends on where they lead.
    fn finish(mut self) -> (Definitions<'a>, Resolutions) {
        self.check_libraries();
        self.imports.follow_all(&self.known, self.out);
        for module in self.known.contents.ids() {
            self.module = module;
            for index in 0..self.contents().names.len() {
                let name = self.contents().names[index];
                self.finish_entry(name);
            }
        }
        for Clash { module, mut first, mut second } in std::mem::take(&mut self.clashes) {
            for entry in [&mut first, &mut second] {
                entry.target = entry.import.map_or(entry.target, |step| self.imports.target(step));
            }
            // `use json;` and a function `json`: this is the mistake that was reported for the library.
            if self.known.library_clashes.contains(&(module, first.name.name)) {
                continue;
            }
            let error = clash(self.known.names, first, second);
            self.out.push(error);
        }
        (self.known, self.result)
    }

    /// Reports each library with the name of something at the top of the project that uses it. A `use` could mean
    /// either.
    fn check_libraries(&mut self) {
        let Definitions { tree, names, .. } = self.known;
        for library in tree.libraries.iter() {
            for (used, listed) in &library.uses {
                let name = tree.libraries[*used].name;
                let shown = names.get(name);
                let module = tree.child(library.root, name);
                let first = self.known.contents[library.root].entries.get(&name);
                let clashes = self.clashes.iter().map(|clash| (clash.module, &clash.second));
                let others = clashes.filter(|(module, _)| *module == library.root).map(|(_, second)| second);
                // A `use` of the library itself has the same name too.
                let mut items = first.into_iter().chain(others).filter(|entry| entry.import.is_none());
                let item = items.find(|entry| entry.name.name == name);
                let (what, place) = match (module, item) {
                    (Some(module), _) => {
                        ("module", tree.modules[module].file.map(|file| Span::new(file, 0, 0)))
                    }
                    (None, Some(item)) => (item.target.what, Some(item.name.span)),
                    (None, None) => continue,
                };
                let message = format!(
                    "the library `{shown}` and the {what} `{shown}` of this project have the same name"
                );
                let mut error = Diagnostic::error(Code::E0210, *listed, message);
                if let Some(place) = place {
                    error = error.also(place, format!("the {what} `{shown}`"));
                }
                self.out.push(error.help(format!("give the {what} another name")));
                self.known.library_clashes.insert((library.root, name));
            }
        }
    }

    fn finish_entry(&mut self, name: Symbol) {
        let mut entry = self.contents().entries[&name];
        if let Some(step) = entry.import {
            entry.target = self.imports.target(step);
            if self.is_built_in(entry.name, entry.target) {
                entry.target = Target::ERROR;
            }
        }
        if entry.is_clash {
            entry.target.resolution = Resolution::Error;
        } else if let Some(child) = self.known.tree.child(self.module, name)
            && entry.target.resolution != Resolution::Module(child)
        {
            // A `use` with a mistake was probably meant for the module.
            if entry.import.is_none() || entry.target.resolution != Resolution::Error {
                let message = format!("the name `{}` is defined twice", self.known.names.get(name));
                let error = Diagnostic::error(Code::E0201, entry.name.span, message);
                self.out.push(error.help("there is a module with this name; rename one of them"));
            }
            entry.target = Target::module(child);
        }
        if let Resolution::Adt(adt) = entry.target.resolution {
            self.contents().adt_names.entry(adt).or_insert(name);
        }
        self.contents().entries.insert(name, entry);
    }
}

fn clash(names: &Interner, first: Entry, second: Entry) -> Diagnostic {
    let is_same_kind =
        [first, second].iter().all(|entry| entry.import.is_none()) && first.target.what == second.target.what;
    let what = if is_same_kind { second.target.what } else { "name" };
    let message = format!("the {what} `{}` is defined twice", names.get(second.name.name));
    let label = |entry: Entry, defined, brought_in| if entry.import.is_some() { brought_in } else { defined };
    let mut error = Diagnostic::error(Code::E0201, second.name.span, message)
        .label(label(second, "defined again here", "brought in here"))
        .also(first.name.span, label(first, "first defined here", "first brought in here"));
    let from_uses = [first, second].into_iter().filter(|entry| entry.import.is_some());
    let mut places: Vec<Span> = from_uses.filter_map(|entry| entry.target.defined).collect();
    places.dedup();
    for place in places {
        error = error.also(place, "this is what the `use` brings in");
    }
    let is_same = first.target.resolution == second.target.resolution;
    if is_same && first.target.resolution != Resolution::Error {
        error = error.help("one `use` is enough");
    }
    error
}

pub(crate) fn defined_twice(names: &Interner, what: &str, second: Ident, first: Span) -> Diagnostic {
    let message = format!("the {what} `{}` is defined twice", names.get(second.name));
    Diagnostic::error(Code::E0201, second.span, message)
        .label("defined again here")
        .also(first, "first defined here")
}

/// Notes a variant or a function that belongs to a type. Returns `false` and reports it if the name is taken.
pub(crate) fn add_member(
    members: &mut FxHashMap<(AdtId, Symbol), Member>,
    adt: AdtId,
    name: Ident,
    member: Member,
    names: &Interner,
    out: &mut Diagnostics,
) -> bool {
    use std::collections::hash_map::Entry;
    match members.entry((adt, name.name)) {
        Entry::Vacant(entry) => {
            entry.insert(member);
            true
        }
        Entry::Occupied(mut entry) => {
            let first = entry.get_mut();
            let what = if first.what == member.what { member.what } else { "name" };
            out.push(defined_twice(names, what, name, first.defined));
            false
        }
    }
}

impl Definitions<'_> {
    /// The library that a module belongs to.
    pub fn library(&self, module: ModuleId) -> LibraryId {
        self.tree.modules[module].library
    }

    /// The path of an item, as a `use` line in `module` has it.
    pub fn use_path(&self, module: ModuleId, owner: ModuleId, name: Symbol) -> String {
        self.tree.path_from(self.library(module), owner, self.names.get(name), self.names)
    }

    /// Whether `module` could have a `use` for a type.
    pub fn can_bring_in(&self, module: ModuleId, adt: &KnownAdt) -> bool {
        let (library, owner) = (self.library(module), self.library(adt.module));
        let is_near = library == owner || self.tree.lists(library, owner);
        is_near && self.tree.can_use(module, adt.module, adt.is_pub)
    }

    fn by_name(&self) -> &ByName {
        self.by_name.get_or_init(|| {
            let mut all = ByName { items: FxHashMap::default(), modules: FxHashMap::default() };
            for (id, module) in self.tree.modules.iter_enumerated() {
                all.modules.entry(module.name).or_default().push(id);
                for name in &self.contents[id].names {
                    if self.contents[id].entries[name].import.is_none() {
                        all.items.entry(*name).or_default().push(id);
                    }
                }
            }
            all
        })
    }

    /// An item with this name that `module` could bring in, and that fits.
    pub fn item_elsewhere(
        &self,
        module: ModuleId,
        name: Symbol,
        fits: impl Fn(Resolution) -> bool,
    ) -> Option<ModuleId> {
        let owners = self.by_name().items.get(&name)?.iter().copied();
        self.nearest(
            module,
            owners.filter(|owner| {
                let target = self.contents[*owner].entries[&name].target;
                fits(target.resolution) && self.tree.can_use(module, *owner, target.is_pub)
            }),
        )
    }

    /// A module with this name that `module` could bring in.
    pub fn module_elsewhere(&self, module: ModuleId, name: Symbol) -> Option<ModuleId> {
        self.nearest(
            module,
            self.by_name().modules.get(&name)?.iter().copied().filter(|found| {
                // The top of its own library has no path.
                self.tree.modules[*found].parent.is_some() || self.library(*found) != self.library(module)
            }),
        )
    }

    /// The first module of the same library, or else of one that can be used in it.
    fn nearest(&self, module: ModuleId, mut all: impl Iterator<Item = ModuleId>) -> Option<ModuleId> {
        let library = self.library(module);
        let mut other = None;
        let own = all.find(|found| {
            let found_library = self.library(*found);
            if other.is_none() && self.tree.lists(library, found_library) {
                other = Some(*found);
            }
            found_library == library
        });
        own.or(other)
    }
}
