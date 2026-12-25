//! Names in programs with more than one module or library.

use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostic, Diagnostics, render};
use crust_source::{FileId, Id, IdVec, Interner, SourceMap, Span};
use crust_syntax::ast::File;
use crust_syntax::{lex, parse, with_deep_stack};

use crate::{LibraryId, ModuleId, ModuleTree, Resolutions, resolve};

struct Project {
    sources: SourceMap,
    names: Interner,
    out: Diagnostics,
    tree: ModuleTree,
    files: IdVec<ModuleId, Option<File>>,
}

impl Project {
    fn new() -> Self {
        let (sources, names) = (SourceMap::default(), Interner::default());
        let (out, tree, files) = (Diagnostics::default(), ModuleTree::default(), IdVec::new());
        Self { sources, names, out, tree, files }
    }

    /// Adds a library, or the program if it is the first one. Its modules are written as `a/b`, parents first. The
    /// first one is the root, whatever it is called.
    fn library(&mut self, name: &str, modules: &[(&str, &str)]) -> LibraryId {
        let mut known: Vec<(&str, ModuleId)> = Vec::new();
        for (path, source) in modules {
            let file = self.sources.add(format!("{name}/src/{path}.crust").into(), (*source).into());
            let tokens = lex(file, &self.sources, &mut self.names, &mut self.out);
            self.files.push(Some(parse(&tokens, &self.names, &mut self.out)));
            let id = if known.is_empty() {
                let library = self.names.intern(name);
                let library = self.tree.add_library(library, Some(file));
                self.tree.libraries[library].root
            } else {
                let (folder, name) = path.rsplit_once('/').unwrap_or((known[0].0, path));
                let parent = known.iter().find(|(path, _)| *path == folder).expect("parents come first").1;
                let name = self.names.intern(name);
                self.tree.add_module(parent, name, Some(file))
            };
            known.push((path, id));
        }
        self.tree.modules[known[0].1].library
    }

    fn resolve(&mut self) -> Resolutions {
        with_deep_stack(|| resolve(&self.tree, &self.files, &self.names, &mut self.out))
    }

    fn errors(mut self) -> Vec<Diagnostic> {
        self.resolve();
        self.out.into_sorted()
    }

    fn text(mut self) -> String {
        self.resolve();
        self.out.into_sorted().iter().map(|error| render(error, &self.sources)).collect()
    }
}

fn project(modules: &[(&str, &str)]) -> Project {
    let mut project = Project::new();
    project.library("app", modules);
    project
}

fn codes(modules: &[(&str, &str)]) -> Vec<Code> {
    project(modules).errors().iter().map(|error| error.code).collect()
}

/// The message and the help of the only error.
fn message(modules: &[(&str, &str)]) -> (Code, String, String) {
    let errors = project(modules).errors();
    assert_eq!(errors.len(), 1, "{modules:?}: {errors:?}");
    (errors[0].code, errors[0].message.clone(), errors[0].help.clone().unwrap_or_default())
}

