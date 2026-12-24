//! Finds what names and paths refer to at one place in a module, and reports those that lead nowhere.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Symbol};
use crust_syntax::ast::{NodeId, Path};
use crust_syntax::{PrimitiveType, primitive};

use crate::bodies::Resolver;
use crate::imports::{private_entry, visible_names};
use crate::items::{Entry, Target};
use crate::{AdtId, ModuleId, Resolution};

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

impl Resolver<'_> {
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
                Resolution::Module(owner) => self.in_module(owner, *name, wanted),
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
            return entry.target;
        }
        if self.known.contents[self.module].has_broken_use {
            return Target::ERROR;
        }
        if let Some(found) = self.known.module_elsewhere(self.module, name.name) {
            let path = self.known.tree.module_path(self.library(), found, self.known.names);
            self.missing_use(wanted.code(), "name", name, &path);
        } else if can_be_type && wanted != Wanted::Type {
            self.unknown_type(name);
        } else {
            let known = self.known;
            let is_module = |name: &Symbol| {
                let entry = &known.contents[self.module].entries[name];
                matches!(entry.target.resolution, Resolution::Module(_))
            };
            let modules = known.contents[self.module].names.iter().copied().filter(is_module);
            let modules = modules.map(|name| known.names.get(name));
            let meant = self.suggester.closest(known.names.get(name.name), modules);
            self.unknown(wanted.code(), "module", name, meant);
        }
        Target::ERROR
    }

    /// Finds a name in another module.
    fn in_module(&mut self, owner: ModuleId, name: Ident, wanted: Wanted) -> Target {
        let known = self.known;
        let contents = &known.contents[owner];
        let child = known.tree.child(owner, name.name);
        if let Some(entry) = contents.entries.get(&name.name) {
            let can_use = known.tree.can_use(self.module, owner, entry.is_pub);
            if can_use || child.is_none() {
                let is_error = entry.target.resolution == Resolution::Error;
                if !can_use && !is_error && self.reported.insert((Some(owner), name.name)) {
                    self.out.push(private_entry(known, name, entry, entry.target));
                }
                return entry.target;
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
        let is_reported = contents.is_incomplete || contents.has_broken_use;
        if is_reported || !self.reported.insert((Some(owner), name.name)) {
            return Target::ERROR;
        }
        let shown = known.names.get(name.name);
        let message = format!("there is no `{shown}` in `{}`", path(owner));
        let mut error = Diagnostic::error(wanted.code(), name.span, message).label("not found");
        let visible = visible_names(known, self.module, owner).map(|name| known.names.get(name));
        error.help = self.suggester.closest(shown, visible).map(|meant| format!("did you mean `{meant}`?"));
        self.out.push(error);
        Target::ERROR
    }

    fn unknown_type(&mut self, name: Ident) {
        if self.known.contents[self.module].has_broken_use {
            return;
        }
        let known = self.known;
        let shown = known.names.get(name.name);
        let is_adt = |found| matches!(found, Resolution::Adt(_));
        if self.suggest_other(Code::E0202, "type", name, is_adt) {
            return;
        }
        let meant = match shown {
            "int" => Some("i32"),
            "float" => Some("f32"),
            "double" => Some("f64"),
            "String" | "string" => Some("str"),
            _ => {
                let contents = &known.contents[self.module];
                let is_adt = |name: &&Symbol| {
                    let target = contents.entries[*name].target;
                    matches!(target.what, "struct" | "enum")
                };
                let adts = contents.names.iter().filter(is_adt).map(|name| known.names.get(*name));
                let types = PrimitiveType::ALL.iter().map(|ty| ty.name());
                self.suggester.closest(shown, types.chain(adts))
            }
        };
        self.unknown(Code::E0202, "type", name, meant);
    }

    fn unknown(&mut self, code: Code, what: &str, name: Ident, meant: Option<&str>) {
        let message = format!("unknown {what} `{}`", self.shown(name));
        let mut diagnostic = Diagnostic::error(code, name.span, message).label("not found");
        diagnostic.help = meant.map(|meant| format!("did you mean `{meant}`?"));
        self.out.push(diagnostic);
    }

    /// Reports a name that needs a `use`, once in each module.
    fn missing_use(&mut self, code: Code, what: &str, name: Ident, path: &str) {
        if self.missing_uses.insert((None, name.name)) {
            let message = format!("unknown {what} `{}`", self.shown(name));
            let error = Diagnostic::error(code, name.span, message).label("not found");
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
        let is_named = owner.is_some_and(|adt| known.contents[self.module].adt_names.contains_key(&adt));
        if !is_named && let Some(module) = known.item_elsewhere(self.module, name.name, fits) {
            let path = known.use_path(self.module, module, name.name);
            self.missing_use(code, what, name, &path);
            return true;
        }
        if let Some(owner) = owner {
            let meant = format!("{}::{}", self.enum_path(owner), self.shown(name));
            self.unknown(code, what, name, Some(&meant));
        }
        owner.is_some()
    }

    /// The enum that has a variant with this name. One that has a name in this module comes first, and then one that
    /// this module could bring in.
    pub(super) fn owner_of_variant(&mut self, variant: Symbol) -> Option<AdtId> {
        let known = self.known;
        let owners = known.variants.get(&variant)?;
        *self.variant_owners.entry(variant).or_insert_with(|| {
            let here = &known.contents[self.module].adt_names;
            let is_near = |adt: &&AdtId| known.can_bring_in(self.module, &known.adts[**adt]);
            let named = owners.iter().find(|adt| here.contains_key(adt));
            named.or_else(|| owners.iter().find(is_near)).copied()
        })
    }

    /// How to write the name of an enum in this module.
    pub(super) fn enum_path(&self, adt: AdtId) -> String {
        match self.known.contents[self.module].adt_names.get(&adt) {
            Some(name) => self.known.names.get(*name).to_string(),
            None => {
                let adt = &self.known.adts[adt];
                self.known.use_path(self.module, adt.module, adt.name.name)
            }
        }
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
        if self.scopes.is_incomplete || self.known.contents[self.module].has_broken_use {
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
        let items = contents.names.iter().copied().filter(|name| !is_module(name));
        let visible = self.scopes.names().chain(items);
        let meant = visible.map(|name| known.names.get(name));
        let meant = self.suggester.closest(known.names.get(name.name), meant);
        self.unknown(Code::E0200, "name", name, meant);
    }
}
