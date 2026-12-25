//! Follows `use` lines to what they bring in.
//!
//! Every name in a `use` is a step that starts where the one before it leads. Each step is followed once, so it takes
//! time proportional to the names in all `use` lines, and each mistake is reported once.

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{IdVec, Ident, Symbol};
use crust_syntax::ast::UseTree;

use rustc_hash::FxHashSet;

use crate::findings::did_you_mean;
use crate::items::{Definition, Definitions, Entry, Target};
use crate::visibility::private;
use crate::{ModuleId, Resolution, Suggester};

/// How many places an error about a circle shows at most.
const MOST_PLACES: usize = 8;

crust_source::define_id!(
    /// One name in the path of a `use`.
    pub(crate) struct StepId
);

#[derive(Clone, Copy)]
struct Step {
    /// The module that the `use` is in.
    module: ModuleId,
    /// The name before it in the path.
    before: Option<StepId>,
    name: Ident,
    /// What the last name of a path is part of. `None` for the others.
    import: Option<Import>,
    state: State,
}

/// A name that a `use` brings in.
#[derive(Clone, Copy)]
struct Import {
    is_pub: bool,
    /// What the module calls it.
    given: Symbol,
}

#[derive(Clone, Copy)]
enum State {
    New,
    /// Another step needs it, or it is the one being followed.
    UnderWay,
    Done(Target),
}

#[derive(Default)]
pub(crate) struct Imports {
    steps: IdVec<StepId, Step>,
    /// Those with a mistake that was reported.
    failed: FxHashSet<StepId>,
    suggester: Suggester,
}

/// What a name in a path leads to.
enum Found {
    Target(Target),
    /// Another `use`, which has to be followed first.
    Import(StepId),
    Nothing,
    /// Something that can't be used here, which was reported.
    Reported,
}

impl Imports {
    /// Adds a `use`. Returns the names that it gives, with the steps that lead to them.
    pub fn add(&mut self, module: ModuleId, tree: &UseTree, is_pub: bool) -> Vec<(Ident, StepId)> {
        let mut found = Vec::new();
        self.add_tree(module, None, tree, is_pub, &mut found);
        found
    }

    fn add_tree(
        &mut self,
        module: ModuleId,
        mut before: Option<StepId>,
        tree: &UseTree,
        is_pub: bool,
        found: &mut Vec<(Ident, StepId)>,
    ) {
        let (path, given) = match tree {
            UseTree::Name { path, rename } => (path, Some(rename.unwrap_or(path.name))),
            UseTree::Group { prefix, .. } => (prefix, None),
        };
        for name in &path.prefix {
            let step = Step { module, before, name: *name, import: None, state: State::New };
            before = Some(self.steps.push(step));
        }
        let import = given.map(|given| Import { is_pub, given: given.name });
        let last = Step { module, before, name: path.name, import, state: State::New };
        let last = self.steps.push(last);
        found.extend(given.map(|given| (given, last)));
        if let UseTree::Group { trees, .. } = tree {
            trees.iter().for_each(|tree| self.add_tree(module, Some(last), tree, is_pub, found));
        }
    }

    /// Where a step leads. All of them must have been followed.
    pub fn target(&self, step: StepId) -> Target {
        match self.steps[step].state {
            State::Done(target) => target,
            _ => unreachable!("a `use` wasn't followed"),
        }
    }

    /// Whether a step has a mistake, which was reported.
    pub fn has_failed(&self, step: StepId) -> bool {
        self.failed.contains(&step)
    }

    pub fn follow_all(&mut self, known: &Definitions, out: &mut Diagnostics) {
        for step in self.steps.ids() {
            if let State::New = self.steps[step].state {
                self.follow(step, known, out);
            }
        }
    }

    /// Follows a step, and before that all others that it needs. They are kept in a list instead of calling this
    /// function again, because there can be any number of them.
    fn follow(&mut self, start: StepId, known: &Definitions, out: &mut Diagnostics) {
        let mut under_way = vec![start];
        self.steps[start].state = State::UnderWay;
        while let Some(&step) = under_way.last() {
            let target = match self.look(step, known, out) {
                Found::Target(target) => target,
                Found::Nothing => {
                    self.not_found(step, known, out);
                    Target::ERROR
                }
                Found::Reported => {
                    self.failed.insert(step);
                    Target::ERROR
                }
                Found::Import(needed) => match self.steps[needed].state {
                    State::New => {
                        self.steps[needed].state = State::UnderWay;
                        under_way.push(needed);
                        continue;
                    }
                    State::UnderWay => {
                        let start = under_way.iter().position(|step| *step == needed).expect("it is there");
                        let circle = under_way.split_off(start);
                        self.circle(&circle, known, out);
                        circle.iter().for_each(|step| self.steps[*step].state = State::Done(Target::ERROR));
                        continue;
                    }
                    State::Done(target) => target,
                },
            };
            self.steps[step].state = State::Done(target);
            under_way.pop();
        }
    }

