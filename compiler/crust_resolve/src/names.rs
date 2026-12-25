//! Finds what names and paths refer to at one place in a module, and reports those that lead nowhere.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Symbol};
use crust_syntax::ast::{NodeId, Path};
use crust_syntax::{PrimitiveType, primitive};

use crate::bodies::Resolver;
use crate::imports::{last_name, private_entry, visible_names};
use crate::items::{Entry, Target};
use crate::{AdtId, ModuleId, Resolution};

/// How many variables an unknown name is compared with. Each such name needs a copy of them.
const MOST_LOCALS: usize = 1_000;

/// What a path is used as.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wanted {
    /// `called` says whether it is the function of a call.
    Value {
        called: bool,
    },
    Type,
    /// A struct or a variant, in front of its fields or in a pattern.
    Shape,
    /// A shape or a constant.
    Pattern,
}

impl Wanted {
    fn code(self) -> Code {
        if let Self::Value { .. } = self { Code::E0200 } else { Code::E0202 }
    }
}

impl<'a> Resolver<'a> {
    /// What a name means in this module, outside of functions.
    pub(super) fn entry(&self, name: Symbol) -> Option<&Entry> {
        self.known.contents[self.module].entries.get(&name)
    }

    fn shown(&self, name: Ident) -> &str {
        self.known.names.get(name.name)
    }

    /// Finds what the path of the expression, type or pattern `id` refers to. Built-in types and what is in them get
    /// no entry.
    pub(super) fn path(&mut self, id: NodeId, path: &Path, wanted: Wanted) {
        let found = match (&path.prefix[..], wanted) {
            ([], Wanted::Value { called }) => Some(self.name(path.name, called)),
            ([], _) => self.type_name(path.name, wanted).map(|target| target.resolution),
            ([first, others @ ..], _) => self.long_path(*first, others, path.name, wanted),
        };
        if let Some(found) = found {
            self.result.names.insert(id, found);
        }
    }

    /// Finds what the name of a type refers to, or returns `None` for a built-in type.
    fn type_name(&mut self, name: Ident, wanted: Wanted) -> Option<Target> {
        if primitive(self.shown(name)).is_some() {
            if wanted == Wanted::Type {
                return None;
            }
            self.error(Code::E0202, name, format!("`{}` isn't a struct", self.shown(name)));
            return Some(Target::ERROR);
        }
        if name.name == Symbol::SELF_TYPE {
            return Some(self.self_type(name));
        }
        let Some(target) = self.entry(name.name).map(|entry| entry.target) else {
            self.unknown_type(name);
            return Some(Target::ERROR);
        };
        Some(self.check_kind(name, target, wanted))
    }

    /// What `Self` stands for. Outside of an `impl` block, this is reported.
    fn self_type(&mut self, name: Ident) -> Target {
        if let Some(resolution) = self.self_type {
            return Target { resolution, ..Target::ERROR };
        }
        let error = Diagnostic::error(Code::E0202, name.span, "`Self` only exists in an `impl` block");
        self.out.push(error.help("write the name of the type"));
        Target::ERROR
    }

    /// Reports what a name refers to if it can't be used like this.
    fn check_kind(&mut self, name: Ident, target: Target, wanted: Wanted) -> Target {
        let expected = match (target.resolution, wanted) {
            (Resolution::Module(_), Wanted::Value { .. }) => "value",
            (Resolution::Adt(_) | Resolution::Error, _) | (_, Wanted::Value { .. }) => return target,
            (Resolution::Variant(..) | Resolution::Member(_), Wanted::Shape | Wanted::Pattern) => {
                return target;
            }
            (Resolution::Const(_), Wanted::Pattern) => return target,
            (Resolution::Static(_), Wanted::Pattern) => {
                self.global_as_pattern(name);
                return Target::ERROR;
            }
            _ => "type",
        };
        self.wrong_kind(wanted.code(), expected, name, target);
        Target::ERROR
    }

    fn wrong_kind(&mut self, code: Code, expected: &str, name: Ident, target: Target) {
        let message = format!("expected a {expected}, found the {} `{}`", target.what, self.shown(name));
        self.error(code, name, message);
    }