#[test]
fn uses() {
    for (files, want) in [
        (
            [
                ("main", "use a; use a::b::g; fn main() { a::f(); g(); }"),
                ("a", "pub fn f() { }"),
                ("a/b", "pub fn g() { }"),
            ],
            vec![],
        ),
        (
            [
                ("main", "use a::{f, b::{g as h}}; fn main() { f(); h(); }"),
                ("a", "pub fn f() { }"),
                ("a/b", "pub fn g() { }"),
            ],
            vec![],
        ),
        (
            [("main", "use a::g; fn main() { g(); }"), ("a", "pub use a::b::g;"), ("a/b", "pub fn g() { }")],
            vec![],
        ),
        ([("main", "fn main() { a::f(); }"), ("a", "pub fn f() { }"), ("a/b", "")], vec![E0200]),
        ([("main", "use a::f; fn main() { f(); }"), ("a", "fn f() { }"), ("a/b", "")], vec![E0207]),
        ([("main", "fn hidden() { }"), ("a", ""), ("a/b", "use hidden; fn g() { hidden(); }")], vec![]),
        ([("main", "use a::nope; fn main() { nope(); nope(); }"), ("a", ""), ("a/b", "")], vec![E0208]),
        (
            [("main", "use a::x; fn main() { x(); }"), ("a", "pub use a::b::x;"), ("a/b", "pub use a::x;")],
            vec![E0208],
        ),
        ([("main", "use a::f; fn f() { } fn main() { }"), ("a", "pub fn f() { }"), ("a/b", "")], vec![E0201]),
        ([("main", "fn main() { }"), ("a", "pub use a::b::g;"), ("a/b", "fn g() { }")], vec![E0207]),
        ([("main", "fn a() { } fn main() { }"), ("a", ""), ("a/b", "")], vec![E0201]),
        (
            [
                ("main", "use a::E::{A, B}; fn f(e: *const a::E) { }"),
                ("a", "pub enum E { A, B }"),
                ("a/b", ""),
            ],
            vec![E0202],
        ),
    ] {
        assert_eq!(codes(&files), want, "{files:?}");
    }
}

#[test]
fn paths_in_code_start_with_a_name_of_the_module() {
    for (main, want) in [
        ("use a; fn f(p: a::P, e: *const a::E) -> a::P { p }", vec![]),
        ("use a; fn f() { a::P { x: a::N }; a::P::new(); a::E::A; a::T; a::T = 1; a::M(1); }", vec![]),
        ("use a; fn f(e: a::E) { match e { a::E::A => {} a::E::B(n) => {} } }", vec![]),
        ("use a; fn f(n: i32) { match n { a::N => {} 5..=a::N => {} m => {} } }", vec![]),
        ("use a; impl a::P { fn g() { Self::new(); } }", vec![]),
        ("use a as b; fn f() { b::f(); a::f(); }", vec![E0200]),
        ("use a; fn f() { let a = 1; a::f(); a; }", vec![]),
        ("use a; fn f() { a; }", vec![E0200]),
        ("use a; fn f(p: a) { }", vec![E0202]),
        ("use a; fn f(p: a::f) { }", vec![E0202]),
        ("use a; fn f(p: a::E::A) { }", vec![E0202]),
        ("use a; fn f(p: a::P::Q) { }", vec![E0202]),
        ("use a; fn f(p: a::nope) { }", vec![E0202]),
        ("use a; fn f() { a::nope(); a::nope(); }", vec![E0200]),
        ("use a; fn f() { a::nope::new(); }", vec![E0200]),
        ("use a; fn f() { a::f::new(); }", vec![E0202]),
        ("use a; fn f() { a::P::Q::new(); }", vec![E0202]),
        ("use a; fn f() { a::b::g(); }", vec![E0200]),
        ("use a; fn f() { a::hidden(); a::hidden(); }", vec![E0207]),
        ("use a; fn f() { a::f { x: 1 }; }", vec![E0202]),
        ("fn f() { a::f(); a::g(); } fn g(p: a::P) { a::f(); }", vec![E0200]),
    ] {
        let a = "pub struct P { pub x: i32 } impl P { pub fn new() { } } pub enum E { A, B(i32) } pub const N: i32 = 1; \
                 pub static mut T: i32 = 1; pub struct M(pub i32); pub fn f() { } fn hidden() { }";
        assert_eq!(codes(&[("main", main), ("a", a), ("a/b", "pub fn g() { }")]), want, "{main}");
    }
}

