//! Finds out what every name refers to.
//!
//! See `docs/compiler/resolve.md`.

mod adt_names;
mod bodies;
mod findings;
mod imports;
mod items;
mod modules;
mod names;
mod patterns;
mod scopes;
mod suggest;
#[cfg(test)]
mod tests;
mod visibility;

use crust_diagnostics::Diagnostics;
use crust_source::{IdVec, Ident, Interner};
use crust_syntax::ast::{EnumItem, File, FnItem, GlobalItem, ImplItem, Item, Lost, NodeId, StructItem};
pub use crust_syntax::{PrimitiveType, primitive};
use rustc_hash::FxHashMap;

pub use adt_names::{AdtName, AdtNames};
pub use findings::{Findings, Search};
use items::Member;
pub use modules::{Library, LibraryId, Module, ModuleId, ModuleTree};
pub use suggest::Suggester;
pub use visibility::private;

crust_source::define_id!(
    /// A function, `extern` ones included, numbered module by module, in source order.
    pub struct FnId
);

crust_source::define_id!(
    /// A struct or an enum, numbered module by module, in source order.
    pub struct AdtId
);

crust_source::define_id!(
    /// A constant, numbered module by module, in source order.
    pub struct ConstId
);

crust_source::define_id!(
    /// A global variable, numbered module by module, in source order.
    pub struct StaticId
);

/// What a name refers to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resolution {
    /// The variable that the pattern, parameter or `self` with this id defines.
    Local(NodeId),
    Fn(FnId),
    Adt(AdtId),
    /// A variant of an enum, by its position.
    Variant(AdtId, u32),
    /// Something else in a type, such as `new` in `P::new`. It may not exist, because that depends on the `impl` blocks
    /// of the type.
    Member(AdtId),
    Const(ConstId),
    Static(StaticId),
    /// Only paths and `use` lines lead to modules, so this isn't among the results.
    Module(ModuleId),
    /// Nothing, or something with an error of its own. Either way it has been reported.
    Error,
}

pub struct Resolutions {
    pub fns: IdVec<FnId, Ident>,
    pub adts: IdVec<AdtId, Ident>,
    pub consts: IdVec<ConstId, Ident>,
    pub statics: IdVec<StaticId, Ident>,
    /// What each name in a module refers to, by the id of the expression, type or pattern it is written in. Built-in
    /// types and what is in them are left out, and so are the names of new variables.
    pub names: IdVec<ModuleId, FxHashMap<NodeId, Resolution>>,
    /// The function a program starts at, which the module at the top defines or brings in as `main`.
    pub main: Option<FnId>,
    pub adt_names: AdtNames,
    /// What may be missing in each library because it couldn't be read.
    pub lost: IdVec<LibraryId, Lost>,
}

/// Resolves every name in all modules, and checks that every type exists. `files` has the file of each module, or
/// `None` if there is none or it can't be read, which was reported.
pub fn resolve(
    tree: &ModuleTree,
    files: &IdVec<ModuleId, Option<File>>,
    names: &Interner,
    out: &mut Diagnostics,
) -> Resolutions {
    let (mut known, mut result) = items::collect(tree, files, names, out);
    let mut functions = Vec::new();
    let modules = Findings::map(
        files.iter_enumerated(),
        |(_, file)| file.as_ref().map_or(0, File::weight),
        |(module, file)| {
            file.as_ref().map(|file| bodies::resolve_module(&known, module, file)).unwrap_or_default()
        },
        &mut Suggester::default(),
        out,
    );
    for resolved in modules {
        result.names.push(resolved.names);
        functions.extend(resolved.functions);
    }
    // They can be anywhere in the project, so only now all of them are known.
    for (adt, name) in functions {
        let member = Member { name, what: "function", index: 0 };
        items::add_member(&mut known.members, adt, member, names, out);
    }
    result.adt_names = known.adt_names;
    result
}

/// What a function is written in.
#[derive(Clone, Copy)]
pub enum Container<'a> {
    File,
    Extern,
    Impl(&'a ImplItem),
}

/// The functions of a file in source order, which is the order of their [`FnId`]s.
pub fn functions(file: &File) -> impl Iterator<Item = (&FnItem, Container<'_>)> {
    file.items.iter().flat_map(|item| {
        let (functions, container) = match item {
            Item::Fn(function) => (std::slice::from_ref(function), Container::File),
            Item::Extern(block) => (&block.fns[..], Container::Extern),
            Item::Impl(block) => (&block.fns[..], Container::Impl(block)),
            _ => (&[][..], Container::File),
        };
        functions.iter().map(move |function| (function, container))
    })
}

/// A type that a file defines.
#[derive(Clone, Copy)]
pub enum AdtItem<'a> {
    Struct(&'a StructItem),
    Enum(&'a EnumItem),
}

/// The structs and enums of a file in source order, which is the order of their [`AdtId`]s.
pub fn adts(file: &File) -> impl Iterator<Item = AdtItem<'_>> {
    file.items.iter().filter_map(|item| match item {
        Item::Struct(item) => Some(AdtItem::Struct(item)),
        Item::Enum(item) => Some(AdtItem::Enum(item)),
        _ => None,
    })
}

/// The constants of a file in source order, which is the order of their [`ConstId`]s.
pub fn consts(file: &File) -> impl Iterator<Item = &GlobalItem> {
    file.items.iter().filter_map(|item| match item {
        Item::Const(item) => Some(item),
        _ => None,
    })
}

/// The global variables of a file in source order, which is the order of their [`StaticId`]s.
pub fn statics(file: &File) -> impl Iterator<Item = &GlobalItem> {
    file.items.iter().filter_map(|item| match item {
        Item::Static(item) => Some(item),
        _ => None,
    })
}