    fn error(&mut self, code: Code, name: Ident, message: String) {
        self.out.push(Diagnostic::error(code, name.span, message));
    }

    /// Finds what a path with `::` refers to, or returns `None` for something in a built-in type.
    fn long_path(
        &mut self,
        first: Ident,
        others: &[Ident],
        last: Ident,
        wanted: Wanted,
    ) -> Option<Resolution> {
        if primitive(self.shown(first)).is_some() {
            match (others, wanted) {
                ([], Wanted::Value { .. }) => return None,
                ([], Wanted::Shape | Wanted::Pattern) => {
                    self.error(Code::E0202, first, format!("`{}` isn't an enum", self.shown(first)));
                }
                ([], Wanted::Type) => _ = self.no_inner_type(first, last),
                ([second, ..], _) => _ = self.no_inner_type(first, *second),
            }
            return Some(Resolution::Error);
        }
        let mut target = self.path_start(first, others.is_empty(), wanted);
        let mut before = first;
        for (index, name) in others.iter().chain([&last]).enumerate() {
            let is_last = index == others.len();
            target = match target.resolution {
                Resolution::Error => return Some(Resolution::Error),
                Resolution::Module(owner) => self.in_module(owner, *name, is_last, wanted),
                Resolution::Adt(adt) if is_last => self.in_type(adt, *name),
                Resolution::Adt(_) | Resolution::Member(_) => self.no_inner_type(before, *name),
                _ => {
                    self.wrong_kind(Code::E0202, "type", before, target);
                    Target::ERROR
                }
            };
            before = *name;
        }
        if wanted == Wanted::Type && matches!(target.resolution, Resolution::Member(_)) {
            let owner = *others.last().unwrap_or(&first);
            target = self.no_inner_type(owner, last);
        }
        Some(self.check_kind(last, target, wanted).resolution)
    }

    fn no_inner_type(&mut self, owner: Ident, name: Ident) -> Target {
        let message = format!("there is no type `{}` in `{}`", self.shown(name), self.shown(owner));
        self.error(Code::E0202, name, message);
        Target::ERROR
    }

    /// Finds a variant, or leaves the name to later stages, which know the functions of each type.
    fn in_type(&self, adt: AdtId, name: Ident) -> Target {
        let (resolution, what) = match self.known.members.get(&(adt, name.name)) {
            Some(member) => (Resolution::Variant(adt, member.index), "variant"),
            None => (Resolution::Member(adt), "function"),
        };
        Target { resolution, what, is_pub: true, defined: None }
    }

    /// Finds the first name of a path, which has to be a type or a module. `is_type` says whether a type is possible.
    fn path_start(&mut self, name: Ident, can_be_type: bool, wanted: Wanted) -> Target {
        if name.name == Symbol::SELF_TYPE {
            return self.self_type(name);
        }
        if let Some(entry) = self.entry(name.name) {
            let is_failed_use = entry.import.is_some() && !entry.is_clash && entry.target.is_error();
            let child = self.known.tree.child(self.module, name.name).filter(|_| is_failed_use);
            // It was probably meant for the module.
            return child.map_or(entry.target, Target::module);
        }
        if self.known.contents[self.module].may_have(name.name) {
            return Target::ERROR;
        }
        if let Some(found) = self.known.module_elsewhere(self.module, name.name) {
            let path = self.known.tree.module_path(self.library(), found, self.known.names);
            self.missing_use(wanted.code(), "name", name, &path);
        } else if can_be_type && wanted != Wanted::Type {
            self.unknown_owner(name, wanted);
        } else {
            let error = self.unknown(wanted.code(), "module", name);
            self.out.push_unknown(error, self.known.names.get(name.name), self.modules());
        }
        Target::ERROR
    }

    /// The names of the modules that this module brings in.
    fn modules(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        let known = self.known;
        let contents = &known.contents[self.module];
        let is_module =
            |name: &&Symbol| matches!(contents.entries[*name].target.resolution, Resolution::Module(_));
        contents.names.iter().filter(is_module).map(|name| known.names.get(*name))
    }