#[test]
fn variants_can_be_brought_in() {
    let a = "pub enum E { A, B(i32), C { x: i32 } }";
    for (main, want) in [
        ("use a::E::{A, B, C}; fn f() { A; B(1); C { x: 1 }; }", vec![]),
        (
            "use a::E::{A, B, C}; fn f(e: a::E) { match e { A => {} B(n) => { n; } C { x } => { x; } } }",
            vec![E0202],
        ),
        ("use a::E::A; fn f() { let A = 1; let mut A = 2; }", vec![]),
        ("use a::E::D;", vec![E0208]),
        ("use a::E::A::B;", vec![E0208]),
        ("use a::E::A as X; fn f(x: X) { }", vec![E0202]),
        ("enum E { A } use E::A; fn f() { A; }", vec![]),
        ("enum E { A } use E::A; struct A;", vec![E0201]),
    ] {
        assert_eq!(codes(&[("main", main), ("a", a)]), want, "{main}");
    }
    let mut project = project(&[("main", "use a::E::B; fn f() { B; }"), ("a", a)]);
    let resolutions = project.resolve();
    let main = resolutions.names.iter().next().unwrap();
    let found: Vec<_> = main.values().collect();
    assert_eq!(format!("{found:?}"), "[Variant(AdtId(0), 1)]");
}

#[test]
fn a_use_can_come_from_anywhere_in_its_project() {
    for (files, want) in [
        // The root is a module like any other.
        (vec![("main", "pub use a::f;"), ("a", "pub fn f() { }"), ("b", "use f; fn g() { f(); }")], vec![]),
        (vec![("main", "use a::f;"), ("a", "pub fn f() { }"), ("b", "use f; fn g() { f(); }")], vec![]),
        // A module that is passed on.
        (
            vec![("main", "use a; fn f() { a::c::g(); }"), ("a", "pub use b as c;"), ("b", "pub fn g() { }")],
            vec![],
        ),
        (vec![("main", "use a; use a; "), ("a", "")], vec![E0201]),
        (vec![("main", "use a;"), ("a", "use a;")], vec![]),
        (vec![("main", "use a::a;"), ("a", ""), ("a/a", "")], vec![E0201]),
        (vec![("main", ""), ("a", "use a::b; fn f() { b::g(); }"), ("a/b", "pub fn g() { }")], vec![]),
        // Private, but below the module that defines it.
        (vec![("main", ""), ("a", "fn f() { }"), ("a/b", "use a::f; fn g() { f(); }")], vec![]),
        (vec![("main", ""), ("a", "fn f() { }"), ("b", "use a::f; fn g() { f(); }")], vec![E0207]),
        (vec![("main", ""), ("a", "use b::f;"), ("b", "pub fn f() { }"), ("c", "use a::f;")], vec![E0207]),
        (vec![("main", ""), ("a", "fn f() { }"), ("a/b", "pub use a::f;")], vec![E0207]),
        (vec![("main", ""), ("a", "enum E { A }"), ("a/b", "pub use a::E::A;")], vec![E0207]),
        (vec![("main", ""), ("a", "enum E { A }"), ("a/b", "pub use a::E::{A};")], vec![E0207]),
        (vec![("main", "use b; pub use b::f;"), ("b", "pub fn f() { }")], vec![]),
        (vec![("main", "use nope;")], vec![E0208]),
        (vec![("main", "use nope::{a, b, c::d}; fn f() { a(); b(); d(); }")], vec![E0208]),
        (vec![("main", "use f; fn f() { }")], vec![E0201]),
        (vec![("main", "use f;")], vec![E0208]),
        (vec![("main", "use f::g; fn f() { }")], vec![E0208]),
        (vec![("main", "use a::P as i32;"), ("a", "pub struct P;")], vec![E0201]),
        (vec![("main", "use a as i32;"), ("a", "")], vec![E0201]),
        (vec![("main", "fn main() { }"), ("a", "fn main() { }")], vec![]),
    ] {
        assert_eq!(codes(&files), want, "{files:?}");
    }
}