    /// Finds what a step leads to, and checks that it can be used there.
    fn look(&self, step: StepId, known: &Definitions, out: &mut Diagnostics) -> Found {
        let Step { before, name, .. } = self.steps[step];
        let start = match before.map(|before| (before, self.steps[before].state)) {
            None => return self.first(step, known, out),
            Some((_, State::Done(target))) => target,
            Some((before, _)) => return Found::Import(before),
        };
        match start.resolution {
            Resolution::Error => Found::Target(Target::ERROR),
            Resolution::Module(inside) => match known.tree.child(inside, name.name) {
                Some(child) => Found::Target(Target::module(child)),
                None => self.item(step, inside, known, out),
            },
            Resolution::Adt(adt) if let Some(member) = known.members.get(&(adt, name.name)) => {
                let resolution = Resolution::Variant(adt, member.index);
                let defined = Some(Definition { module: known.adts[adt].module, name: member.name });
                let target = Target { resolution, what: "variant", is_pub: known.adts[adt].is_pub, defined };
                self.passed_on(step, target, known, out)
            }
            _ => Found::Nothing,
        }
    }

    /// Finds the first name of a path: a module below the top of the project, a library, or an item at the top.
    fn first(&self, step: StepId, known: &Definitions, out: &mut Diagnostics) -> Found {
        let Step { module, name, .. } = self.steps[step];
        let root = known.tree.root_of(module);
        if known.library_clashes.contains(&(root, name.name)) {
            return Found::Target(Target::ERROR);
        }
        if let Some(child) = known.tree.child(root, name.name) {
            return Found::Target(Target::module(child));
        }
        if let Some(library) = known.tree.used_library(module, name.name) {
            return Found::Target(Target::module(library.root));
        }
        self.item(step, root, known, out)
    }

    /// Finds an item of the module `owner`.
    fn item(&self, step: StepId, owner: ModuleId, known: &Definitions, out: &mut Diagnostics) -> Found {
        let Step { module, name, .. } = self.steps[step];
        let contents = &known.contents[owner];
        let Some(entry) = contents.entries.get(&name.name) else {
            return if contents.may_have(name.name) { Found::Target(Target::ERROR) } else { Found::Nothing };
        };
        if entry.is_clash {
            return Found::Target(Target::ERROR);
        }
        let target = match entry.import {
            // It only leads to itself, so there is no such item.
            Some(needed) if needed == step => return Found::Nothing,
            Some(needed) => match self.steps[needed].state {
                State::Done(target) => target,
                _ => return Found::Import(needed),
            },
            None => entry.target,
        };
        if target.resolution == Resolution::Error {
            return Found::Target(target);
        }
        if !known.tree.can_use(module, owner, entry.is_pub) {
            let mut error = private_entry(known, name, entry, target);
            if entry.import.is_some()
                && let Some(path) = known.path_of(module, target)
            {
                let given = self.steps[step].import.map(|import| known.names.get(import.given));
                error.help = Some(match given {
                    None => format!("write `use {path}::…;`"),
                    Some(given) if last_name(&path) == given => format!("write `use {path};`"),
                    Some(given) => format!("write `use {path} as {given};`"),
                });
            }
            out.push(error);
            return Found::Reported;
        }
        self.passed_on(step, target, known, out)
    }

    /// What a step gives that leads to `target`. A `pub use` of something that isn't `pub` itself is an error.
    fn passed_on(&self, step: StepId, target: Target, known: &Definitions, out: &mut Diagnostics) -> Found {
        let Step { name, import, .. } = self.steps[step];
        if target.is_pub || !import.is_some_and(|import| import.is_pub) {
            return Found::Target(target);
        }
        let (what, name, defined) = match target.resolution {
            Resolution::Variant(adt, _) => ("enum", known.adts[adt].name.name, known.adts[adt].name.span),
            _ => {
                let defined = target.defined.expect("modules are never private");
                (target.what, name.name, defined.name.span)
            }
        };
        let error = private(what, known.names.get(name), self.steps[step].name.span, defined);
        out.push(error.label("`pub use` needs something that is `pub` itself"));
        Found::Reported
    }

    /// Reports a circle of `use` lines. If there is only one, it leads to itself, so that nothing is found.
    fn circle(&mut self, circle: &[StepId], known: &Definitions, out: &mut Diagnostics) {
        let is_import = |index: &usize| self.steps[circle[*index]].import.is_some();
        let imports: Vec<usize> = (0..circle.len()).filter(is_import).collect();
        if let [only] = imports[..] {
            let asking = (only + circle.len() - 1) % circle.len();
            return self.not_found(circle[asking], known, out);
        }
        let mut imports = imports.iter().map(|index| self.steps[circle[*index]].name);
        let first = imports.next().expect("only a `use` can lead back");
        let message = format!("`{}` leads in a circle", known.names.get(first.name));
        let mut error = Diagnostic::error(Code::E0208, first.span, message).label("starts here");
        for next in imports.take(MOST_PLACES) {
            error = error.also(next.span, "goes on here");
        }
        out.push(error.help("one of them must name the module that defines it"));
    }