    /// Reports the `x` of a path `x::y` in an expression or a pattern, which can be a module or a type.
    fn unknown_owner(&mut self, name: Ident, wanted: Wanted) {
        let shown = self.known.names.get(name.name);
        if shown.starts_with(|first: char| first.is_ascii_uppercase()) {
            return self.unknown_type(name);
        }
        if !self.reported.insert((None, name.name)) {
            return;
        }
        let error = self.unknown(wanted.code(), "name", name);
        self.push_unknown_type(error, shown, self.modules().chain(self.types()));
    }

    /// Finds a name in another module. `is_last` says whether the path ends with it.
    fn in_module(&mut self, owner: ModuleId, name: Ident, is_last: bool, wanted: Wanted) -> Target {
        let known = self.known;
        let contents = &known.contents[owner];
        let child = known.tree.child(owner, name.name);
        if let Some(entry) = contents.entries.get(&name.name) {
            if known.tree.can_use(self.module, owner, entry.is_pub) {
                return entry.target;
            }
            if child.is_none() {
                if !entry.target.is_error() && self.reported.insert((Some(owner), name.name)) {
                    let mut error = private_entry(known, name, entry, entry.target);
                    if entry.import.is_some()
                        && let Some(path) = known.path_of(self.module, entry.target)
                    {
                        let (last, rest) = (last_name(&path), if is_last { "" } else { "::…" });
                        error.help = Some(format!("add `use {path};`, and write `{last}{rest}`"));
                    }
                    self.out.push(error);
                }
                return Target::ERROR;
            }
        }
        let library = self.library();
        let path = |module| known.tree.module_path(library, module, known.names);
        if let Some(child) = child {
            let (path, shown) = (path(child), known.names.get(name.name));
            if self.missing_uses.insert((Some(owner), name.name)) {
                let message = format!("`{path}` needs a `use` of its own");
                let error = Diagnostic::error(wanted.code(), name.span, message);
                self.out.push(error.help(format!("add `use {path};`, and write `{shown}::…`")));
            }
            return Target::ERROR;
        }
        if contents.may_have(name.name) || !self.reported.insert((Some(owner), name.name)) {
            return Target::ERROR;
        }
        let shown = known.names.get(name.name);
        let message = format!("there is no `{shown}` in `{}`", path(owner));
        let error = Diagnostic::error(wanted.code(), name.span, message).label("not found");
        let visible = visible_names(known, self.module, owner).map(|name| known.names.get(name));
        self.out.push_unknown(error, shown, visible);
        Target::ERROR
    }

    fn unknown_type(&mut self, name: Ident) {
        if self.known.contents[self.module].may_have(name.name) {
            return;
        }
        let known = self.known;
        let shown = known.names.get(name.name);
        let is_adt = |found| matches!(found, Resolution::Adt(_));
        if self.suggest_other(Code::E0202, "type", name, is_adt) {
            return;
        }
        let error = self.unknown(Code::E0202, "type", name);
        self.push_unknown_type(error, shown, self.types());
    }

    /// Reports an unknown name that can be one from another language.
    fn push_unknown_type(
        &mut self,
        error: Diagnostic,
        shown: &'a str,
        possible: impl Iterator<Item = &'a str> + Send + 'a,
    ) {
        match known_type(shown) {
            Some(meant) => self.out.push(error.help(format!("did you mean `{meant}`?"))),
            None => self.out.push_unknown(error, shown, possible),
        }
    }

    /// The names of the types that can be used in this module.
    fn types(&self) -> impl Iterator<Item = &'a str> + use<'a> {
        let known = self.known;
        let contents = &known.contents[self.module];
        let is_adt = |name: &&Symbol| matches!(contents.entries[*name].target.what, "struct" | "enum");
        let adts = contents.names.iter().filter(is_adt).map(|name| known.names.get(*name));
        PrimitiveType::ALL.iter().map(|ty| ty.name()).chain(adts)
    }

    fn unknown(&self, code: Code, what: &str, name: Ident) -> Diagnostic {
        let message = format!("unknown {what} `{}`", self.shown(name));
        Diagnostic::error(code, name.span, message).label("not found")
    }