#[test]
fn a_mistake_in_one_module_is_not_repeated_in_others() {
    for (files, want) in [
        (vec![("main", "use a::f; fn g() { f(); }"), ("a", "pub fn (")], vec![E0100]),
        (vec![("main", "use a; fn g() { a::f(); }"), ("a", "pub fn (")], vec![E0100]),
        (vec![("main", "use a::f; fn g() { f(1); }"), ("a", "pub fn f(a i32) { }")], vec![E0100]),
        (vec![("main", "use a::*; fn g(p: P) { f(1); M::new(); N }")], vec![E0100]),
        (vec![("main", "use a::S; fn g(p: S) { S::new(); }"), ("a", "pub struct S { pub x }")], vec![E0100]),
        // What follows a path belongs to it.
        (vec![("main", "use a/f; fn g() { f(); }"), ("a", "pub fn f() { }")], vec![E0100]),
        (vec![("main", "use a:f; fn g() { f(); }"), ("a", "pub fn f() { }")], vec![E0100]),
        (vec![("main", "use a: :f; fn g() { f(); }"), ("a", "pub fn f() { }")], vec![E0100]),
        (
            vec![("main", "use a::f, a::h; fn g() { h(); }"), ("a", "pub fn f() { } pub fn h() { }")],
            vec![E0100],
        ),
        (vec![("main", "use a::f as h as i; fn g() { i(); }"), ("a", "pub fn f() { }")], vec![E0100]),
        (vec![("main", "use a::{f}}; fn g() { f(); }"), ("a", "pub fn f() { }")], vec![E0100]),
        (vec![("main", "use a::f}; fn g() { f(); }"), ("a", "pub fn f() { }")], vec![E0100]),
        (vec![("main", "use a::\nfn g() { }"), ("a", "")], vec![E0100]),
        // Something with the name of a module.
        (vec![("main", "fn a() { } fn g() { a(); a(); }"), ("a", "")], vec![E0201]),
        (vec![("main", "use a::a; fn g() { a(); }"), ("a", "pub fn a() { }")], vec![E0201]),
        // Something private.
        (
            vec![
                ("main", "pub use c::f; fn g() { f(); }"),
                ("a", "fn f() { }"),
                ("b", "pub use a::f;"),
                ("c", "pub use b::f;"),
            ],
            vec![E0207],
        ),
        (
            vec![
                ("main", "fn f() { }"),
                ("a", "pub use f; fn g() { f(); }"),
                ("b", "pub use a::f; fn g() { f(); }"),
            ],
            vec![E0207],
        ),
        (vec![("main", "pub use a::E::A;"), ("a", "enum E { A }")], vec![E0207]),
        (vec![("main", "use a::E::Nope;"), ("a", "enum E { Nopes }")], vec![E0207]),
        (vec![("main", "use a; fn g() { let x: a::f = 1; }"), ("a", "fn f() { }")], vec![E0207]),
        (vec![("main", "use a; fn g() { a::E::A; a::E::B; }"), ("a", "enum E { A }")], vec![E0207]),
        // A `use` that leads nowhere can't define something twice.
        (vec![("main", "fn g() { } use a::g;"), ("a", "")], vec![E0208]),
        (vec![("main", "use a; fn g() { b::x(); b::x(); }"), ("a", "")], vec![E0200]),
    ] {
        assert_eq!(codes(&files), want, "{files:?}");
    }
    let mut project = Project::new();
    let library =
        project.library("app", &[("main", "use a::{f, b::g}; use a; fn h() { f(); g(); a::k(); }")]);
    let root = project.tree.libraries[library].root;
    // A file that couldn't be read.
    let file = project.sources.add("app/src/a.crust".into(), String::new());
    let name = project.names.intern("a");
    project.tree.add_module(root, name, Some(file));
    project.files.push(None);
    assert_eq!(project.errors().len(), 0);
}