    fn not_found(&mut self, step: StepId, known: &Definitions, out: &mut Diagnostics) {
        self.failed.insert(step);
        let Step { module, before, name, .. } = self.steps[step];
        let names = known.names;
        let shown = names.get(name.name);
        let before = before.map(|before| (self.steps[before].name, self.target(before)));
        let (message, help) = match before {
            None => {
                let message = format!("there is no `{shown}`");
                (message, self.start_help(module, name.name, known))
            }
            Some((_, Target { resolution: Resolution::Module(owner), .. })) => {
                let path = known.tree.module_path(known.library(module), owner, names);
                let visible = visible_names(known, module, owner).filter(|other| *other != name.name);
                let meant = self.suggester.closest(shown, visible.map(|name| names.get(name)));
                (format!("there is no `{shown}` in `{path}`"), did_you_mean(meant))
            }
            Some((owner, Target { resolution: Resolution::Adt(adt), what: "enum", .. })) => {
                let variants = known.adts[adt].variants.iter();
                let meant = self.suggester.closest(shown, variants.map(|name| names.get(*name)));
                let owner = names.get(owner.name);
                (format!("there is no variant `{shown}` in `{owner}`"), did_you_mean(meant))
            }
            Some((owner, Target { resolution: Resolution::Adt(_), .. })) => {
                let owner = names.get(owner.name);
                let help = format!("bring in `{owner}` itself, and write `{owner}::{shown}`");
                (format!("nothing can be brought in from the struct `{owner}`"), Some(help))
            }
            Some((owner, target)) => {
                let owner = names.get(owner.name);
                (format!("nothing is inside of the {} `{owner}`", target.what), None)
            }
        };
        let mut error = Diagnostic::error(Code::E0208, name.span, message);
        error.help = help;
        out.push(error);
    }

    /// The help for a path whose first name doesn't exist.
    fn start_help(&mut self, module: ModuleId, name: Symbol, known: &Definitions) -> Option<String> {
        const START: &str = "paths in `use` start at the top of the project";
        const SINGLE: &str = "a file that is built on its own has no other modules; \
                              give the folder with the `crust.toml` instead";
        let names = known.names;
        let shown = names.get(name);
        let library = &known.tree.libraries[known.library(module)];
        if shown == "crate" || name == library.name {
            return Some(format!("leave out the `{shown}::`; {START}"));
        }
        let is_here = known.tree.child(module, name).is_some()
            || known.contents[module].entries.get(&name).is_some_and(|entry| entry.import.is_none());
        if is_here {
            return Some(format!("write `{}`; {START}", known.use_path(module, module, name)));
        }
        let libraries = library.uses.iter().map(|(library, _)| known.tree.libraries[*library].name);
        let visible = visible_names(known, module, library.root).chain(libraries);
        // A `use` of the same name only leads to itself.
        let visible = visible.filter(|other| *other != name);
        let meant = self.suggester.closest(shown, visible.map(|name| names.get(name)));
        if meant.is_none() && library.name == Symbol::EMPTY {
            // The most likely reason for a `use` in such a program.
            return Some(SINGLE.into());
        }
        did_you_mean(meant)
    }
}

/// The `c` of a path `a::b::c`.
pub(crate) fn last_name(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

/// The error for a name that is private in another module. `entry` is what that one has under this name, and `target`
/// what it leads to.
pub(crate) fn private_entry(known: &Definitions, name: Ident, entry: &Entry, target: Target) -> Diagnostic {
    let shown = known.names.get(name.name);
    if entry.import.is_none() {
        return private(target.what, shown, name.span, entry.name.span);
    }
    Diagnostic::error(Code::E0207, name.span, format!("the name `{shown}` is private"))
        .label("can't be used here")
        .also(entry.name.span, "brought in here without `pub`")
}

/// The modules below `owner` and the items in it that code in `module` can use. Those that a `use` brings in only
/// count if they are passed on.
pub(crate) fn visible_names<'a>(
    known: &'a Definitions,
    module: ModuleId,
    owner: ModuleId,
) -> impl Iterator<Item = Symbol> + 'a {
    let children = known.tree.modules[owner].children.iter().map(|child| known.tree.modules[*child].name);
    let contents = &known.contents[owner];
    let can_use = move |name: &Symbol| {
        let entry = &contents.entries[name];
        entry.is_pub || entry.import.is_none() && known.tree.is_inside(module, owner)
    };
    children.chain(contents.names.iter().copied().filter(can_use))
}