    /// Reports a name that needs a `use`, once in each module.
    fn missing_use(&mut self, code: Code, what: &str, name: Ident, path: &str) {
        if self.missing_uses.insert((None, name.name)) {
            let error = self.unknown(code, what, name);
            self.out.push(error.help(format!("add `use {path};`")));
        }
    }

    /// Reports an unknown name that is a variant of an enum, or that another module defines. Returns `false` if it is
    /// neither. `fits` says whether something can be used here.
    fn suggest_other(
        &mut self,
        code: Code,
        what: &str,
        name: Ident,
        fits: impl Fn(Resolution) -> bool,
    ) -> bool {
        let known = self.known;
        let owner = self.owner_of_variant(name.name);
        let is_named = owner.is_some_and(|adt| known.adt_names[self.module].contains_key(&adt));
        if !is_named && let Some(module) = known.item_elsewhere(self.module, name.name, fits) {
            let path = known.use_path(self.module, module, name.name);
            self.missing_use(code, what, name, &path);
            return true;
        }
        if let Some(owner) = owner {
            let help = known.adt_name(self.module, owner).did_you_mean(self.shown(name));
            let error = self.unknown(code, what, name);
            self.out.push(error.help(help));
        }
        owner.is_some()
    }

    /// The enum that has a variant with this name. One that has a name in this module comes first, and then one that
    /// this module could bring in.
    pub(super) fn owner_of_variant(&mut self, variant: Symbol) -> Option<AdtId> {
        let known = self.known;
        let owners = known.variants.get(&variant)?;
        *self.variant_owners.entry(variant).or_insert_with(|| {
            let here = &known.adt_names[self.module];
            let is_near = |adt: &&AdtId| known.can_bring_in(self.module, &known.adts[**adt]);
            let named = owners.iter().find(|adt| here.contains_key(adt));
            named.or_else(|| owners.iter().find(is_near)).copied()
        })
    }

    /// Finds what a name refers to. `is_called` says whether it is used as a function.
    fn name(&mut self, name: Ident, is_called: bool) -> Resolution {
        if let Some(local) = self.scopes.find(name.name) {
            return Resolution::Local(local);
        }
        if let Some(entry) = self.entry(name.name) {
            let target = entry.target;
            return self.check_kind(name, target, Wanted::Value { called: is_called }).resolution;
        }
        if name.name == Symbol::SELF_TYPE
            && let Some(ty) = self.self_type
        {
            return ty;
        }
        if let Some(param) = self.signature.get(&name.name) {
            return Resolution::Local(*param);
        }
        if self.scopes.is_incomplete || self.known.contents[self.module].may_have(name.name) {
            return Resolution::Error;
        }
        let is_new = !is_called || self.reported_calls.insert(name.name);
        if !is_new || !self.reported.insert((None, name.name)) {
            return Resolution::Error;
        }
        self.unknown_name(name);
        Resolution::Error
    }

    fn unknown_name(&mut self, name: Ident) {
        if name.name == Symbol::SELF_TYPE {
            self.self_type(name);
            return;
        }
        if name.name == Symbol::SELF_VALUE {
            let error = Diagnostic::error(Code::E0200, name.span, "`self` only exists in methods");
            self.out.push(error.help("write `self`, `*self` or `*const self` as the first parameter"));
            return;
        }
        let is_value = |found| !matches!(found, Resolution::Error | Resolution::Module(_));
        if self.suggest_other(Code::E0200, "name", name, is_value) {
            return;
        }
        let known = self.known;
        let contents = &known.contents[self.module];
        let is_module = |name: &Symbol| contents.entries[name].target.what == "module";
        let items = contents.names.iter().copied().filter(move |name| !is_module(name));
        // The scopes change until the search, so it needs a copy.
        let locals = self.scopes.last_names(MOST_LOCALS);
        let visible = locals.into_iter().chain(items).map(|name| known.names.get(name));
        let error = self.unknown(Code::E0200, "name", name);
        self.out.push_unknown(error, known.names.get(name.name), visible);
    }
}

/// The type that people mean who write the name of one from another language.
fn known_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "int" => "i32",
        "float" => "f32",
        "double" => "f64",
        "boolean" => "bool",
        "String" | "string" => "str",
        _ => return None,
    })
}