#[test]
fn libraries_see_only_what_they_use() {
    let build = |main: &str, json: &str| {
        let mut project = Project::new();
        let app = project.library("app", &[("main", main), ("util", "pub fn u() { }")]);
        let json = project.library("json", &[("lib", json), ("lexer", "pub fn lex() { } fn hidden() { }")]);
        let text = project.library("text", &[("lib", "pub fn trim() { } pub struct T { pub x: i32 }")]);
        let listed = Span::new(FileId::from_index(0), 0, 0);
        project.tree.libraries[app].uses = vec![(json, listed)];
        project.tree.libraries[json].uses = vec![(text, listed)];
        project.errors().iter().map(|error| error.code).collect::<Vec<_>>()
    };
    let json = "use text; use lexer::lex; pub fn parse() { text::trim(); lex(); }";
    assert_eq!(build("use json; use json::lexer; fn f() { json::parse(); lexer::lex(); }", json), []);
    assert_eq!(build("use json::lexer::hidden;", json), [E0207]);
    assert_eq!(build("use json; impl json::P { }", "pub struct P;"), [E0211]);
    assert_eq!(build("use text;", json), [E0208], "only `json` uses it");
    assert_eq!(build("", "use util;"), [E0208], "of the program");
    assert_eq!(build("", "use app::util;"), [E0208]);
    assert_eq!(build("use json::T; fn f(t: T) { }", "pub use text::T;"), []);
    assert_eq!(build("fn f() { json::parse(); }", json), [E0200]);
}

#[test]
fn the_path_of_a_module_shows_how_to_get_there() {
    let mut project = Project::new();
    let app = project.library("app", &[("main", ""), ("util", "")]);
    let json = project.library("json", &[("lib", "")]);
    let util = project.library("util", &[("lib", ""), ("text", "")]);
    let listed = Span::new(FileId::from_index(0), 0, 0);
    project.tree.libraries[app].uses = vec![(json, listed)];
    project.tree.libraries[json].uses = vec![(util, listed)];
    let (tree, names) = (&project.tree, &project.names);
    let path = |from, module| tree.path_from(from, module, "S", names);
    let own = tree.modules[tree.libraries[app].root].children[0];
    assert_eq!(path(app, own), "util::S");
    // The program can't use this library, whose name means something else there.
    assert_eq!(path(app, tree.libraries[util].root), "json::util::S");
    assert_eq!(path(app, tree.modules[tree.libraries[util].root].children[0]), "json::util::text::S");
    assert_eq!(path(json, tree.libraries[util].root), "util::S");
    assert_eq!(path(app, tree.libraries[json].root), "json::S");
}

#[test]
fn nothing_at_the_top_is_named_like_a_library() {
    let errors = |files: &[(&str, &str)]| {
        let mut project = Project::new();
        let app = project.library("app", files);
        let json = project.library("json", &[("lib", "pub fn parse() { }"), ("inner", "fn json() { }")]);
        let listed = Span::new(FileId::from_index(0), 0, 0);
        project.tree.libraries[app].uses = vec![(json, listed)];
        project.errors().iter().map(|error| (error.code, error.message.clone())).collect::<Vec<_>>()
    };
    for (main, what) in [
        ("enum json { A }", "enum"),
        ("fn json() { }", "function"),
        ("use json::parse; fn json() { parse(); }", "function"),
        ("use json; fn json() { }", "function"),
        ("struct json; use json::nothing;", "struct"),
    ] {
        let message = format!("the library `json` and the {what} `json` of this project have the same name");
        assert_eq!(errors(&[("main", main)]), [(E0210, message)], "{main}");
    }
    let message = "the library `json` and the module `json` of this project have the same name".to_string();
    assert_eq!(errors(&[("main", "use json::parse; use json;"), ("json", "")]), [(E0210, message)]);
    // Only `use` looks for libraries, and that starts at the top.
    let elsewhere = "use json as j; pub fn json() { j::parse(); }";
    assert_eq!(
        errors(&[
            ("main", "use json; fn f() { json::parse(); }"),
            ("a", elsewhere),
            ("b", ""),
            ("b/json", "")
        ]),
        []
    );
}

#[test]
fn errors_say_what_to_do() {
    let files = |main| {
        [
            ("main", main),
            ("shapes", "pub fn area() { } fn hidden() { } pub struct Circle; pub enum Color { Red }"),
            ("shapes/round", ""),
        ]
    };
    for (main, code, message_, help) in [
        ("fn f() { shapes::area(); }", E0200, "unknown name `shapes`", "add `use shapes;`"),
        ("fn f(c: shapes::Circle) { }", E0202, "unknown name `shapes`", "add `use shapes;`"),
        ("fn f() { area(); }", E0200, "unknown name `area`", "add `use shapes::area;`"),
        ("fn f(c: Circle) { }", E0202, "unknown type `Circle`", "add `use shapes::Circle;`"),
        ("fn f() { round::x(); }", E0200, "unknown name `round`", "add `use shapes::round;`"),
        ("use Shapes;", E0208, "there is no `Shapes`", "did you mean `shapes`?"),
        ("use shapes::aera;", E0208, "there is no `aera` in `shapes`", "did you mean `area`?"),
        ("use shapes::hiden;", E0208, "there is no `hiden` in `shapes`", ""),
        (
            "use crate::shapes;",
            E0208,
            "there is no `crate`",
            "leave out the `crate::`; paths in `use` start at the top of the project",
        ),
        (
            "use app::shapes;",
            E0208,
            "there is no `app`",
            "leave out the `app::`; paths in `use` start at the top of the project",
        ),
        ("use shapes::area::x;", E0208, "nothing is inside of the function `area`", ""),
        (
            "use shapes; fn f() { shapes::aera(); }",
            E0200,
            "there is no `aera` in `shapes`",
            "did you mean `area`?",
        ),
        (
            "use shapes; fn f() { shapes::round::x(); }",
            E0200,
            "`shapes::round` needs a `use` of its own",
            "add `use shapes::round;`, and write `round::…`",
        ),
        ("use shapes; fn f() { shapes; }", E0200, "expected a value, found the module `shapes`", ""),
        ("use shapes; fn f(c: shapes) { }", E0202, "expected a type, found the module `shapes`", ""),
        ("use shapes::hidden;", E0207, "the function `hidden` is private", ""),
        ("use shapes; fn f() { shpes::area(); }", E0200, "unknown name `shpes`", "did you mean `shapes`?"),
        ("fn f() { Red; }", E0200, "unknown name `Red`", "add `use shapes::Color;`, and write `Color::Red`"),
        ("use shapes::Color as C; fn f() { Red; }", E0200, "unknown name `Red`", "did you mean `C::Red`?"),
        (
            "fn shapes() { }",
            E0201,
            "the name `shapes` is defined twice",
            "there is a module with this name; rename one of them",
        ),
    ] {
        assert_eq!(message(&files(main)), (code, message_.into(), help.into()), "{main}");
    }
}

#[test]
fn an_error_can_show_two_files() {
    let text = project(&[("main", "use a::f;\nfn f() { }"), ("a", "pub fn f() { }")]).text();
    let want = "\
error[E0201]: the name `f` is defined twice
 --> app/src/main.crust:2:4
  |
1 | use a::f;
  |        - first brought in here
2 | fn f() { }
  |    ^ defined again here
  |
 ::: app/src/a.crust:1:8
  |
1 | pub fn f() { }
  |        - this is what the `use` brings in
";
    assert_eq!(text, want);
    let private = project(&[("main", "use a::f;"), ("a", "fn f() { }")]).text();
    let want = "\
error[E0207]: the function `f` is private
 --> app/src/main.crust:1:8
  |
1 | use a::f;
  |        ^ can't be used here
  |
 ::: app/src/a.crust:1:4
  |
1 | fn f() { }
  |    - defined here without `pub`
";
    assert_eq!(private, want);
}

#[test]
fn a_circle_shows_every_step() {
    let text = project(&[("main", "use a::x;"), ("a", "pub use b::x;"), ("b", "pub use a::x;")]).text();
    let want = "\
error[E0208]: `x` leads in a circle
 --> app/src/a.crust:1:12
  |
1 | pub use b::x;
  |            ^ starts here
  |
 ::: app/src/b.crust:1:12
  |
1 | pub use a::x;
  |            - goes on here
  |
  = help: one of them must name the module that defines it
";
    assert_eq!(text, want);
}

#[test]
fn long_chains_and_many_names_take_no_time() {
    let count = 20_000;
    let chain: Vec<(String, String)> = (0..count)
        .map(|index| match index {
            0 => ("main".into(), "use m1::f; fn main() { f(); }".into()),
            _ if index + 1 < count => (format!("m{index}"), format!("pub use m{}::f;", index + 1)),
            _ => (format!("m{index}"), "pub fn f() { }".into()),
        })
        .collect();
    let chain: Vec<_> = chain.iter().map(|(path, source)| (path.as_str(), source.as_str())).collect();
    let start = std::time::Instant::now();
    assert_eq!(codes(&chain), []);
    let names: String = (0..20_000).map(|index| format!("f{index}, ")).collect();
    let (uses, functions) = (
        format!("use a::b::{{{names}}};"),
        (0..20_000).map(|index| format!("pub fn f{index}() {{ }}\n")).collect::<String>(),
    );
    assert_eq!(codes(&[("main", &uses), ("a", ""), ("a/b", &functions)]), []);
    let missing = format!("use a::b::{{{names}}};");
    assert_eq!(codes(&[("main", &missing), ("a", ""), ("a/b", "")]).len(), 20_000);
    assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
}

/// Every item keeps the module that it is in.
#[test]
fn items_know_their_module() {
    let mut project = project(&[("main", "fn main() { }"), ("a", ""), ("a/b", "fn g() { }")]);
    let resolutions = project.resolve();
    let paths = |module| project.tree.full_path(module, "x", &project.names);
    let shown = |module| project.tree.path_from(LibraryId::PROGRAM, module, "x", &project.names);
    let modules: Vec<_> = project.tree.modules.iter_enumerated().map(|(id, _)| id).collect();
    assert_eq!(
        modules.iter().map(|id| paths(*id)).collect::<Vec<_>>(),
        ["app::x", "app::a::x", "app::a::b::x"]
    );
    assert_eq!(modules.iter().map(|id| shown(*id)).collect::<Vec<_>>(), ["x", "a::x", "a::b::x"]);
    assert_eq!(resolutions.fns.len(), 2);
    assert!(resolutions.main.is_some());
    let single = ModuleTree::single_file(crust_source::Id::from_index(0));
    let root = single.libraries[LibraryId::PROGRAM].root;
    assert_eq!(single.full_path(root, "x", &project.names), "x");
}

#[test]
fn the_nearest_module_is_suggested() {
    let files =
        |z| [("main", ""), ("a", ""), ("a/y", ""), ("z", z), ("z/y", ""), ("z/x", "fn f() { y::f(); }")];
    let help =
        |z| project(&files(z)).errors().iter().map(|error| error.help.clone().unwrap()).collect::<Vec<_>>();
    assert_eq!(help(""), ["add `use z::y;`"]);
    assert_eq!(help("fn f() { y::f(); }"), ["add `use z::y;`"; 2]);
}

#[test]
fn a_private_name_that_was_brought_in() {
    // `a::inner` can use `f`, but only `a` and the modules in it can.
    let files = |f| [("main", "use a::inner::f;"), ("a", f), ("a/inner", "use a::f;")];
    let (code, text, help) = message(&files("pub fn f() { }"));
    assert_eq!((code, &text[..], &help[..]), (E0207, "the name `f` is private", "write `use a::f;`"));
    let (code, text, help) = message(&files("fn f() { }"));
    assert_eq!((code, &text[..], &help[..]), (E0207, "the name `f` is private", ""));
}

/// The rest of the file must work with the name that the help brings in.
#[test]
fn the_help_for_a_private_name_keeps_the_name() {
    let item = "pub fn f() { } pub enum E { A }";
    for (main, a, want) in [
        ("use a::g; fn t() { g(); }", "use b::f as g;", "write `use b::f as g;`"),
        ("use a::g as h; fn t() { h(); }", "use b::f as g;", "write `use b::f as h;`"),
        ("use a::g as f; fn t() { f(); }", "use b::f as g;", "write `use b::f;`"),
        ("use a::{g as h}; fn t() { h(); }", "use b::f as g;", "write `use b::f as h;`"),
        ("use a::E::A; fn t() { A; }", "use b::E;", "write `use b::E::…;`"),
        ("use a::F::{A as B}; fn t() { B; }", "use b::E as F;", "write `use b::E::…;`"),
        ("use a; fn t() { a::g(); }", "use b::f as g;", "add `use b::f;`, and write `f`"),
        ("use a; fn t() { a::F::A; }", "use b::E as F;", "add `use b::E;`, and write `E::…`"),
    ] {
        let (code, _, help) = message(&[("main", main), ("a", a), ("b", item)]);
        assert_eq!((code, &help[..]), (E0207, want), "{main}");
    }
}

#[test]
fn a_failed_use_with_the_name_of_a_module_is_one_error() {
    let uses = "fn t() { area(2); let x: area = 1; area { }; } fn u() { area(3); }";
    for (start, code) in
        [("use shapes::area;", E0208), ("use shapes::hidden as area;", E0207), ("use missing::area;", E0208)]
    {
        let main = format!("{start} {uses}");
        let shapes = "pub fn aera(x: i32) { } fn hidden() { }";
        assert_eq!(codes(&[("main", &main), ("shapes", shapes), ("area", "")]), [code], "{start}");
    }
    // It was probably meant for the module, so what is wrong with a path from there is another mistake.
    let main = "use shapes::area; fn t() { area::f(); area::g(); }";
    let found = codes(&[("main", main), ("shapes", ""), ("area", "pub fn f() { }")]);
    assert_eq!(found, [E0208, E0200]);
}

#[test]
fn a_use_can_bring_in_where_the_program_starts() {
    for (main, name) in [
        ("use a::main;", Some("main")),
        ("use a::run as main;", Some("run")),
        ("use a; use a::run;", None),
        ("use a::Main as main;", None),
    ] {
        let a = "pub fn main() { } pub fn run() { } pub struct Main;";
        let mut project = project(&[("main", main), ("a", a)]);
        let resolutions = project.resolve();
        let found = resolutions.main.map(|main| project.names.get(resolutions.fns[main].name));
        assert_eq!(found, name, "{main}");
    }
}

#[test]
fn only_the_program_has_the_c_function_main() {
    let foreign = "extern \"C\" { fn main() -> i32; } pub fn f() { main(); }";
    for files in [
        [("main", "fn main() { }"), ("a", foreign)],
        [("main", foreign), ("a", "")],
        [("main", "extern \"C\" { fn main(); } fn main() { }"), ("a", "")],
        [("main", "fn main() { } extern \"C\" { fn main(); }"), ("a", "")],
    ] {
        let (code, text, _) = message(&files);
        assert_eq!((code, &text[..]), (E0201, "the C function `main` is where the program starts"));
    }
}

#[test]
fn suggestions_dont_get_worse_with_more_modules() {
    let many: String = (0..3_000).map(|index| format!("fn function_number_{index}() {{ }}\n")).collect();
    let last = many + "fn f() { function_numbr_1(); }";
    let names: Vec<String> = (0..300).map(|index| format!("a{index}")).collect();
    let mut files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "fn g() { }")).collect();
    files.extend([("main", ""), ("z", &last)]);
    let mut project = project(&files);
    project.resolve();
    let errors = project.out.into_sorted();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].help.as_deref(), Some("did you mean `function_number_1`?"));
}
