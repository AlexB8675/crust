use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_hir::{Program, lower, verify};
use crust_resolve::{ModuleId, ModuleTree, resolve};
use crust_source::{Id, IdVec, Interner, SourceMap, Symbol};
use crust_syntax::{lex, parse};

use crate::check::BodyTypes;
use crate::types::{MAX_TYPE_DEPTH, Type, TypeId, TypeStore};
use crate::{Typed, check};

mod constants;
mod modules;
mod restrict;

struct Checked {
    /// The name and final type of every variable, in order.
    locals: Vec<(String, String)>,
    errors: Vec<Diagnostic>,
}

fn check_source(source: &str) -> (Program, Typed, Interner, Diagnostics) {
    check_files(&[("", source)])
}

/// Checks a program with several modules. Each but the first has a path such as `a/b`, and comes after `a`.
fn check_files(modules: &[(&str, &str)]) -> (Program, Typed, Interner, Diagnostics) {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let (mut tree, mut files) = (ModuleTree::default(), IdVec::new());
    for (path, source) in modules {
        let file = sources.add(path.into(), (*source).into());
        let tokens = lex(file, &sources, &mut names, &mut out);
        let id = files.push(Some(parse(&tokens, &names, &mut out)));
        if path.is_empty() {
            tree.add_library(Symbol::EMPTY, Some(file));
            continue;
        }
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = modules.iter().position(|(path, _)| *path == folder).unwrap();
        assert_eq!(tree.add_module(ModuleId::from_index(parent), names.intern(name), Some(file)), id);
    }
    let resolutions = resolve(&tree, &files, &names, &mut out);
    let program = lower(&tree, &files, &resolutions, &names, &mut out);
    verify(&program).unwrap();
    let typed = check(&program, &names, &mut out);
    if !out.has_errors() {
        crate::verify(&program, &typed).unwrap();
    }
    (program, typed, names, out)
}

/// The result for a program without errors.
pub(crate) fn typed(source: &str) -> Typed {
    let (_, typed, _, out) = check_source(source);
    assert!(!out.has_errors(), "{source}: {:?}", out.into_sorted());
    typed
}

fn checked(source: &str) -> Checked {
    let (program, typed, names, out) = check_source(source);
    let mut locals = Vec::new();
    for (id, function) in program.fns.iter_enumerated() {
        let (Some(body), Some(types)) = (&function.body, &typed.bodies[id]) else { continue };
        for (local, ty) in types.locals.iter_enumerated() {
            locals.push((names.get(body.locals[local].name.name).to_string(), typed.types.name(*ty)));
        }
    }
    Checked { locals, errors: out.into_sorted() }
}

fn codes(source: &str) -> Vec<Code> {
    crust_syntax::with_deep_stack(|| checked(source).errors.iter().map(|error| error.code).collect())
}

/// The type of the last variable with this name, in a program without errors.
fn type_of(source: &str, name: &str) -> String {
    let checked = checked(source);
    assert!(checked.errors.is_empty(), "{source}: {:?}", checked.errors);
    checked.locals.iter().rfind(|(local, _)| local == name).unwrap().1.clone()
}

/// The only error of a program.
fn error(source: &str) -> Diagnostic {
    let mut errors = checked(source).errors;
    assert_eq!(errors.len(), 1, "{source}: {errors:?}");
    errors.remove(0)
}

fn help(source: &str) -> String {
    error(source).help.unwrap_or_default()
}

#[test]
fn literals_take_their_type_from_use() {
    assert_eq!(type_of("fn f(a: u8) { let x = 1; a + x; }", "x"), "u8");
    assert_eq!(type_of("fn f() { let x = 1; }", "x"), "i32");
    assert_eq!(type_of("fn f() { let x = 1.0; }", "x"), "f64");
    assert_eq!(type_of("fn f(a: i64) { let x; x = a; }", "x"), "i64");
    assert_eq!(type_of("fn f(a: f32) { let x = 1.0; x < a; }", "x"), "f32");
    assert_eq!(type_of("fn f() -> u16 { let x = 1; let y = x; y }", "x"), "u16");
    assert_eq!(type_of("fn g(a: i8) { } fn f() { let x = 1 + 2 * 3; g(x); }", "x"), "i8");
    assert_eq!(type_of("fn f(p: bool) -> u64 { let x = if p { 1 } else { 2 }; x }", "x"), "u64");
    assert_eq!(type_of("fn f() { let x = { let y = 1u8; y }; }", "x"), "u8");
    assert_eq!(type_of("fn f() { let x = 1 << 2u8; }", "x"), "i32");
    assert_eq!(type_of("fn f() { let x = { }; }", "x"), "()");
}

#[test]
fn types_of_loops() {
    let given = "c: bool, a: u8, p: *i32, q: *const i32";
    for (value, want) in [
        ("loop { break 1u8; }", "u8"),
        ("loop { if c { break 1; } break a; }", "u8"),
        ("loop { if c { break a; } break 1; }", "u8"),
        ("loop { break; }", "()"),
        ("loop { if c { break p; } break q; }", "*const i32"),
        ("loop { if c { break q; } break p; }", "*const i32"),
        ("'a: loop { loop { if c { break 'a 1.5; } break; } }", "f64"),
        ("'a: loop { let y = loop { if c { break 'a 'x'; } break 2; }; }", "char"),
        ("loop { while c { break; } break a; }", "u8"),
        ("loop { if c { continue; } break { return; } }; let x = 1i8", "i8"),
    ] {
        assert_eq!(type_of(&format!("fn f({given}) {{ let x = {value}; }}"), "x"), want, "{value}");
    }
    let nested = "fn f(c: bool, a: u8) { let x = loop { let y = 1; if c { break y; } break a; }; }";
    assert_eq!(type_of(nested, "y"), "u8");
    for (body, want) in [
        ("loop { }", vec![]),
        ("loop { return 1; }", vec![]),
        ("loop { loop { } }", vec![]),
        ("loop { if c { break 1; } }", vec![]),
        ("'a: loop { while c { break 'a 1; } }", vec![]),
        ("loop { while true { } break 1; }", vec![]),
        // The code after a loop that never ends doesn't run.
        ("loop { } c;", vec![]),
        ("'a: loop { loop { continue 'a; } } c;", vec![]),
        ("while true { }", vec![E0300]),
        ("loop { break; }", vec![E0300]),
        ("loop { if c { break 1; } break; }", vec![E0300]),
        ("loop { break true; }", vec![E0300]),
        ("loop { 1 }", vec![E0300]),
        ("loop { break 1; }; c;", vec![E0300]),
        ("'a: loop { loop { break 'a; } } c;", vec![E0300]),
    ] {
        assert_eq!(codes(&format!("fn f(c: bool) -> i32 {{ {body} }}")), want, "{body}");
    }
    assert_eq!(codes("fn f(a: *[i32; 2]) -> *[i32] { loop { break a; } }"), []);
    assert_eq!(codes("fn f(c: bool) { let x: i64 = loop { if c { break 1; } break true; }; }"), [E0300]);
    assert_eq!(codes("fn f() { let x: i64 = loop { break nope; }; let y: bool = x; }"), [E0200, E0300]);
    // A `while` with such a mistake was meant to have a value, so nothing says that it is missing.
    assert_eq!(codes("fn f(c: bool) -> i32 { while c { break 1; } }"), [E0324]);
    assert_eq!(codes("fn f(c: bool) { let x: i32 = 'a: while c { loop { break 'a 1; } }; }"), [E0324]);
    assert_eq!(codes("fn f(c: bool) -> i32 { while let true = c { break 1; } }"), [E0324]);
    assert_eq!(codes("fn f(c: bool) -> i32 { while c { loop { break 1; }; } }"), [E0300]);
}

#[test]
fn loops_over_ranges() {
    for (range, body, want) in [
        ("0..3", "", "i32"),
        ("0..n", "", "u8"),
        ("n..=3", "", "u8"),
        ("0..1u64", "", "u64"),
        ("-1i16..=2", "", "i16"),
        ("0..3", "let y: i64 = i;", "i64"),
        ("0..(return)", "", "i32"),
        ("(return)..n", "", "u8"),
        ("N..M", "", "usize"),
    ] {
        let source = format!(
            "const N: usize = 1; const M: usize = 2; fn f(n: u8) {{ for i in {range} {{ {body} }} }}"
        );
        assert_eq!(type_of(&source, "i"), want, "{range}");
    }
    let struct_and_const = "struct S { x: i32 } const N: i32 = 1;";
    for (source, want) in [
        ("for i in n..m { }", vec![E0300]),
        ("for i in 0..1.5 { }", vec![E0300]),
        ("for i in 1.5..2.5 { }", vec![E0305]),
        ("for i in 'a'..='z' { }", vec![E0305]),
        ("for i in p..p + 3 { }", vec![E0305]),
        ("for i in true..nope { }", vec![E0305, E0200]),
        // One end never finishes, so the other one decides the type.
        ("for 0 in (return)..5 { }", vec![E0313]),
        ("for 0 in 5..(return) { }", vec![E0313]),
        ("for (a, b) in (return)..5 { a; }", vec![E0300]),
        ("for i in (return)..5u8 { let n: i32 = i; }", vec![E0300]),
        ("for 0 in (return)..(return) { }", vec![E0313]),
        ("for x in (return)..(return) { let n: i32 = x; }", vec![]),
        ("for 0 in 0..3 { }", vec![E0313]),
        ("for N in 0..3 { }", vec![E0313]),
        ("for 0..=255 in 0..n { }", vec![]),
        ("for 0..=254 in 0..n { }", vec![E0313]),
        ("for (a, b) in 0..3 { a; b; }", vec![E0300]),
        ("for i in 0..3 { 1 }", vec![E0300]),
        ("for i in 0..300u8 { }", vec![E0308]),
        ("for i in 0..3 { let y: u8 = i; let z: bool = i; }", vec![E0300]),
        ("for i in 10 { i.x; }", vec![E0323]),
        ("for i in true { }", vec![E0323]),
        ("for i in S { x: 1 }.x { }", vec![E0100]),
        ("for i in s { i + 1; }", vec![E0323]),
        ("for i in nope { i; }", vec![E0200]),
        ("for i in (return) { i; }", vec![E0323]),
        ("let x: i32 = for i in 0..3 { };", vec![E0300]),
        ("let x: () = for i in 0..3 { };", vec![]),
        ("for i in 0..3 { return; } n + m;", vec![E0300]),
    ] {
        let source = format!("{struct_and_const} fn f(n: u8, m: i32, p: *i32, s: S) {{ {source} }}");
        assert_eq!(codes(&source), want, "{source}");
    }
    assert_eq!(codes("fn f() -> i32 { for i in 0..3 { return i; } }"), [E0300]);
    assert_eq!(codes("fn f(n: i32) -> i32 { for i in 0..n { loop { } } n }"), []);
    assert_eq!(help("fn f(n: u8) { for i in n { } }"), "write `0..n` to count");
    assert_eq!(help("fn f() { for i in 10 { } }"), "write `0..10` to count");
    assert_eq!(help("fn f() { for 0 in 0..3 { } }"), "write a name here, and a `match` in the loop");
}

#[test]
fn values_of_for() {
    let head = "struct P { x: i32 } fn make() -> [u8; 2] { [1, 2] }
        fn f(s: *[i32], c: *const [i32], p: *[i32; 3], q: *const [i32; 3], a: [i64; 3], pairs: *[(i32, P)],
            rows: *[[u8; 4]], text: str)";
    for (values, want) in [
        ("s", "*i32"),
        ("c", "*const i32"),
        ("p", "*i32"),
        ("q", "*const i32"),
        ("a", "i64"),
        ("*q", "i32"),
        ("&a", "*const i64"),
        ("&[1, 2, 3]", "*const i32"),
        ("[1, 2u8]", "u8"),
        ("make()", "u8"),
        ("&s[1..]", "*i32"),
        ("pairs", "*(i32, P)"),
        ("rows", "*[u8; 4]"),
        ("rows[0]", "u8"),
        ("&rows[0]", "*u8"),
        ("text.as_bytes()", "*const u8"),
        ("(if true { s } else { return; })", "*i32"),
    ] {
        let source = format!("{head} {{ for x in {values} {{ }} }}");
        assert_eq!(type_of(&source, "x"), want, "{values}");
    }
    for (pattern, values, want) in [
        ("&x", "s", "i32"),
        ("(x, _)", "pairs", "*i32"),
        ("&(x, _)", "pairs", "i32"),
        ("(_, P { x })", "pairs", "*i32"),
        ("(_, P { x: &x })", "pairs", "i32"),
        ("mut x", "a", "i64"),
        ("(x, _)", "[(1u8, true)]", "u8"),
    ] {
        let source = format!("{head} {{ for {pattern} in {values} {{ }} }}");
        assert_eq!(type_of(&source, "x"), want, "{pattern} in {values}");
    }
    for (source, want) in [
        ("for x in &s { }", vec![E0323]),
        ("for x in &&a { }", vec![E0323]),
        ("for x in text { }", vec![E0323]),
        ("for x in \"abc\" { }", vec![E0323]),
        ("for x in s.as_ptr() { }", vec![E0323]),
        ("for x in &text { x + 1; }", vec![E0323]),
        ("for (a, b) in s { a; }", vec![E0300]),
        ("for &x in a { x; }", vec![E0300]),
        ("for 1 in a { }", vec![E0313]),
        ("for &1 in s { }", vec![E0313]),
        ("for (1, _) in pairs { }", vec![E0313]),
        ("for x in c { *x = 1; }", vec![E0315]),
        ("for x in s { x.y; }", vec![E0311]),
        ("for x in [] { }", vec![E0304]),
        ("let l; for x in l { } l = [1];", vec![E0304]),
    ] {
        assert_eq!(codes(&format!("{head} {{ {source} }}")), want, "{source}");
    }
    let help_for = |source: &str| help(&format!("{head} {{ {source} }}"));
    assert_eq!(help_for("for x in &s { }"), "leave out the `&`");
    assert_eq!(help_for("for x in text { }"), "write `text.as_bytes()` for its bytes");
    assert_eq!(help_for("for x in s.as_ptr() { }"), "write where the values end, as in `&pointer[..3]`");
}

#[test]
fn values_of_breaks_must_agree() {
    let found = error("fn f(c: bool) { loop { if c { break; } break 1; }; }");
    assert_eq!(found.message, "expected `()`, found a whole number");
    assert_eq!(found.secondary[0].text, "this `break` has no value");
    let found = error("fn f(c: bool) { loop { if c { break 1; } break; }; }");
    assert_eq!(found.message, "expected a whole number, found `()`");
    assert_eq!(found.primary.text, "this `break` has no value");
    assert_eq!(found.secondary[0].text, "this is a whole number");
    let found = error("fn f(c: bool) { loop { if c { break 1; } break true; }; }");
    assert_eq!(found.message, "expected a whole number, found `bool`");
    assert_eq!(found.secondary[0].text, "this is a whole number");
    let found = error("fn f() -> i32 { while true { return 1; } }");
    assert_eq!(found.help.unwrap(), "write `loop { … }`, which only ends with a `break`");
    assert_eq!(error("fn f(c: bool) -> i32 { while c { return 1; } }").help, None);
}

/// The value of a `break` can itself have one for the same loop.
#[test]
fn breaks_inside_of_a_break() {
    let head = "fn f(c: bool, p: *i32, q: *const i32, a: [i32; 2], s: *const [i32])";
    for (value, want) in [
        ("{ if c { break 1i64; } 2 }", "i64"),
        ("{ if c { break 2; } 1i64 }", "i64"),
        ("{ if c { break q; } p }", "*const i32"),
        ("{ if c { break p; } q }", "*const i32"),
        ("{ if c { break s; } &a }", "*const [i32]"),
        ("break break 1u8", "u8"),
        ("loop { break 'a true; }", "bool"),
        ("{ loop { if c { break 'a q; } break; } p }", "*const i32"),
        ("if c { break 'a p } else { break 'a q }", "*const i32"),
    ] {
        let source = format!("{head} {{ let x = 'a: loop {{ break {value}; }}; }}");
        assert_eq!(type_of(&source, "x"), want, "{value}");
        let source = format!("{head} {{ let x = 'a: loop {{ if c {{ break {value}; }} break {value}; }}; }}");
        assert_eq!(type_of(&source, "x"), want, "{value}, twice");
    }
    // The first value also says what the parts of the next ones have to be.
    let source =
        format!("{head} {{ let x = loop {{ if c {{ break s; }} break if c {{ &a }} else {{ &a }}; }}; }}");
    assert_eq!(type_of(&source, "x"), "*const [i32]");
    for value in [
        "{ if c { break 1; } true }",
        "{ if c { break true; } 1 }",
        "{ if c { break; } 1 }",
        "{ loop { if c { break 'a 1; } break; } }",
        "{ if c { break p; } 1 }",
        "if c { break 'a 1 } else { break 'a true }",
    ] {
        assert_eq!(codes(&format!("{head} {{ 'a: loop {{ break {value}; }}; }}")), [E0300], "{value}");
    }
    let source = "fn f(c: bool) { loop { break { if c { break 1; } true }; }; }";
    let found = error(source);
    assert_eq!(found.message, "expected a whole number, found `bool`");
    assert_eq!(found.primary.span.start as usize, source.find("true").unwrap());
    assert_eq!(found.secondary[0].text, "this is a whole number");
}

/// Code that nothing reaches has the same types as everywhere else.
#[test]
fn loops_that_are_never_reached() {
    for (source, want) in [
        ("return; let x = loop { break 1u8; };", "u8"),
        ("return; let x = loop { if c { break 1; } break 2i64; };", "i64"),
        ("loop { break; let x = loop { break 1u8; }; }", "u8"),
        ("let x = 'a: loop { return; loop { break 'a true; } };", "bool"),
        ("let x = 'a: loop { if c { break 1u8; } return; loop { break 'a 2; } };", "u8"),
        ("let x = 'a: loop { loop { return; loop { break 'a true; } } };", "bool"),
        ("return; let x = 'a: loop { loop { break 'a true; } };", "bool"),
        ("return; let x = loop { };", "()"),
        ("let x = loop { continue; break 1u8; };", "u8"),
        ("let x = loop { if c { break return; } continue; break 1u8; };", "u8"),
        ("let x = loop { return; break; };", "()"),
        ("let x = loop { break return; };", "()"),
        ("let x = { return; 1u8 };", "u8"),
        ("let x = loop { break { return; 1u8 }; };", "u8"),
    ] {
        assert_eq!(type_of(&format!("fn f(c: bool) {{ {source} }}"), "x"), want, "{source}");
    }
    for source in [
        "return; loop { if c { break 1; } break true; };",
        "return; let x: bool = loop { break 1; };",
        "loop { continue; loop { if c { break 1; } break; }; }",
        "'a: loop { if c { break 1; } return; loop { break 'a true; } };",
        "loop { continue; if c { break 1; } break true; };",
        "loop { if c { break { return; 1 }; } break true; };",
        "let x = loop { continue; break 1u8; }; let y: bool = x;",
        "for x in (loop { continue; break 1u8; })..(return) { let y: bool = x; }",
    ] {
        assert_eq!(codes(&format!("fn f(c: bool) {{ {source} }}")), [E0300], "{source}");
    }
    assert_eq!(codes("fn f() -> i32 { return 1; loop { break; } }"), [E0300]);
    assert_eq!(codes("fn f() -> i32 { 'a: loop { return 1; loop { break 'a 2; } } }"), []);
    assert_eq!(codes("fn f() -> i32 { loop { break return 1; }; }"), []);
    // Whether a `break` is reached doesn't matter for what comes after the loop, as in Rust.
    for body in ["return 1; break;", "return 1; break 2u8;", "if c { break 2u8; } return 1;"] {
        assert_eq!(codes(&format!("fn f(c: bool) -> i32 {{ loop {{ {body} }}; }}")), [E0300], "{body}");
    }
}

/// An unknown type must not get through, wherever it stands and however deep it is.
#[test]
fn the_verifier_finds_unknown_types() {
    let source = "struct P { a: (i32, bool) } impl P { fn grow(*self) { } } const N: i32 = 1; static S: u8 = 2;
        fn f(n: i32) -> i32 { let mut p = P { a: (n, true) }; p.grow(); let a = [n]; let s: *const [i32] = &a; for i in 0..n { } n }";
    let (program, _, _, _) = check_source(source);
    type Change<'a> = &'a dyn Fn(&mut Typed, TypeId);
    let result = |change: Change| {
        let mut typed = typed(source);
        let array = typed.types.intern(Type::Array { of: TypeId::ERROR, len: 2 });
        let pointer = typed.types.intern(Type::Pointer { to: array, mutable: true });
        change(&mut typed, pointer);
        crate::verify(&program, &typed)
    };
    fn body(typed: &mut Typed) -> &mut BodyTypes {
        typed.bodies.iter_mut().flatten().find(|body| !body.for_values.is_empty()).unwrap()
    }
    assert_eq!(result(&|_, _| {}), Ok(()));
    let changes: [Change; 13] = [
        &|typed, ty| typed.types.adts.iter_mut().next().unwrap().variants[0].fields[0].ty = ty,
        &|typed, ty| typed.consts.iter_mut().next().unwrap().ty = ty,
        &|typed, _| typed.consts.iter_mut().next().unwrap().value = None,
        &|typed, ty| typed.statics.iter_mut().next().unwrap().pointer = ty,
        &|typed, ty| typed.signatures.iter_mut().next().unwrap().params[0] = ty,
        &|typed, ty| typed.signatures.iter_mut().next().unwrap().ret = ty,
        &|typed, ty| *body(typed).locals.iter_mut().next().unwrap() = ty,
        &|typed, ty| *body(typed).exprs.iter_mut().next().unwrap() = ty,
        // Only an expression can have the type of what never arrives, but no part of one.
        &|typed, _| *body(typed).locals.iter_mut().next().unwrap() = TypeId::NEVER,
        &|typed, _| {
            let array = typed.types.intern(Type::Array { of: TypeId::NEVER, len: 2 });
            *body(typed).exprs.iter_mut().next().unwrap() = array;
        },
        &|typed, ty| *body(typed).for_values.values_mut().next().unwrap() = ty,
        &|typed, ty| *body(typed).array_pointers.values_mut().next().unwrap() = ty,
        &|typed, ty| {
            let mut addresses =
                body(typed).adjustments.values_mut().filter_map(|found| found.address.as_mut());
            *addresses.next().unwrap() = ty;
        },
    ];
    for (index, change) in changes.iter().enumerate() {
        assert!(result(change).is_err(), "change {index} isn't found");
    }
}

/// The right side can say what the left one is, and that the operator doesn't work on it. This is one mistake.
#[test]
fn operands_whose_type_comes_from_the_right_side() {
    for (line, want) in [
        ("let d: i32 = x + 1; x = 2;", vec![]),
        ("let d: bool = x == p; x = p;", vec![]),
        ("let d: isize = x - p; x = p;", vec![E0304]),
        ("let d: bool = x + p; x = p;", vec![E0304]),
        ("let d: i32 = x * p; x = p;", vec![E0305]),
        ("let d: i32 = x * c; x = c;", vec![E0305]),
        ("let d: i32 = x & 1.5; x = 1.5;", vec![E0305]),
        ("let d: i32 = 1.5 & 2.5; x = 1;", vec![E0305]),
        ("let d: i32 = 1.5 << 2; x = 1;", vec![E0305]),
        ("let d: i32 = !1.5; x = 1;", vec![E0305]),
        ("let d: u8 = 2 << 1.5; x = 1;", vec![E0305]),
        ("let d: i32 = x + 1; x = c;", vec![E0300]),
        ("let d: i32 = x + (return); x = c;", vec![E0305]),
        ("let d: bool = x == (return); x = 1;", vec![E0305]),
        ("let d: isize = p - 1.5; x = 1;", vec![E0300]),
        ("let d: isize = p - c; x = 1;", vec![E0300]),
        ("let d: isize = p + c; x = 1;", vec![E0300]),
    ] {
        // The first round has no value for `x` yet, but only a later stage looks at that.
        let source = format!("fn f(p: *i32, c: bool) {{ let x; loop {{ {line} }} }}");
        assert_eq!(codes(&source), want, "{source}");
    }
}

/// A value that never arrives fits where a place gives the type, but no operation works on it, as in Rust. The tests of
/// the driver try everything.
#[test]
fn operations_on_values_that_never_arrive() {
    for (source, want) in [
        ("(return 1) + 2", E0305),
        ("2 + (return 1)", E0305),
        ("p + (return 1)", E0305),
        ("p - (return 1)", E0305),
        ("2 << (return 1)", E0305),
        ("p == (return 1)", E0305),
        ("i += (return 1)", E0305),
        ("-(return 1)", E0305),
        ("!(return 1)", E0305),
        ("&(return 1)", E0305),
        ("*(return 1)", E0305),
        ("*(return 1) = 2", E0305),
        ("(return 1)[0]", E0305),
        ("(return 1)[0] = 'a'", E0305),
        ("&(return 1)[0..]", E0305),
        ("(return 1).a", E0311),
        ("(return 1).a(2)", E0311),
        ("(return 1)(2)", E0309),
        ("for x in (return 1) { }", E0323),
        ("let &x = (return 1)", E0304),
    ] {
        let source = format!("fn f(p: *i32) -> i32 {{ let mut i = 1; {source}; 0 }}");
        assert_eq!(codes(&source), [want], "{source}");
    }
}

/// What a `let` with a pattern keeps depends on whether its variables are copies or addresses.
#[test]
fn addresses_that_a_pattern_keeps() {
    for (line, want) in [
        // Copies, and addresses of what stays.
        ("let &(1, x) | (_, &x) = &(1, 2);", vec![]),
        ("let (_, &x) = &(1, 2);", vec![]),
        ("let (x, &y) = &t;", vec![]),
        ("let ((x, _), &y) = (&t, &2);", vec![]),
        ("let (_, (x, _)) = &pair();", vec![]),
        ("let (x, _) = &*&t;", vec![]),
        // Only the outer pointer is gone, and nothing keeps it.
        ("let (x, _) = &&t;", vec![]),
        ("let (x, _) = &&&t;", vec![]),
        ("let &(x, _) = &(&1, 2) as *const (usize, i32);", vec![]),
        ("let &(x, _) = [(1, &2)].as_ptr();", vec![]),
        ("let (V::A(x) | V::B(x, _)) = V::A(&a);", vec![]),
        ("let (V::A(x) | V::B(_, x)) = V::B(&1, &a);", vec![]),
        ("let S { p: &x } = &S { p: 1 };", vec![]),
        // Addresses of what is gone.
        ("let (x, _) = &(1, 2);", vec![E0316]),
        ("let (_, x) = &&(1, 2);", vec![E0316]),
        ("let (x, &y) = &pair();", vec![E0316]),
        ("let (x, _) = if c { &(1, 2) } else { &t };", vec![E0316]),
        ("let (x, _) = match c { true => { &t } _ => { &(1, 2) } };", vec![E0316]),
        ("let &(x, _) = &(&1, 2) as *const (*const i32, i32);", vec![E0316]),
        ("let (x, _) = &(1, 2) as *const (u32, u32);", vec![E0316]),
        // What a pointer leads to that was moved, converted or made by a method isn't looked at.
        ("let &x = &&1 + 0;", vec![]),
        ("let &x = &&1 as *const *const u8;", vec![]),
        ("let &(1, x) | &(_, x) = [(1, &a), (2, &1)].as_ptr();", vec![]),
        ("let &(_, x) = [(1, &1), (2, &a)].as_ptr() + 1;", vec![]),
        ("let (x, _) = &(1, 2) + 0;", vec![E0316]),
        ("let (_, x) = [(1, 2); 3].get_unchecked(0);", vec![E0316]),
        ("let (x, _) = [(1, 2)].as_ptr();", vec![E0316]),
        ("let (V::A(x) | V::B(_, x)) = V::B(&a, &1);", vec![E0316]),
        ("let S { p: x } = &S { p: 1 };", vec![E0316]),
        // Only one alternative keeps something, or only one of the values is gone.
        ("let ((x, _) | (_, x)) = (&a, &1);", vec![E0316]),
        ("let (x, _) = if c { &&t } else { &&(1, 2) };", vec![E0316]),
        ("let (V::A(x) | V::B(x, _)) = if c { V::A(&a) } else { V::B(&1, &a) };", vec![E0316]),
        ("let (W::A(x) | W::B(&x)) = &W::A(1);", vec![E0316]),
        ("let (W::A(x) | W::B(&x)) = &W::B(&a);", vec![]),
        ("let (x, _) = list().as_ptr();", vec![E0316]),
        ("let &(x, _) = list().as_ptr();", vec![]),
        // Each address is reported once.
        ("let (x, y) = &(1, 2);", vec![E0316]),
        ("let (x, y) = (&(1, 2), &3);", vec![E0316, E0316]),
    ] {
        let source = format!(
            "struct S {{ p: i32 }} enum V {{ A(*const i32), B(*const i32, *const i32) }}
            enum W {{ A(i32), B(*const i32) }} fn list() -> [(i32, i32); 2] {{ loop {{ }} }}
            fn pair() -> (i32, *const (i32, i32)) {{ loop {{ }} }}
            fn f(c: bool) {{ let a = 1; let t = (1, 2); {line} }}"
        );
        assert_eq!(codes(&source), want, "{line}");
    }
}

/// The patterns for a value that never arrives say which type it has, and must cover that, as in Rust.
#[test]
fn patterns_for_values_that_never_arrive() {
    for (line, want) in [
        ("let 1: i32 = return;", vec![E0313]),
        ("let 1 = return;", vec![E0313]),
        ("let (1, x): (i32, i32) = return;", vec![E0313]),
        ("match (return) { 1 => { } }", vec![E0313]),
        ("match (return) { true => { } }", vec![E0313]),
        ("match (return) { (1, _) => { } }", vec![E0313]),
        ("match (return) { &x => { } }", vec![E0304]),
        ("for 1 in [return] { }", vec![E0313]),
        ("match (return) { }", vec![]),
        ("match (return) { x if c => { } }", vec![]),
        ("match (return) { x if c => { let y: () = x; } }", vec![E0313]),
        ("match (return) { () if c => { } }", vec![E0313]),
        ("match (return) { () => { } () => { } }", vec![W0001]),
        ("match (return) { (x, _) => { } }", vec![]),
        ("match (return) { (x, _) if c => { } _ => { } }", vec![]),
        ("let y = return; match y { x if c => { } }", vec![]),
        ("let y = return; match y { () if c => { } }", vec![E0313]),
        ("match (return) { _ => { } _ => { } }", vec![]),
        ("match (return) { 1 => { } 1 => { } _ => { } }", vec![W0001]),
        ("if let 1 = (return) { }", vec![]),
        ("match (return) { 1 => { } _ => { } }", vec![]),
        ("match (return) { true => { } false => { } }", vec![]),
        ("let (x, _) = return;", vec![]),
        ("for x in (return)..(return) { let n: u8 = x; }", vec![]),
        ("for x in (return)..(return) { let n: bool = x; }", vec![E0300]),
        ("let mut x = return; x = if c { &m } else { &a };", vec![]),
    ] {
        let source = format!("fn f(c: bool) {{ let a = 1; let mut m = 1; {line} }}");
        assert_eq!(codes(&source), want, "{line}");
    }
}

/// An expression is checked in the same way, whether what comes before it finishes or not.
#[test]
fn code_after_something_that_never_finishes() {
    for value in ["{ }", "{ ; }", "if c { }", "if c { } else { 5 }", "if c { 5 } else { }", "while c { }"] {
        for before in ["", "return 1;", "loop { }", "{ return 1; };"] {
            for source in [format!("{before} {value}"), format!("{before} let x: i32 = {value}; x")] {
                assert_eq!(codes(&format!("fn f(c: bool) -> i32 {{ {source} }}")), [E0300], "{source}");
            }
        }
    }
    for source in [
        "return 1;",
        "{ return 1; }",
        "{ { return 1; }; }",
        "return 1; 2; ",
        "return 1; let x = 2;",
        "if c { return 1; } else { return 2; }",
        "if c { return 1; } else { return 2; };",
        "if return 1 { };",
        "let x: i32 = if c { return 1; } else { 5 }; x",
        "match c { true => return 1, false => loop { } };",
        "g(return 1);",
    ] {
        assert_eq!(codes(&format!("fn g(a: i32) {{ }} fn f(c: bool) -> i32 {{ {source} }}")), [], "{source}");
    }
}

#[test]
fn a_break_keeps_its_value() {
    for (source, want) in [
        ("let p = loop { break &1; };", vec![E0316]),
        ("loop { break &(1 + 2); };", vec![E0316]),
        ("let p; p = loop { if c { break &a; } break &1; };", vec![E0316]),
        ("let &p = loop { break &1; };", vec![E0316]),
        ("let (p, q) = loop { break (&a, &1); };", vec![E0316]),
        ("let (1, p, _) | (_, _, p) = (2, &a, &1);", vec![E0316]),
        ("let (p, 1) | (p, _) = (&1, 2);", vec![E0316]),
        ("let p = loop { break &a; };", vec![]),
    ] {
        assert_eq!(codes(&format!("fn f(c: bool) {{ let a = 1; {source} }}")), want, "{source}");
    }
}

#[test]
fn errors() {
    for (source, want) in [
        ("fn f() -> i32 { true }", vec![E0300]),
        ("fn f(a: i32, b: i64) { a + b; }", vec![E0300]),
        ("fn f() { if 1 { } }", vec![E0300]),
        ("fn f() -> i32 { if true { 1 } }", vec![E0300]),
        ("fn f() -> i32 { if true { 1 } else { false } }", vec![E0300]),
        ("fn f() { let x = if true { 1 } else { false }; x; }", vec![E0300]),
        ("fn f() { if true { 1 } }", vec![E0300]),
        ("fn f() { while true { 1 } }", vec![E0300]),
        ("fn f() -> i32 { 1; }", vec![E0300]),
        ("fn f() -> i32 { }", vec![E0300]),
        ("fn f() -> i32 { return; }", vec![E0300]),
        ("fn f() { return 1; }", vec![E0300]),
        ("fn f() { let x: bool = 1; let y: i32 = 1.5; }", vec![E0300, E0300]),
        ("fn f() { let mut x = 1; x = true; x = 2; }", vec![E0300]),
        ("fn f() { 1 && true; true || 1; }", vec![E0300, E0300]),
        ("fn f() { f; }", vec![E0300]),
        ("fn g(a: i32) { } fn f() { g(); }", vec![E0301]),
        ("fn g(a: i32) { } fn f() { g(1, true); }", vec![E0301]),
        ("fn g(a: i32) { } fn f() { g(true); }", vec![E0300]),
        ("fn f() { let x; }", vec![E0304]),
        ("fn f() { let _; }", vec![E0304]),
        ("fn f() { let _: i32; }", vec![]),
        ("fn f() { let x; let y = x; y; }", vec![E0304]),
        ("fn f() { true + false; }", vec![E0305]),
        ("fn f() { true + 1; }", vec![E0305]),
        ("fn f() { 1 + true; }", vec![E0300]),
        ("fn f() { -1u8; }", vec![E0305]),
        ("fn f() { let x: u8 = -1; }", vec![E0305]),
        ("fn f() { !1.0; }", vec![E0305]),
        ("fn f() { 1.0 & 2.0; }", vec![E0305]),
        ("fn f() { 1.5 << 1; 1 << 1.5; }", vec![E0305, E0305]),
        ("fn f() { true < false; let u = { }; u == u; }", vec![E0305, E0305]),
        ("fn f() { let mut x = true; x += true; }", vec![E0305]),
        ("fn f() { let x; x = true; x + x; }", vec![E0305]),
        ("fn f() { 1.5 as bool; }", vec![E0306]),
        ("fn f() { 1 as bool; true as f64; 1 as (); }", vec![E0306; 3]),
        ("fn f() { true as bool; let u = { }; u as (); 1 as i32; }", vec![]),
        ("fn f() { let x = 1; x(); }", vec![E0309]),
        ("fn f() { 1(2); }", vec![E0309]),
    ] {
        assert_eq!(codes(source), want, "{source}");
    }
}

#[test]
fn an_unknown_type_causes_no_further_errors() {
    for source in [
        "fn f() { let x = nope; x + 1; x(); -x; !x; x as bool; if x { } x = true; }",
        "fn f() -> i32 { nope }",
        "fn f() { nope(1, true); let y = nope(2); y + 1.5; }",
        "fn f() { let x: nope = 1; x + true; }",
        "fn g(a: nope) -> nope { } fn f() { g(1) + g(true); }",
        "fn f(a: i32, b: i64) { let x = a + b; x(); x + 1.5; let y: bool = x; }",
    ] {
        assert_eq!(codes(source).len(), if source.contains("-> nope") { 2 } else { 1 }, "{source}");
    }
}

#[test]
fn allowed() {
    for source in [
        "fn f(a: i32, b: u8) { a << b; a >> 1u64; }",
        "fn f(a: bool, b: bool) { a == b; a != b; a & b; a | b; a ^ b; !a; }",
        "fn f(a: f64) { a % 2.0; -a; a >= 1.0; }",
        "fn f(a: i32) { a as f32; a as u8; 1.5 as i32; true as u8; 1.5f32 as f64; a as i32; }",
        "extern \"C\" { fn put(c: i32) -> i32; } fn f() -> i32 { put(65) }",
        "fn f() -> i32 { return 1 }",
        "fn f() { { 1; } }",
        "fn f() { let x: (); x = { }; }",
    ] {
        assert_eq!(codes(source), [], "{source}");
    }
}

#[test]
fn number_edges() {
    let good = "fn f() { -2147483648; -128i8; 255u8; 18446744073709551615u64; -9223372036854775808i64; }";
    assert_eq!(codes(good), []);
    let bad = "fn f() { 2147483648; -129i8; 300u8; 18446744073709551616u64; }";
    assert_eq!(codes(bad), [E0308; 4]);
    assert_eq!(codes("fn f() { 1e400; 1e39f32; 1e39; 3.4e38f32; }"), [E0308, E0308]);
    assert_eq!(codes("fn f() { -(128i8); }"), [], "the value is checked where it is negated");
    assert_eq!(codes("fn f() { -(-128i8); }"), [E0319]);
    assert_eq!(codes("fn f(a: i8) { a - 128; }"), [E0308]);
}

#[test]
fn a_converted_literal_takes_the_new_type() {
    assert_eq!(codes("fn f() { 3000000000 as u32; -3000000000 as i64; -1 as u8; !3000000000 as u64; }"), []);
    assert_eq!(codes("fn f() { 300 as u8; (300) as u8; -129 as i8; !300 as u8; }"), [E0308; 4]);
}

#[test]
fn converting_anything_else_does_not_change_its_type() {
    for (source, name, want) in [
        ("fn f() { let n = 5; n as u8; }", "n", "i32"),
        ("fn f() { let n = 300; n as u8; (n * 2) as i64; }", "n", "i32"),
        ("fn f() { let n = 5; let m = (n * 400) as u8; m }", "n", "i32"),
        ("fn f() { let x = 1.5; x as f32; }", "x", "f64"),
        ("fn g(n: i32) { } fn f() { let n = 5; let m = n as i64; g(n); }", "n", "i32"),
    ] {
        let source = source.replace("; m }", "; m; }");
        assert_eq!(type_of(&source, name), want, "{source}");
    }
}

#[test]
fn diverging_code_fits_any_type() {
    let unknown = "let n = if c { return; } else { return; };";
    assert_eq!(type_of(&format!("fn f(p: *i32, c: bool) {{ {unknown} p[n]; }}"), "n"), "isize");
    assert_eq!(type_of(&format!("fn f(p: *i32, c: bool) {{ {unknown} p - n; }}"), "n"), "isize");
    for source in [
        "fn f(a: bool) -> i32 { if a { return 1; } else { 2 } }",
        "fn f() -> i32 { while true { } return 1; }",
        "fn f(a: bool) -> i32 { if a { return 1; } else { return 2; } }",
        "fn g(a: i32) { } fn f() -> i32 { g(return 1); }",
        "fn f() -> i32 { let x: i32 = return 1; x }",
        "fn f() -> i32 { let x = return 1; }",
        "fn f(a: bool) { while a { let x = if a { break } else { 1u8 }; x + 1; } }",
        "fn f(a: bool) -> bool { a && return true }",
    ] {
        assert_eq!(codes(source), [], "{source}");
    }
    assert_eq!(codes("fn f(a: bool) -> i32 { if a { return 1; } }"), [E0300], "the end can be reached");
    assert_eq!(codes("fn f(a: bool) -> i32 { while a { return 1; } }"), [E0300], "the loop may never run");
}

#[test]
fn mismatch_points_at_both_sides() {
    let mismatch = error("fn f() -> i32 { true }");
    assert_eq!(mismatch.message, "expected `i32`, found `bool`");
    assert_eq!((mismatch.primary.span.start, mismatch.primary.text.as_str()), (16, "this is `bool`"));
    let because = &mismatch.secondary[0];
    assert_eq!((because.span.start, because.text.as_str()), (10, "expected `i32` because of this"));

    let branches = error("fn f(p: bool) { let x = if p { 1 } else { false }; }");
    assert_eq!(branches.message, "expected a whole number, found `bool`");
    assert_eq!((branches.primary.span.start, branches.secondary[0].span.start), (42, 31));
}

#[test]
fn a_dropped_value_is_explained() {
    let dropped = error("fn f() -> i32 { 1; }");
    assert_eq!((dropped.primary.span.start, dropped.primary.text.as_str()), (16, "the `;` drops this value"));
    assert_eq!(dropped.help.as_deref(), Some("remove the `;` after it"));
    let missing = error("fn f() -> i32 { }");
    assert_eq!((missing.primary.span.start, missing.primary.span.end), (16, 17));
}

#[test]
fn helpful_suggestions() {
    for (source, want) in [
        ("fn f(a: i32) -> i64 { a }", "convert it with `a as i64`"),
        ("fn g() -> i32 { 1 } fn f() -> i64 { g() }", "convert it with `as i64`"),
        ("fn f(a: i32, b: i64) { a + b; }", "convert it with `a as i64`"),
        ("fn f(a: i64, b: i32) { a + b; }", "convert it with `b as i64`"),
        ("fn f() { let x: f64 = 1; }", "write `1.0`"),
        ("fn f(a: i32) { if a = 1 { } }", "write `==` to compare"),
        ("fn f() { 1 as bool; }", "compare it instead, such as `value != 0`"),
        ("fn f() { let x; }", "write its type, such as `let x: i32`"),
        ("fn f() { let _; }", "write its type, such as `let _: i32`"),
        ("fn f() { 2147483648; }", "write `2147483648i64`"),
        ("fn f() { -9223372036854775808; }", "write `-9223372036854775808i64`"),
        ("fn f() { 9223372036854775808; }", "write `9223372036854775808u64`"),
        ("fn f() { -9223372036854775809; }", ""),
        ("fn f() { f; }", "call it with `f()`"),
        ("fn f() -> i32 { if true { 1 } }", "add an `else`"),
    ] {
        assert_eq!(help(source), want, "{source}");
    }
}

#[test]
fn argument_count_is_explained() {
    let wrong = error("fn g(a: i32) { } fn f() { g(); }");
    assert_eq!(wrong.message, "`g` takes 1 argument, but 0 were given");
    assert_eq!((wrong.primary.span.start, wrong.secondary[0].span.start), (26, 3));
    assert_eq!(error("fn g() { } fn f() { g(1); }").message, "`g` takes 0 arguments, but 1 was given");
}

#[test]
fn a_broken_block_has_no_type_errors() {
    for (source, want) in [
        ("fn f() -> i32 { (1 + 2 }", E0102),
        ("fn f() -> i32 { 1 + 2 3 }", E0100),
        ("fn f() -> i32 { let a = 1 }", E0101),
        ("fn f() -> i32 { 40 § 2 }", E0001),
        ("fn f() -> i32 { if true { 1 + } else { 2 } }", E0100),
        ("fn f() { 1 + }", E0100),
    ] {
        assert_eq!(codes(source), [want], "{source}");
    }
    let deep = format!("fn f() -> i32 {{ {}1{} }}", "(".repeat(3_000), ")".repeat(3_000));
    assert_eq!(codes(&deep), [E0105]);
    let chain = format!("fn f() -> i32 {{ {}{{ 0 }} }}", "if true { 1 } else ".repeat(3_000));
    assert_eq!(codes(&chain), [E0105]);
}

#[test]
fn a_broken_signature_or_call_has_no_type_errors() {
    let uses = "fn g() -> i32 { let x = add(1, 2); add(x, 3) }";
    for (source, want) in [
        ("fn add(a: i32, b: i32) i32 { a + b }", E0100),
        ("fn add(a: i32, b: i32): i32 { a + b }", E0100),
        ("fn add(a: i32, b: i32) => i32 { a + b }", E0100),
        ("fn add(a: i32, b: i32) -> { a + b }", E0100),
        ("extern \"C\" { fn add(a: i32, b: i32) i32; }", E0100),
        ("extern \"C\" { const X: i32; fn add(a: i32, b: i32) -> i32; }", E0100),
        ("fn add(a: i32, b: i32) -> i32 { a + b } fn h(x: i32) -> i32 { add(x, %x) }", E0100),
        ("fn add(a: i32, b: i32) -> i32 { a + b } fn h(x: i32) -> i32 { add(%x, x) }", E0100),
        ("fn add(a: i32, b: i32) -> i32 { a + b } fn h() -> i32 { add(%) }", E0100),
    ] {
        assert_eq!(codes(&format!("{source} {uses}")), [want], "{source}");
    }
    let wrong_body = "fn add(a: i32, b: i32) i32 { a == b }";
    assert_eq!(codes(&format!("{wrong_body} {uses}")), [E0100, E0300], "the body is still checked");
}

#[test]
fn pointer_types() {
    for (source, name, want) in [
        ("fn f() { let mut a = 1; let p = &a; }", "p", "*i32"),
        ("fn f() { let a = 1u8; let p = &a; }", "p", "*const u8"),
        ("fn f(p: **const i32) { let q = &**p; }", "q", "*const i32"),
        ("fn f(p: *const *i32) { let q = &**p; }", "q", "*i32"),
        ("fn f(p: *const i32) { let mut q = p; let r = &q; }", "r", "**const i32"),
        ("fn f(p: *i32, c: bool) { let a = 1; let q = if c { p } else { &a }; }", "q", "*const i32"),
        ("fn f(p: *i32, c: bool) { let a = 1; let q = if c { &a } else { p }; }", "q", "*const i32"),
        (
            "fn f(p: *i32, c: bool) { let a = 1; let q = if c { p } else if c { &a } else { p }; }",
            "q",
            "*const i32",
        ),
        ("fn f(p: *i32, q: *const i32) { let d = p - q; }", "d", "isize"),
        ("fn f(p: *i32, q: *const i32) { let d = p == q || p < q; }", "d", "bool"),
        ("fn f(p: *u8) { let mut n = 0; n = p[1]; }", "n", "u8"),
        ("fn f(p: *u8) { let q = p + 1 - 2; }", "q", "*u8"),
        ("fn f(p: *u8) { let mut i = 0; p[i]; i += 1; }", "i", "isize"),
        ("fn f(p: *u8, n: usize) { let mut i = 0; p[i]; while i < n { i += 1; } }", "i", "usize"),
        ("fn f() { let x; let p = &x; x = 1u16; }", "p", "*const u16"),
        ("fn f(n: usize) { let p = n as *u8; let n = p as usize; }", "n", "usize"),
        ("fn f() { let p = 0 as **i32; }", "p", "**i32"),
    ] {
        assert_eq!(type_of(source, name), want, "{source}");
    }
}

#[test]
fn pointer_errors() {
    for (source, want) in [
        ("fn f(p: *const i32) { *p = 1; }", vec![E0315]),
        ("fn f(p: *const i32) { p[1] += 1; }", vec![E0315]),
        ("fn f(p: *const *i32) { **p = 1; }", vec![]),
        ("fn f(p: **const i32) { *p = *p; **p = 1; }", vec![E0315]),
        ("fn g(p: *i32) { } fn f() { let a = 1; g(&a); }", vec![E0300]),
        ("fn f(p: *const i32) -> *i32 { p }", vec![E0300]),
        ("fn f(p: *const i32) -> *i32 { p as *i32 }", vec![]),
        ("fn f(p: *i32) -> *const i32 { p }", vec![]),
        ("fn f(p: **i32) -> **const i32 { p }", vec![E0300]),
        ("fn f(p: *const i32, q: *i32) { let mut r = q; r = p; }", vec![E0300]),
        ("fn f(p: **i32, q: *const i32) { *p = q; }", vec![E0300]),
        ("fn f(p: *i32) -> *i64 { p }", vec![E0300]),
        ("fn f(p: *i32) -> *i64 { p as *i64 }", vec![]),
        ("fn f(n: usize) -> *u8 { n as *u8 }", vec![]),
        ("fn f(n: i32) -> *u8 { n as *u8 }", vec![E0306]),
        ("fn f(p: *u8) -> i32 { p as i32 }", vec![E0306]),
        ("fn f(p: *u8) -> bool { p as bool }", vec![E0306]),
        ("fn f(a: i32) { *a; }", vec![E0305]),
        ("fn f() { *1; }", vec![E0305]),
        ("fn f(a: i32) { a[0]; }", vec![E0305]),
        ("fn f(p: *i32) { p * 2; }", vec![E0305]),
        ("fn f(p: *i32) { !p; }", vec![E0305]),
        ("fn f(p: *i32) { p + p; }", vec![E0300]),
        ("fn f(p: *i32) { let mut q = p; q -= p; }", vec![E0300]),
        ("fn f(p: *i32) { let mut q = p; q -= 1; q += 1usize; }", vec![]),
        ("fn f(p: *i32) { 1 + p; }", vec![E0300]),
        ("fn f(p: *i32, q: *i64) { p - q; }", vec![E0300]),
        ("fn f(p: *i32, q: *i64) { p == q; }", vec![E0300]),
        ("fn f(p: *i32) { if p { } }", vec![E0300]),
        ("fn f(p: *i32, i: i32) { p[i]; }", vec![E0300]),
        ("fn g(n: i32) { } fn f(p: *i32) { let i = 0; p[i]; g(i); }", vec![E0300]),
        ("fn f(p: *i32) { p[1.0]; }", vec![E0300]),
        ("fn f(p: *i32) { p[-1]; }", vec![]),
        ("fn f(p: *i32) { p[3000000000]; }", vec![]),
        ("fn f() { let mut p; *p = 1; p = 2; }", vec![E0304]),
        ("fn f() { *nope = 1; nope2[1]; &nope3; }", vec![E0200, E0200, E0200]),
        ("extern \"C\" { fn g(p: *i32) -> *const u8; }", vec![]),
    ] {
        assert_eq!(codes(source), want, "{source}");
    }
}

#[test]
fn addresses_of_temporary_values() {
    for (source, want) in [
        ("fn f() { let p = &(1 + 2); }", vec![E0316]),
        ("fn f() { let p = { &(1 + 2) }; }", vec![E0316]),
        ("fn f(c: bool, q: *const i32) { let p = if c { &1 } else { q }; }", vec![E0316]),
        ("fn f() { let p: *const i32 = &1; }", vec![E0316]),
        ("fn f() { let p = &1 as *const u8; }", vec![E0316]),
        ("fn f(a: i32) { let p = &&a; }", vec![E0316]),
        ("fn f(q: *i32) { let p = &q[1]; let r = &*q; }", vec![]),
        ("fn f() { let n = *&(1 + 2); }", vec![]),
        ("fn g(p: *const i32) { } fn f() { g(&(1 + 2)); }", vec![]),
        ("fn f() { let p: *const i32; p = &(1 + 2); }", vec![E0316]),
        ("fn f(p: **const i32) { *p = &1; }", vec![E0316]),
        ("fn f() -> *const i32 { return &1; }", vec![E0316]),
        ("fn f() -> *const i32 { &1 }", vec![E0316]),
        ("fn f(c: bool) -> *const i32 { if c { &1 } else { &2 } }", vec![E0316, E0316]),
        ("fn f() { let p = &(1 + 2) + 0; let q = &1 - 1; }", vec![E0316, E0316]),
        ("fn f() { let n = &1 - &1; let same = &1 == &2; }", vec![]),
        // Only what a variable gets is kept.
        ("fn f() { let _ = &1; let &n = &1; let &(a, _) = &(1, 2); let &(_, &b) = &(1, &2); }", vec![]),
        ("struct S { x: i32 } fn f() { let &S { x } = &S { x: 1 }; }", vec![]),
        ("struct S { x: i32 } fn f() { let S { x } = &S { x: 1 }; }", vec![E0316]),
        ("struct S { x: *const i32, n: i32 } fn f() { let S { n, .. } = S { x: &1, n: 1 }; }", vec![]),
        ("struct S { x: *const i32, n: i32 } fn f() { let S { n, x } = S { x: &1, n: 1 }; }", vec![E0316]),
        ("fn f() { let &p = { &&1 }; let &q = &&1 as *const *const i32; }", vec![E0316, E0316]),
        ("fn f(c: bool) { let &p = if c { &&1 } else { &&2 }; }", vec![E0316; 2]),
        ("fn f(c: bool) { let &p = match c { true => &&1, false => &&2 }; }", vec![E0316; 2]),
        ("struct S { p: *const i32 } fn f() { let &S { p } = { &S { p: &1 } }; }", vec![E0316]),
        ("fn f(c: bool) { let &n = { &1 }; let (a, _) = if c { (1, &2) } else { (3, &4) }; }", vec![]),
        ("fn f() { let (&n | &n) = &1; let (&(a, _) | &(a, _)) = &(1, &2); }", vec![]),
        ("fn f() { let (&p | &p) = &&1; }", vec![E0316]),
        ("fn f() { let &p = &&1 == &&2; }", vec![E0300]),
        ("fn f(c: bool) { let &n = if c { &1 } else { &2 }; let &m = &1 as *const i32 + 0; }", vec![]),
        ("fn f() { let &p = &&1; let (q, _) = (1, &1); let (_, r) = (1, &1); }", vec![E0316; 2]),
    ] {
        assert_eq!(codes(source), want, "{source}");
    }
}

/// What such an address leads to is gone too, but not what is behind a pointer that is stored there.
#[test]
fn addresses_through_the_address_of_a_temporary_value() {
    let given = "struct S { a: [i32; 2], p: *S } fn f(s: *S, v: *[i32]) { let a = [1, 2]; let kept =";
    for kept in [
        "&(&[1, 2])[0]",
        "&(&[1, 2][..])[0]",
        "&(&[1, 2])[..]",
        "&*&1",
        "(&[1, 2]).as_ptr()",
        "(&S { a: [1, 2], p: s }).a.as_ptr()",
        "&(&S { a: [1, 2], p: s }).a",
        "&(&&S { a: [1, 2], p: s }).a[0]",
    ] {
        assert_eq!(codes(&format!("{given} {kept}; }}")), [E0316], "{kept}");
    }
    for kept in [
        "(&\"abc\").as_ptr()",
        "(&&a).as_ptr()",
        "(&v).as_ptr()",
        "(&&\"abc\").as_bytes()",
        "&(&s).a",
        "&(&S { a: [1, 2], p: s }).p.a[0]",
        "&(&v[1..])[0]",
        "(&[1, 2]).len()",
    ] {
        assert_eq!(codes(&format!("{given} {kept}; }}")), [], "{kept}");
    }
}

#[test]
fn pointer_help() {
    for (source, want) in [
        ("fn g(p: *i32) { } fn f() { let a = 1; g(&a); }", "declare it as `mut a`"),
        ("fn g(p: *i32) { } fn f() { for i in 0..3 { g(&i); } }", "declare it as `mut i`"),
        ("fn g(p: *i32) { } fn f(q: (i32, i32)) { let (a, _) = q; g(&a); }", "declare it as `mut a`"),
        ("fn g(p: *i32) { } fn f(a: i32) { g(&a); }", "copy it first: `let mut a = a;`"),
        ("fn f(p: *const i32) -> *i32 { p }", "convert it with `p as *i32`"),
        ("fn f(p: *i32) -> *i64 { p }", "convert it with `p as *i64`"),
        ("fn f(p: *i32) -> i32 { p }", "write `*p` for the value it points to"),
        ("fn g(p: *const i32) { } fn f(a: i32) { g(a); }", "take its address with `&a`"),
        ("fn f(p: *i32, i: i32) { p[i]; }", "convert it with `i as isize`"),
        ("fn f(n: i32) -> *u8 { n as *u8 }", "convert it to `usize` first"),
        ("fn g(p: *i32) { } fn f() { let mut a = 1; g(a); }", "take its address with `&a`"),
        (
            "fn g(p: *i32) { } fn f() { let a = 1; g(a); }",
            "declare it as `mut a`, and take its address with `&a`",
        ),
        (
            "fn g(p: *i32) { } fn f(a: i32) { g(a); }",
            "copy it first: `let mut a = a;`, and take its address with `&a`",
        ),
        ("fn f(p: *i32) { let mut x; x + p; x = p; }", "write its type, such as `let x: *i32`"),
    ] {
        assert_eq!(help(source), want, "{source}");
    }
}

#[test]
fn working_out_a_suggestion_decides_no_types() {
    for source in [
        "fn g(p: *u8) { } fn f() { let x = 1; g(x); let y: i64 = x; }",
        "fn f(p: *u8) { let mut x = 1; x = p; let y: i64 = x; }",
        "fn g(p: *u8) { } fn f() { let x = 1; g(&x); let y: i64 = x; }",
        "fn f() { let x = 1; let y: u8 = { x; }; let z: i64 = x; }",
    ] {
        assert_eq!(codes(source), [E0300], "{source}");
    }
}

#[test]
fn a_pointer_that_is_known_too_late() {
    for source in [
        "fn f(p: *i32) { let mut x; x + p; x = p; }",
        "fn f(p: *i32) { let mut x; x - p; x = p; }",
        "fn f(p: *i32) { let x = return; x - p; }",
    ] {
        assert_eq!(codes(source), [E0304], "{source}");
    }
}

#[test]
fn both_branches_decide_the_type_of_a_variable() {
    for value in ["if c { p } else { q }", "if c { q } else { p }"] {
        let parameters = "p: *i32, q: *const i32, c: bool";
        assert_eq!(type_of(&format!("fn f({parameters}) {{ let r; r = {value}; }}"), "r"), "*const i32");
        assert_eq!(type_of(&format!("fn f({parameters}) {{ let r = {value}; }}"), "r"), "*const i32");
    }
}

#[test]
fn deeply_nested_types() {
    let stars = format!("fn f(p: {}i32) {{ let q = &p; }}", "*".repeat(100_000));
    assert_eq!(codes(&stars), [E0105]);
    let mut lines = String::from("fn f() { let mut x0 = 1;\n");
    for index in 0..10_000 {
        lines += &format!("let mut x{} = &x{index};\n", index + 1);
    }
    let start = std::time::Instant::now();
    assert_eq!(codes(&(lines + "}")), [E0105]);
    // Here each type becomes known only after the one around it was made.
    let mut lines: String = (0..10_000).map(|index| format!("let mut x{index};\n")).collect();
    for index in 0..9_999 {
        lines += &format!("x{index} = &x{};\n", index + 1);
    }
    assert_eq!(codes(&format!("fn f() {{ {lines} x9999 = 1; let y; y = &x0; }}")), [E0105]);
    // Only the last address is one too many.
    let lines: String =
        (0..1_999).map(|index| format!("let mut y{index}; let mut x{index} = &y{index};\n")).collect();
    let equal: String = (0..1_998).map(|index| format!("y{index} = x{};\n", index + 1)).collect();
    assert_eq!(codes(&format!("fn f() {{ {lines} {equal} y1998 = 1; }}")), []);
    assert_eq!(codes(&format!("fn f() {{ {lines} {equal} y1998 = 1; &x0; }}")), [E0105]);
    assert!(start.elapsed().as_secs() < 10, "took {:?}", start.elapsed());
}

const POINT: &str = "struct P { x: f64, y: f64 } impl P {
    fn sum(*const self) -> f64 { self.x + self.y }
    fn grow(*self) { self.x += 1.0; }
    fn moved(self, by: f64) -> Self { P { x: self.x + by, y: self.y } }
    fn new() -> Self { P { x: 0.0, y: 0.0 } }
} ";

#[test]
fn struct_errors() {
    for (body, want) in [
        ("let p = P { x: 1.0, y: 2.0 }; p.sum(); (&&p).sum(); P::new().sum();", vec![]),
        ("let mut p = P::new(); p.grow(); p.x = 3.0; (&p).y = 1.0;", vec![]),
        ("let p = P::new(); p.grow();", vec![E0307]),
        ("let p = P::new(); p.x = 1.0;", vec![E0307]),
        ("let p = P::new(); p.x += 1.0;", vec![E0307]),
        ("let p = P::new(); let q: *const P = &p; q.grow();", vec![E0315]),
        ("let p = P::new(); let q = &p; q.x = 1.0;", vec![E0315]),
        ("let p = P::new(); (&p).x += 1.0;", vec![E0315]),
        ("let p = P::new(); let q = &p; let r = &q; r.x = 1.0;", vec![E0315]),
        ("P { x: 1.0 };", vec![E0314]),
        ("P { x: 1.0, x: 2.0, y: 0.0 };", vec![E0314]),
        ("P { x: 1.0, y: 1.0, z: 1.0 };", vec![E0311]),
        ("P::new().z;", vec![E0311]),
        ("P::nothing();", vec![E0311]),
        ("P::nothing;", vec![E0311]),
        ("P::new().sum;", vec![E0311]),
        ("P::new().x();", vec![E0311]),
        ("P::new().new();", vec![E0311]),
        ("P::new;", vec![E0300]),
        ("P::sum(&P::new());", vec![]),
        ("P::sum(P::new());", vec![E0300]),
        ("P::sum();", vec![E0301]),
        ("P::new().sum(1);", vec![E0301]),
        ("P::new().moved();", vec![E0301]),
        ("P::new().moved(1);", vec![E0300]),
        ("P::new().moved(1.0).moved(2.0).sum();", vec![]),
        ("i32::new();", vec![E0311]),
        ("let t = (1, 2.0, true); t.0 + 1; t.3;", vec![E0311]),
        ("(1, 2).x; (1, 2).00;", vec![E0311, E0311]),
        ("1.x; true.x();", vec![E0311, E0311]),
        ("let mut t = (1, (2, true)); t.1.0 = 3; t.1.1 = false; t = (4, (5, true));", vec![]),
        ("let t = (1, 2); t.0 = 1;", vec![E0307]),
        ("P::new().x = 1.0;", vec![E0100]),
        ("(1, 2).0 = 1;", vec![E0100]),
        ("P::new().grow();", vec![]),
        ("if P::new() == P { x: 1.0, y: 1.0 } { }", vec![E0100]),
        ("P::new() == P::new();", vec![E0305]),
        ("P { x: 1, y: 2.0 };", vec![E0300]),
        ("let x; x.y; x = P::new();", vec![E0304]),
        ("let p = &P::new(); let q = &P::new().x; let r = &(1, 2).0;", vec![E0316, E0316, E0316]),
        ("let r = (&1, 2);", vec![E0316]),
        ("nope.x; nope2.x(1); P::new().moved(nope3);", vec![E0200, E0200, E0200]),
        ("P::new() as P; P::new() as i32;", vec![E0306]),
    ] {
        assert_eq!(codes(&format!("{POINT} fn f() {{ {body} }}")), want, "{body}");
    }
    assert_eq!(codes("struct A { b: B } struct B { a: A }"), [E0312]);
    assert_eq!(codes("struct A { next: *A }"), []);
    assert_eq!(codes("impl i32 { fn f(self) { } }"), [E0211]);
}

#[test]
fn a_struct_that_contains_itself_is_reported_once() {
    for (source, want) in [
        ("struct A { a: A }", 1),
        ("struct A { left: A, right: A }", 1),
        ("struct A { a: (i32, (A,)) } fn f(a: A) -> A { a.a.1.0 }", 1),
        ("struct A { b: B } struct B { c: C } struct C { a: A }", 1),
        ("struct A { a: A } struct B { b: B }", 2),
        ("struct A { b: B, c: C } struct B { a: A } struct C { a: A }", 2),
        ("struct A { b: B, c: B } struct B { x: i32 } struct C { a: A, b: B }", 0),
        ("struct A { p: *(A, A) }", 0),
    ] {
        assert_eq!(codes(source), vec![E0312; want], "{source}");
    }
}

#[test]
fn types_that_are_too_large() {
    let doubled = |levels: usize| {
        let mut source = String::from("struct S0(u64);");
        (1..=levels).for_each(|n| source += &format!("struct S{n}(S{}, S{0});", n - 1));
        source
    };
    assert_eq!(codes(&doubled(27)), [], "1 GB");
    assert_eq!(codes(&doubled(28)), [E0312], "2 GB");
    assert_eq!(codes(&doubled(40)), [E0312], "only the smallest one is reported");
    let start = doubled(27);
    assert_eq!(codes(&format!("{start} fn f(a: (S27, S27)) {{ a; let b: (S27, S27) = a; }}")), [E0312]);
    assert_eq!(codes(&format!("{start} fn f(p: *S27) {{ let b = (*p, *p); let c = b; }}")), [E0312]);
    assert_eq!(codes(&format!("{start} fn f(p: *S27) {{ (*p, *p).0; }}")), [E0312]);
    let mut source = String::from("fn f() { let a0 = 1;");
    (1..=500).for_each(|n| source += &format!("let a{n} = (a{}, a{0});", n - 1));
    assert_eq!(codes(&(source + "}")), [E0312], "the size doesn't overflow");
}

#[test]
fn only_simple_types_go_to_c() {
    let source = "struct A { x: i32 } extern \"C\" { fn g(a: A, p: *A) -> (i32, i32); }";
    assert_eq!(codes(source), [E0318, E0318]);
    assert_eq!(codes("extern \"C\" { fn g(a: f32, b: bool, c: **const u8, d: ()) -> usize; fn h(); }"), []);
}

#[test]
fn types_of_members() {
    let source =
        "struct P { t: (i32, *Q), q: Q } struct Q { n: u8 } impl Q { fn next(self) -> *P { 0 as *P } }";
    for (value, want) in [
        ("p.t", "(i32, *Q)"),
        ("p.t.1.n", "u8"),
        ("p.t.1", "*Q"),
        ("p.q.next()", "*P"),
        ("p.q.next().q.next().t.0", "i32"),
        ("(&&p).q", "Q"),
        ("&p.q", "*Q"),
        ("&(*p).t.0", "*i32"),
        ("&c.q", "*const Q"),
        ("(p.q.n, 1, ())", "(u8, i32, ())"),
        ("(1,)", "(i32,)"),
        ("()", "()"),
        ("Q { n: 1 }", "Q"),
        ("P { t: (1, 0 as *Q), q: Q { n: 2 } }.t", "(i32, *Q)"),
    ] {
        assert_eq!(type_of(&format!("{source} fn f(p: *P, c: *const P) {{ let v = {value}; }}"), "v"), want);
    }
    assert_eq!(type_of("fn f(a: *u8) { let t: (*const u8, i64) = (a, 1); let n = t.1; }", "n"), "i64");
    assert_eq!(type_of("fn g(t: (u8, i64)) { } fn f() { let n = 1; g((n, 2)); }", "n"), "u8");
    assert_eq!(type_of("fn f() -> i32 { let t = (1, return 2); let n = 1; n }", "n"), "i32");
}

#[test]
fn member_help() {
    let p = format!("struct Point {{ width: i32, inner: P }} {POINT}");
    for (body, want) in [
        ("P::new().sum;", "call it with `sum()`"),
        ("P::new().x();", "it is a field: write it without parentheses"),
        ("P::new().new();", "it has no `self`: call it with `P::new()`"),
        ("P::new().sun();", "did you mean `sum`?"),
        ("P::mew();", "did you mean `new`?"),
        ("p.widht;", "did you mean `width`?"),
        ("Point { widht: 1, inner: P::new() };", "did you mean `width`?"),
        ("let q = P::new(); q.x = 1.0;", "declare it as `mut q`"),
        ("a.x = 1.0;", "copy it first: `let mut a = a;`"),
        ("a.grow();", "copy it first: `let mut a = a;`"),
        ("P::sum(a);", "take its address with `&a`"),
    ] {
        assert_eq!(help(&format!("{p} fn f(p: *Point, a: P) {{ {body} }}")), want, "{body}");
    }
    let method =
        |receiver: &str| format!("struct P {{ x: i32 }} impl P {{ fn f({receiver}) {{ self.x = 1; }} }}");
    assert_eq!(help(&method("*const self")), "write `*self`, which can change the value");
    let want = "write `*self` to change the value itself, or copy it first: `let mut copy = self;`";
    assert_eq!(help(&method("self")), want);
}

#[test]
fn broken_types_and_functions_cause_no_more_errors() {
    for (source, want) in [
        ("struct P { x: nope } fn f(p: P) { p.x + 1; p.x.y; P { x: 1 }; }", vec![E0202]),
        ("struct P { } impl P { fn f(self, a i32) { } } fn g(p: P) { p.f(); P::f(1); }", vec![E0100]),
        ("struct P { } impl P { fn f(self) { } fn f() { } } fn g(p: P) { p.f(1); P::f(); }", vec![E0201]),
        ("impl nope { fn f(self) -> Self { self.x; self.f(); Self::f(); self } }", vec![E0202]),
        ("struct P { } fn f() { P::i32::new(); }", vec![E0202]),
        ("struct i32; fn f() { let x: i32 = i32; }", vec![E0201]),
        ("fn f() { let x: (i32, +) = (1, 2); }", vec![E0100]),
        ("fn f() { (x, 1) as i32; }", vec![E0200]),
        ("fn f(p: *const [nope]) { p as *const [i32]; }", vec![E0202]),
        ("fn f() { (x, 1) + 1; }", vec![E0200]),
        ("fn f() { -(1, x); !(1, x); }", vec![E0200]),
        ("fn f() { (1, x) < (1, 2); }", vec![E0200]),
    ] {
        assert_eq!(codes(source), want, "{source}");
    }
}

#[test]
fn very_long_chains_of_structs() {
    let mut source = String::from("struct S0 { x: i32 }");
    (1..=30_000).for_each(|n| source += &format!("struct S{n} {{ s: S{} }}", n - 1));
    assert_eq!(codes(&source), []);
}

#[test]
fn a_tuple_in_the_second_branch_fits_the_first_one() {
    let source = |first: &str, second: &str| {
        format!(
            "fn f(c: bool, a: i32, b: i64) {{ let mut x = 1; let y = 2; let t = if c {{ {first} }} else {{ {second} }}; }}"
        )
    };
    assert_eq!(type_of(&source("(&y, 1)", "(&x, 2)"), "t"), "(*const i32, i32)");
    for (first, second, wrong, help) in [
        ("(&x, 1)", "(&y, 2)", "&y", "declare it as `mut y`"),
        ("(1, a)", "(2, b)", "b", "convert it with `b as i32`"),
        ("(1, b)", "(2, a)", "a", "convert it with `a as i64`"),
    ] {
        let source = source(first, second);
        let error = error(&source);
        assert_eq!(
            &source[error.primary.span.start as usize..error.primary.span.end as usize],
            wrong,
            "{source}"
        );
        assert_eq!(error.help.as_deref(), Some(help), "{source}");
        assert!(error.secondary[0].text.starts_with("this is `("), "{source}: {:?}", error.secondary);
    }
}

#[test]
fn array_and_text_errors() {
    for (source, want) in [
        ("fn g(s: *const [i32]) { } fn f() { let a = [1, 2, 3]; g(&a); g(&a[1..]); g(&[4, 5]); }", vec![]),
        ("fn g(s: *[i32]) { } fn f() { let a = [1, 2]; g(&a); }", vec![E0300]),
        ("fn f() { let a = [1, true]; }", vec![E0300]),
        ("fn f() { let a = []; }", vec![E0304]),
        ("fn f() { let a: [i32; 3] = [1, 2]; }", vec![E0300]),
        ("fn f() { let s = &[1, 2][0..1]; }", vec![E0316]),
        ("fn f(s: str) { s.len(); s.as_bytes()[0]; s == \"a\"; &s[1..]; }", vec![]),
        ("fn f(s: str) { s[0]; }", vec![E0305]),
        ("fn f() { 'a' as u32; 97u8 as char; }", vec![]),
        ("fn f() { 97u32 as char; }", vec![E0306]),
        ("fn f() -> i32 { panic!(\"no\") }", vec![]),
        ("fn f() { print!(\"a\"); }", vec![E0204]),
        ("fn f() { panic!(\"{}\", 1); }", vec![E0100]),
        ("fn f() { let a: [u8; 3000000000]; }", vec![E0312]),
    ] {
        assert_eq!(codes(source), want, "{source}");
    }
    assert_eq!(help("fn f(s: str) { s[0]; }"), "write `s.as_bytes()[0]` for a byte of the text");
}

#[test]
fn types_of_arrays_and_slices() {
    let given = "struct P { a: [i32; 2] } fn f(a: [u8; 3], s: *[u8], c: *const [u8], t: str, p: *[u8; 3], q: *const P, r: *u8, i: usize)";
    for (value, want) in [
        ("[1, 2, 3]", "[i32; 3]"),
        ("[1, i]", "[usize; 2]"),
        ("[return, 1.5]", "[f64; 2]"),
        ("[return; 2]", "[(); 2]"),
        ("[[0u8; 4]; 2]", "[[u8; 4]; 2]"),
        ("[r, &a[0] as *u8]", "[*u8; 2]"),
        ("[r, &a[0]]", "[*const u8; 2]"),
        ("[(1, 'a')]", "[(i32, char); 1]"),
        ("&a", "*const [u8; 3]"),
        ("a[i]", "u8"),
        ("p[i]", "u8"),
        ("s[i]", "u8"),
        ("&a[i]", "*const u8"),
        ("&p[i]", "*u8"),
        ("&s[i]", "*u8"),
        ("&c[i]", "*const u8"),
        ("&a[..]", "*const [u8]"),
        ("&p[1..]", "*[u8]"),
        ("&s[i..i]", "*[u8]"),
        ("&c[..2]", "*const [u8]"),
        ("&r[..2]", "*[u8]"),
        ("&t[1..]", "str"),
        ("&q.a[..]", "*const [i32]"),
        ("q.a[0]", "i32"),
        ("{ let mut m = a; &m[..] }", "*[u8]"),
        ("{ let mut m = a; &m[0] }", "*u8"),
        ("a.len()", "usize"),
        ("p.len()", "usize"),
        ("(&t).len()", "usize"),
        ("a.as_ptr()", "*const u8"),
        ("p.as_ptr()", "*u8"),
        ("s.as_ptr()", "*u8"),
        ("c.as_ptr()", "*const u8"),
        ("t.as_ptr()", "*const u8"),
        ("t.as_bytes()", "*const [u8]"),
        ("s.get_unchecked(i)", "*u8"),
        ("q.a.get_unchecked(1)", "*const i32"),
        ("s as *const [u8]", "*const [u8]"),
        ("c as *[u8]", "*[u8]"),
        ("p as *const [u8]", "*const [u8]"),
        ("p as *u8", "*u8"),
        ("\"a\"", "str"),
        ("c\"a\"", "*const u8"),
        ("'a' < 'b'", "bool"),
        ("97 as char", "char"),
        ("t != \"b\"", "bool"),
        ("if true { &a[..] } else { &p[..] }", "*const [u8]"),
    ] {
        assert_eq!(type_of(&format!("{given} {{ let x = {value}; }}"), "x"), want, "{value}");
    }
}

#[test]
fn pointers_to_arrays_become_slices() {
    for source in [
        "fn f() -> *const [u8] { let a = [1, 2]; let s: *const [u8] = &a; return s; }",
        "fn f(p: *[u8; 2]) -> *const [u8] { p }",
        "fn f(p: *[u8; 2], b: bool, s: *[u8]) -> *[u8] { if b { p } else { s } }",
        "struct S { s: *const [u8] } fn f(p: *[u8; 2]) { S { s: p }; let t: (*const [u8], str) = (p, \"\"); }",
        "fn f(p: *[u8; 2], s: *[u8]) { let a: [*const [u8]; 2] = [p, s]; }",
        "fn f(p: *[u8; 2]) { let mut s: *const [u8]; s = p; }",
        "fn g(s: *const [str]) { } fn f() { g(&[]); g(&[\"a\"; 3]); }",
        "fn f(s: *[u8]) { let a: [u8; 2] = [1, 2]; let b: [*const [u8]; 2] = [s, &a]; }",
        "fn f(s: *[u8], b: bool) -> *const [u8] { let a: [u8; 2] = [1, 2]; let c = if b { s } else { &a }; c }",
    ] {
        assert_eq!(codes(source), [], "{source}");
    }
    for source in [
        "fn f(p: *const [u8; 2]) -> *[u8] { p }",
        "fn f(p: *[u8; 2]) -> *[i8] { p }",
        "fn f(p: *[u8; 2]) -> *[*u8] { p }",
        "fn f(p: *const [u8]) -> *[u8; 2] { p }",
        "fn f(p: **[u8; 2]) -> **[u8] { p }",
        // The values of an array can't become `const` because another array has such values.
        "fn g(a: [*const [*i32]; 2]) { } fn f(s: *const [*i32], p: *const i32) { g([s, &[p]]); }",
        "fn g(a: [*const [*i32]; 2]) { } fn f(s: *const [*i32], p: *const i32) { g([s, &[p; 2]]); }",
        "fn f(s: *[u8]) -> [*[u8]; 2] { let a: [u8; 2] = [1, 2]; [s, &a] }",
    ] {
        assert_eq!(codes(source), [E0300], "{source}");
    }
}

/// As with `300 as u8`, only numbers that are written there take the new type.
#[test]
fn a_cast_does_not_change_the_values_of_an_array() {
    for value in ["&[1, 2]", "&[1; 2]", "&[]"] {
        assert_eq!(codes(&format!("fn g(s: *const [u8]) {{ }} fn f() {{ g({value} as *const [u8]); }}")), []);
    }
    for value in ["&[200 + 100]", "&[-1, 2]", "&a", "&[b]"] {
        let source = format!("fn f() {{ let b = 1; let a = [b, 2]; {value} as *const [u8]; }}");
        assert_eq!(codes(&source), [E0306], "{value}");
    }
}

#[test]
fn a_mistake_in_an_array_names_the_value_that_decided() {
    let error = error("fn f(a: *i32, b: *const i32) { [a, b, 1]; }");
    assert_eq!(error.secondary[0].text, "this is `*const i32`");
}

#[test]
fn array_help() {
    let given = "struct P { a: [i32; 2] } extern \"C\" { fn puts(t: *const u8); } fn g(s: *[i32]) { } fn b(s: *const [u8]) { }
        fn f(a: [i32; 3], s: *const [i32], t: str, q: *const P, r: *i32, i: i32, u: usize)";
    for (source, code, want) in [
        ("a[i]", E0300, "convert it with `i as usize`"),
        ("s[1.5]", E0300, ""),
        ("a[-1]", E0305, "`-` works on signed numbers"),
        ("i[0]", E0305, "`[]` works on arrays, slices and pointers"),
        ("t[u]", E0305, "write `t.as_bytes()[u]` for a byte of the text"),
        ("\"ab\"[u + 1]", E0305, "write `.as_bytes()[…]` for a byte of the text"),
        ("*s", E0305, "write `s[0]` for the first of its values"),
        ("&i[..]", E0305, "only arrays, slices, text and pointers have parts"),
        ("&r[1..]", E0305, "write where the slice ends, as in `&r[..3]`"),
        ("&a[i..]", E0300, "convert it with `i as usize`"),
        ("a[0] = 1", E0307, "copy it first: `let mut a = a;`"),
        ("s[0] = 1", E0315, "only a `*[i32]` can change what it points to"),
        ("q.a[0] += 1", E0315, "only a `*P` can change what it points to"),
        ("t.as_bytes()[0] = 1", E0315, "only a `*[u8]` can change what it points to"),
        ("[1, 2][0] = 1", E0100, "only variables and what pointers point to can change"),
        ("g(&a)", E0300, "copy it first: `let mut a = a;`"),
        ("g(&a[1..])", E0300, "copy it first: `let mut a = a;`"),
        ("g(a)", E0300, "copy it first: `let mut a = a;`, and take its address with `&a`"),
        ("g(s)", E0300, "convert it with `s as *[i32]`"),
        ("let p: *const i32 = s", E0300, "write `s.as_ptr()` for a pointer to its first value"),
        ("let p: *i32 = s", E0300, "write `s.as_ptr() as *i32` for a pointer to its first value"),
        ("let p: *u8 = \"a\"", E0300, ""),
        ("puts(\"a\\0b\")", E0300, "C would take the zero in it for the end of the text"),
        ("g(r)", E0300, "write how many values it has, as in `&r[..3]`"),
        ("puts(\"a\")", E0300, "write `c\"a\"` for text that C can read"),
        ("puts(t)", E0300, "C needs a zero byte at the end of a text, which a `str` doesn't have"),
        ("b(t)", E0300, "write `t.as_bytes()` for its bytes"),
        ("let c: char = \"a\"", E0300, "write `'a'` for a character"),
        ("let c: u8 = 'a'", E0300, "convert it with `as u8`"),
        ("let c: char = 5u8", E0300, "convert it with `as char`"),
        ("let p: *const i32 = s", E0300, "write `s.as_ptr()` for a pointer to its first value"),
        ("u as char", E0306, "only a `u8` can become a `char`, so convert it to that first"),
        ("t as *const u8", E0306, "write `as_ptr()` instead"),
        ("s as *const [u8]", E0306, ""),
        (
            "s == s",
            E0305,
            "`==` works on numbers, characters, text, pointers, `bool`, and enums without fields",
        ),
        ("t < t", E0305, "`<` works on numbers, characters and pointers"),
        ("s.len", E0311, "call it with `len()`"),
        ("a.lenn()", E0311, "did you mean `len`?"),
        ("t.get_unchecked(0)", E0311, "it has `len()`, `as_ptr()` and `as_bytes()`"),
        ("s.len(1)", E0301, ""),
        ("s.get_unchecked()", E0301, ""),
        ("s.get_unchecked(i)", E0300, "convert it with `i as usize`"),
        ("[]", E0304, "give it a type, as in `let a: [i32; 0] = [];`"),
        (
            "let p = [1, 2].as_ptr()",
            E0316,
            "store the value in a variable first, and take the address of that",
        ),
        (
            "let p = (&[1, 2][..]).get_unchecked(0)",
            E0316,
            "store the value in a variable first, and take the address of that",
        ),
        ("let p = [&5, &6]", E0316, "store the value in a variable first, and take the address of that"),
    ] {
        let source = format!("{given} {{ {source}; }}");
        // `[&5, &6]` has two mistakes.
        let error = checked(&source).errors.remove(0);
        assert_eq!((error.code, error.help.as_deref().unwrap_or_default()), (code, want), "{source}");
        if !source.contains("&6") {
            assert_eq!(codes(&source), [code], "{source}");
        }
    }
}

#[test]
fn text_and_arrays_do_not_go_to_c() {
    for (ty, want) in [
        ("str", "take a `*const u8`, and pass a text such as `c\"abc\"`"),
        ("*const [u8]", "take a pointer and the number of values"),
        ("[u8; 2]", "take a pointer to the first value"),
        ("char", "use numbers, `bool` or pointers"),
    ] {
        let error = error(&format!("extern \"C\" {{ fn f(a: {ty}); }}"));
        assert_eq!((error.code, error.help.as_deref()), (E0318, Some(want)), "{ty}");
    }
}

#[test]
fn broken_arrays_cause_no_more_errors() {
    for (source, code) in [
        ("fn f(a: [i32; 2]) { a[1..2].foo(); }", E0100),
        ("fn f(a: [i32; 2]) { let x: str = a[1..2]; }", E0100),
        ("fn f(a: [i32; 2], n: usize) { let b = [0; n]; b.len() + b[0]; }", E0310),
        ("fn f(a: [i32; true]) { a.foo; a[0] == \"\"; } fn g() { f(1); }", E0300),
        ("fn f() { let a = [x, 1, true]; let b: str = a; }", E0200),
        ("fn f() { let a = 'ab'; a.foo(); }", E0004),
        ("fn f() { let a = []; a.len(); a[0].x; }", E0304),
        ("fn f() { panic!(1).x; }", E0100),
        ("fn f() { let b: str = (x, 1); }", E0200),
        ("fn f() { let b: str = &(1, [x]); }", E0200),
    ] {
        assert_eq!(codes(source), [code], "{source}");
    }
}

#[test]
fn types_that_contain_large_arrays() {
    assert_eq!(codes("fn f() { let a: [u8; 2147483647]; let b: [[u8; 0]; 9000000000000000000]; }"), []);
    assert_eq!(codes("fn f() { let a: [[u8; 65536]; 32768]; }"), [E0312]);
    assert_eq!(codes("struct S { a: [u64; 268435456] } fn f(s: *S) { s.a.len(); }"), [E0312]);
    assert_eq!(codes("fn f() { [[0; 4294967296]; 4294967296]; }"), [E0312]);
    assert_eq!(codes("fn f(p: *u8) -> *const [u8] { p as *const [u8; 3000000000] }"), [E0312]);
}

const V: &str = "enum V { Null, Number(f64), Pair { a: i32, b: i32 } }";

#[test]
fn binding_follows_what_is_matched() {
    for (ty, pattern, want) in [
        ("V", "V::Number(n)", "f64"),
        ("*V", "V::Number(n)", "*f64"),
        ("*const V", "V::Number(n)", "*const f64"),
        ("*const *V", "V::Number(n)", "*f64"),
        ("* *const V", "V::Number(n)", "*const f64"),
        ("*V", "V::Number(&n)", "f64"),
        ("*V", "V::Number(&mut n)", "f64"),
        ("*V", "&V::Number(n)", "f64"),
        ("*V", "n", "*V"),
        ("*V", "mut n", "*V"),
        ("*V", "&n", "V"),
        ("V", "V::Pair { a: 1, b: n }", "i32"),
        ("*V", "V::Pair { b: n, .. }", "*i32"),
        ("*W", "W(n)", "**i32"),
        ("*W", "W(&n)", "*i32"),
        ("W", "W(&n)", "i32"),
        ("W", "W(n)", "*i32"),
        ("(V, *const V)", "(_, V::Number(n))", "*const f64"),
        ("*(V, V)", "(V::Number(n), _) | (_, V::Number(n))", "*f64"),
        ("*const (i32, (str, u8))", "(-1..=5, (\"a\", n))", "*const u8"),
    ] {
        let source = format!(
            "{V} struct W(*i32); fn f(v: {ty}) {{ match v {{ {pattern} if true => {{ }} _ => {{ }} }} }}"
        );
        assert_eq!(type_of(&source, "n"), want, "{source}");
    }
    let source = |ty: &str, pattern: &str| {
        format!("{V} fn f(v: {ty}) {{ match v {{ V::Number({pattern}) => {{ n; }} _ => {{ }} }} }}")
    };
    let error = error(&source("*V", "mut n"));
    assert_eq!(error.code, E0300);
    assert_eq!(error.help.as_deref(), Some("write `&mut n` to copy the value, or `n` for a pointer to it"));
}

#[test]
fn patterns_decide_types() {
    assert_eq!(
        type_of(&format!("{V} fn f() {{ let x; match x {{ V::Null => 1, _ => 2 }}; x = V::Null; }}"), "x"),
        "V"
    );
    assert_eq!(type_of("fn f() { let x = 1; match x { 1u8 => 1, _ => 2 }; }", "x"), "u8");
    assert_eq!(type_of("fn f(a: u8) { let (x, y) = (1, 2.5); a + x; }", "x"), "u8");
    assert_eq!(type_of("fn f() { let (x, y): (i64, f32) = (1, 2.5); }", "y"), "f32");
    assert_eq!(type_of("fn f() { let (x, y) = return; }", "y"), "()");
    assert_eq!(type_of("fn f(a: (i32, (bool, u8))) { let (_, (_, x)) = a; }", "x"), "u8");
}

/// The codes of `fn f(v: V) -> i32 { match v { … } }`.
fn match_codes(arms: &str) -> Vec<Code> {
    codes(&format!("{V} fn f(v: V) -> i32 {{ match v {{ {arms} }} }}"))
}

#[test]
fn coverage() {
    for (arms, want) in [
        ("V::Null => 1, V::Number(_) => 2, V::Pair { .. } => 3", vec![]),
        ("V::Null => 1, V::Number(_) => 2", vec![E0313]),
        ("V::Null => 1, V::Pair { a: 0, .. } => 2, V::Number(_) => 3", vec![E0313]),
        ("V::Null if true => 1, _ => 2", vec![]),
        ("V::Null if true => 1, V::Number(_) | V::Pair { .. } => 2", vec![E0313]),
        ("_ => 1, V::Null => 2", vec![W0001]),
        ("Null => 1", vec![E0320]),
        ("V::Number(a) | V::Null => 1, _ => 2", vec![E0321]),
        ("V::Nothing => 1, _ => 2", vec![E0311]),
        ("V::Number => 1, _ => 2", vec![E0314]),
        ("V::Number(a, b) => 1, _ => 2", vec![E0301]),
    ] {
        assert_eq!(match_codes(arms), want, "{arms}");
    }
    assert_eq!(codes("fn f(n: u8) -> i32 { match n { 0..=99 => 1, 100..=255 => 2 } }"), []);
    assert_eq!(codes("fn f(n: i8) -> i32 { match n { -128..=0 => 1, 2..=127 => 2 } }"), [E0313]);
    assert_eq!(codes("fn f(n: u64) -> i32 { match n { 0 => 1, 1..=18446744073709551615 => 2 } }"), []);
    assert_eq!(codes(&format!("{V} fn f(v: V) {{ let V::Number(n) = v; }}")), [E0313]);
}

#[test]
fn a_missing_value_is_named() {
    let missing = |ty: &str, arms: &str| {
        let items = "enum E { A, B } struct P { x: i32, e: E } struct T(bool, bool); enum One { Only(E) }
            enum Odd { A, B { }, C() }";
        let error = error(&format!("{V} {items} fn f(v: {ty}) {{ match v {{ {arms} }} }}"));
        assert_eq!(error.code, E0313, "{ty}: {arms}");
        error.message.strip_suffix(" is not covered").unwrap().trim_matches('`').to_string()
    };
    for (ty, arms, want) in [
        ("V", "V::Null => { } V::Number(_) => { }", "V::Pair { .. }"),
        ("V", "V::Null => { } V::Pair { .. } => { }", "V::Number(_)"),
        (
            "V",
            "V::Null => { } V::Pair { a: 0, .. } => { } V::Number(_) => { }",
            "V::Pair { a: -2147483648..=-1, .. }",
        ),
        ("V", "", "_"),
        ("i32", "", "_"),
        ("*const V", "V::Number(_) => { }", "V::Null"),
        ("i8", "-128..=0 => { } 2..=127 => { }", "1"),
        ("u8", "0..=9 => { } 5..=100 => { } 200..=255 => { }", "101..=199"),
        ("bool", "true => { }", "false"),
        ("char", "'\\0'..='a' => { } 'c'..='\\u{10ffff}' => { }", "'b'"),
        ("char", "'\\0'..='a' => { }", "'b'..='\\u{d7ff}'"),
        ("char", "'\\0'..='\\u{d7ff}' => { }", "'\\u{e000}'..='\\u{10ffff}'"),
        ("str", "\"a\" => { }", "_"),
        ("f64", "1.0 => { }", "_"),
        ("(f64, bool)", "(0.0, true) => { } (_, false) => { }", "(_, true)"),
        ("(f64, bool)", "(1.5, true) => { } (0.0, _) => { } (_, true) => { }", "(1.5, false)"),
        ("(bool, bool)", "(true, _) => { } (_, true) => { }", "(false, false)"),
        ("(bool, bool)", "(true, _) | (_, false) => { }", "(false, true)"),
        (
            "(P, bool)",
            "(P { x: 1, .. } | P { e: E::A, .. }, _) => { }",
            "(P { x: -2147483648..=0, e: E::B }, _)",
        ),
        ("(E, E)", "(E::A, _) => { } (E::B, E::B) => { }", "(E::B, E::A)"),
        ("P", "P { x: 1, .. } => { } P { e: E::A, .. } => { }", "P { x: -2147483648..=0, e: E::B }"),
        ("P", "P { e: E::A, .. } => { }", "P { e: E::B, .. }"),
        ("T", "T(true, _) => { }", "T(false, _)"),
        ("One", "One::Only(E::A) => { }", "One::Only(E::B)"),
        ("(P, i32)", "(P { x: 1, .. }, _) => { }", "(P { x: -2147483648..=0, .. }, _)"),
        ("*(E, *E)", "(_, E::B) => { }", "(_, E::A)"),
        ("Odd", "", "_"),
        ("Odd", "Odd::A => { }", "Odd::B { }"),
        ("Odd", "Odd::A => { } Odd::B { } => { }", "Odd::C()"),
        ("(i32,)", "(1,) => { } (2..=2147483647,) => { }", "(-2147483648..=0,)"),
    ] {
        assert_eq!(missing(ty, arms), want, "{ty}: {arms}");
    }
}

#[test]
fn a_long_missing_value_is_cut() {
    let missing = |ty: &str, pattern: &str| {
        let fields: String = (0..60).map(|index| format!("field_{index}: bool, ")).collect();
        let source =
            format!("struct Many {{ {fields} }} fn f(v: {ty}) {{ match v {{ {pattern} => {{ }} }} }}");
        error(&source).message
    };
    let (types, values) = (["bool"; 60].join(", "), ["true"; 60].join(", "));
    let message = missing(&format!("({types})"), &format!("({values})"));
    assert_eq!(message.matches('…').count(), 1, "{message}");
    assert!(message.contains("_, …)`"), "{message}");
    let fields: String = (0..60).map(|index| format!("field_{index}: true | false, ")).collect();
    let fields = fields.replace("field_59: true | false", "field_59: true");
    let message = missing("Many", &format!("Many {{ {fields} }}"));
    assert_eq!(message.matches('…').count(), 1, "{message}");
    assert!(message.contains(", … }`"), "{message}");
}

#[test]
fn covered_matches() {
    for (ty, arms) in [
        ("char", "'\\0'..='\\u{d7ff}' => 1, '\\u{e000}'..='\\u{10ffff}' => 2"),
        ("bool", "true => 1, false => 2"),
        ("(bool, bool)", "(true, _) => 1, (_, true) => 2, (false, false) => 3"),
        ("(bool, bool)", "(true, true) | (false, false) => 1, (true, false) | (false, true) => 2"),
        ("((bool, bool), bool)", "((true, _) | (_, true), _) => 1, ((false, false), _) => 2"),
        ("Empty", ""),
        ("*Empty", ""),
        ("isize", "-9223372036854775808..=-1 => 1, 0..=9223372036854775807 => 2"),
        ("()", "() => 1"),
        ("str", "\"a\" | \"b\" => 1, _ => 2"),
        ("f64", "0.0 => 1, -1.5 => 2, n => 3"),
        ("P", "P { x: 0, .. } => 1, P { x, .. } => x"),
        ("P", "P { .. } => 1"),
        ("One", "One::Only(n) => n"),
    ] {
        let source = format!(
            "enum Empty {{ }} enum One {{ Only(i32) }} struct P {{ x: i32 }} fn f(v: {ty}) -> i32 {{ match v {{ {arms} }} }}"
        );
        assert_eq!(codes(&source), [], "{source}");
    }
    let lets = "let (a, b) = (1, 2); let P { x } = P { x: 1 }; let One::Only(n) = One::Only(1); let _ = 1; let &c = &a;";
    assert_eq!(codes(&format!("enum One {{ Only(i32) }} struct P {{ x: i32 }} fn f() {{ {lets} }}")), []);
}

#[test]
fn patterns_that_are_never_reached() {
    /// Where the warnings are, as the text they point at.
    fn never_reached(ty: &str, arms: &str) -> Vec<String> {
        let source = format!("{V} fn f(v: {ty}) {{ match v {{ {arms} }} }}");
        let errors = checked(&source).errors;
        assert!(errors.iter().all(|error| error.code == W0001), "{source}: {errors:?}");
        let text = |error: &Diagnostic| {
            let span = error.primary.span;
            source[span.start as usize..span.end as usize].to_string()
        };
        errors.iter().map(text).collect()
    }
    for (ty, arms, want) in [
        ("V", "_ => { } V::Null => { } V::Number(_) => { }", vec!["V::Null", "V::Number(_)"]),
        ("V", "V::Null | V::Null => { } _ => { }", vec!["V::Null"]),
        ("V", "V::Null => { } V::Null | V::Number(_) => { } _ => { }", vec!["V::Null"]),
        ("V", "V::Null => { } V::Null | V::Null => { } _ => { }", vec!["V::Null | V::Null"]),
        ("V", "V::Pair { a: 1 | 2, .. } => { } V::Pair { a: 2 | 3, .. } => { } _ => { }", vec!["2"]),
        ("i32", "0..=9 => { } 5 => { } 3..=10 => { } _ => { }", vec!["5"]),
        ("i32", "1 if true => { } 1 => { } 1 => { } _ => { }", vec!["1"]),
        ("i32", "5..=1 => { } _ => { }", vec!["5..=1"]),
        ("f64", "0.0 => { } -0.0 => { } _ => { }", vec!["-0.0"]),
        ("str", "\"a\" => { } \"b\" => { } \"a\" => { } _ => { }", vec!["\"a\""]),
        ("bool", "true => { } false => { } _ => { }", vec!["_"]),
        (
            "(bool, bool)",
            "(true, _) => { } (_, true) => { } (true, true) => { } _ => { }",
            vec!["(true, true)"],
        ),
    ] {
        assert_eq!(never_reached(ty, arms), want, "{ty}: {arms}");
    }
    assert_eq!(codes("fn f(v: i32) { if let x = v { } while let x = v { } if let 1 = v { } else { } }"), []);
    for arms in ["5..=1 => { }", "5..=1 | 9..=2 => { }"] {
        let warning = error(&format!("fn f(v: i32) {{ match v {{ {arms} _ => {{ }} }} }}"));
        let mut labels = warning.secondary.iter().chain([&warning.primary]);
        assert!(labels.any(|label| label.text == "no value is in this range"), "{arms}: {warning:?}");
    }
}

#[test]
fn a_mistake_in_a_pattern_is_one_error() {
    let source =
        |body: &str| format!("{V} struct W(*i32); fn f(v: V, p: *V, n: i32, x: f64, b: bool) {{ {body} }}");
    for (body, want) in [
        ("match n { true => { } }", E0300),
        ("match n { 1.5 => { } }", E0300),
        ("match x { 1 => { } }", E0300),
        ("match n { \"a\" => { } }", E0300),
        ("match n { (a, b) => { } }", E0300),
        ("match n { V::Null => { } }", E0300),
        ("match v { W(a) => { a; } }", E0300),
        ("match (n, x) { (a, b, c) => { } }", E0300),
        ("match n { &a => { } }", E0300),
        ("match n { 1u8 => { } }", E0300),
        ("match x { 1.0..=2.0 => { } }", E0300),
        ("match b { false..=true => { } }", E0300),
        ("match n { 'a'..=5 => { } }", E0300),
        ("match n { 9999999999 => { } _ => { } }", E0308),
        ("match n { 1 => { } 1..=9999999999 => { } }", E0308),
        ("let a = 1u8; match a { -1 => { } _ => { } }", E0305),
        ("match (n, x) { (a, _) | (_, a) => { } }", E0300),
        ("match p { Null => { } }", E0320),
        ("let Null = v;", E0320),
        ("let x; match x { &a => { } } x = p;", E0304),
        ("match n { 1 => 1, _ => { } }", E0300),
        ("let a: i32 = match n { 1 => 1, _ => 1.5 };", E0300),
        ("let a: i32 = match n { 1 => 1, _ => { } };", E0300),
        ("match n { a if a => { } _ => { } }", E0300),
        ("let a: i32 = if let 1 = n { 1 };", E0300),
        ("if let 1 = n { 1 }", E0300),
        ("match v { V::Number(1) => { } _ => { } }", E0300),
        ("let (a, b): (i32, i32) = (1, 2.5);", E0300),
        ("let (a, b): (i32, i32, i32) = (1, 2, 3);", E0300),
    ] {
        assert_eq!(codes(&source(body)), [want], "{body}");
    }
    let help = |body: &str| help(&source(body));
    assert_eq!(help("match x { 1 => { } }"), "write `1.0`");
    assert_eq!(help("let Null = v;"), "write `V::Null`");
    assert_eq!(help("match n { &a => { } }"), "leave out the `&`");
}

#[test]
fn variants_without_their_enum() {
    let source =
        |arms: &str| format!("enum Color {{ Red, Green }} fn f(c: Color) {{ match c {{ {arms} }} }}");
    assert_eq!(codes(&source("Red | Green => { }")), [E0320, E0320]);
    assert_eq!(codes(&source("Red => { } Green => { }")), [E0320, E0320]);
    assert_eq!(codes(&source("Red | Color::Green => { Red; }")), [E0320]);
    assert_eq!(help(&source("Color::Red | Green => { }")), "write `Color::Green`");
    let source = "enum E { A } fn f(p: (E, E)) { match p { (A, E::A) | (E::A, A) => { } _ => { } } }";
    let starts: Vec<_> = checked(source).errors.iter().map(|error| error.primary.span.start).collect();
    assert_eq!(starts, [42, 60], "each points at its own name");
}

#[test]
fn patterns_for_unknown_values_cause_no_more_errors() {
    let items = format!("{V} struct P {{ a: i32 }} struct S {{ x: Bad }}");
    for (body, want) in [
        ("match (bad, 1) { (V::Null, 1) => { } }", vec![E0200, E0202]),
        ("match (1, bad) { (1, 1) => { } }", vec![E0200, E0202]),
        ("match s { S { x: V::Null } => { } }", vec![E0202]),
        ("match s { S { x: P { a: 1 } } => { } }", vec![E0202]),
        ("match s { S { x: (1, _) } => { } }", vec![E0202]),
        ("match s { S { x: true } => { } S { x: 'a' } => { } S { x: 1 } => { } }", vec![E0202]),
        ("match s { S { x: \"a\" } => { } S { x: 1.5 } => { } S { x: &1 } => { } }", vec![E0202]),
        ("let S { x: V::Number(n) } = s; n + 1.0;", vec![E0202]),
        ("match &s { S { x } => { x * 2; *x * 2; } }", vec![E0202]),
    ] {
        let mut found = codes(&format!("{items} fn f(s: S) {{ {body} }}"));
        found.sort();
        assert_eq!(found, want, "{body}");
    }
}

#[test]
fn a_match_has_the_type_of_its_arms() {
    assert_eq!(
        type_of(&format!("{V} fn f(v: V) {{ let x = match v {{ V::Number(n) => n, _ => 1.0 }}; }}"), "x"),
        "f64"
    );
    assert_eq!(type_of("fn f(n: i32) { let x = match n { 1 => return, 2 => 5, _ => 1u8 }; }", "x"), "u8");
    assert_eq!(type_of("fn f(n: i32) { let x = if let 1 = n { 1u8 } else { 2 }; }", "x"), "u8");
    assert_eq!(
        type_of("fn f(p: *i32, q: *const i32) { let x = match 1 { 1 => p, _ => q }; }", "x"),
        "*const i32"
    );
    for body in [
        "match n { 1 => return 1, _ => return 2 }",
        "match n { 1 => return 1, _ => return 2 } 1 + true",
        "match n { 1 => 1, _ => panic!(\"no\") }",
        "match return 1 { 1 => 1, _ => 2 }",
        "if let 1 = n { return 1; } else { return 2; }",
        "enum_without_values(n)",
    ] {
        let items = "enum Empty { } fn empty(n: i32) -> Empty { panic!(\"no\") }
            fn enum_without_values(n: i32) -> i32 { match empty(n) { } }";
        let want = if body.contains("true") { vec![E0300] } else { vec![] };
        assert_eq!(codes(&format!("{items} fn f(n: i32) -> i32 {{ {body} }}")), want, "{body}");
    }
    let temporary = "fn f(n: i32) { let x = match n { 1 => &n, _ => &(n + 1) }; }";
    assert_eq!(codes(temporary), [E0316], "the arms are looked at");
}

#[test]
fn members_of_enums() {
    let source = |body: &str| {
        format!(
            "{V} impl V {{ fn new() -> Self {{ Self::Null }} fn is_null(*const self) -> bool {{ true }} }}
            fn f(v: V, p: *V) {{ {body} }}"
        )
    };
    assert_eq!(codes(&source("V::new().is_null(); p.is_null(); V::Pair { a: 1, b: 2 };")), []);
    for (body, want, help_text) in [
        ("v.a;", E0311, "a `match` gives the fields of a variant"),
        ("V::Nul;", E0311, "did you mean `V::Null`?"),
        ("V::nev();", E0311, "did you mean `V::new`?"),
        ("v.is_nul();", E0311, "did you mean `is_null`?"),
        ("V::Number(1);", E0300, "write `1.0`"),
        ("V::Pair { a: 1, b: 2.0 };", E0300, ""),
        ("v == v;", E0305, "use a `match`, because it has variants with fields"),
    ] {
        let error = error(&source(body));
        assert_eq!((error.code, error.help.as_deref().unwrap_or_default()), (want, help_text), "{body}");
    }
    let error = error(&source("V::nothing_like_it();"));
    assert_eq!(error.message, "`V` has no variant or function `nothing_like_it`");
}

#[test]
fn enums_that_contain_themselves() {
    assert_eq!(codes("enum L { End, Node(i32, *L) }"), []);
    assert_eq!(codes("enum L { End, Node(i32, L) }"), [E0312]);
    let error = error("enum L { End, Node { rest: (i32, L) } }");
    assert_eq!(error.message, "the enum `L` contains itself, so it would never end");
    assert_eq!(codes("enum L { End, Node(S) } struct S { l: L }"), [E0312]);
}

#[test]
fn a_nullable_pointer_can_go_to_c() {
    let items = "enum Maybe { None, Some(*i32) } enum Text { None, Some(str) } enum E { A, B }
        struct H(*i32); enum Handle { None, Some(H) } enum Const { Some(*const u8), None }";
    let c = |ty: &str| codes(&format!("{items} extern \"C\" {{ fn f(p: {ty}) -> {ty}; }}"));
    assert_eq!(c("Maybe"), []);
    assert_eq!(c("Const"), []);
    for ty in ["Text", "E", "Handle", "(Maybe,)"] {
        assert_eq!(c(ty), [E0318, E0318], "{ty}");
    }
}

/// The time it takes to check a program, which must have these errors.
fn time_to_check(source: &str, want: &[Code]) -> std::time::Duration {
    let start = std::time::Instant::now();
    assert_eq!(codes(source), want);
    start.elapsed()
}

#[test]
fn large_matches_stay_fast() {
    let arms: String = (0..1000).map(|n| format!("{n} => {n}, ")).collect();
    let numbers = format!("fn f(n: i32) -> i32 {{ match n {{ {arms} _ => 0 }} }}");
    // For each column from the last to the first, one row for each variant. The first column decides nothing.
    let rows = (0..48).map(|row| {
        let part = |column| if column == 7 - row / 6 { format!("E::V{}", row % 6) } else { "_".into() };
        format!("({}) => {row}, ", (0..8).map(part).collect::<Vec<_>>().join(", "))
    });
    let enums = format!(
        "enum E {{ V0, V1, V2, V3, V4, V5 }} fn f(v: (E, E, E, E, E, E, E, E)) -> i32 {{ match v {{ {} }} }}",
        rows.collect::<String>()
    );
    let ranges: String = (0..1000).map(|n| format!("{}..={} => {n}, ", n * 10, n * 10 + 15)).collect();
    let ranges = format!("fn f(n: i32) -> i32 {{ match n {{ {ranges} _ => 0 }} }}");
    // One arm with many alternatives in many columns.
    let (columns, alternatives) = (2_000, (0..5_000).map(|n| n.to_string()).collect::<Vec<_>>().join(" | "));
    let wide = format!(
        "fn f(v: ({})) -> i32 {{ match v {{ ({alternatives}, {}) => 1, _ => 0 }} }}",
        "i32, ".repeat(columns),
        "1, ".repeat(columns - 1)
    );
    let never_reached = vec![W0001; 42];
    for (source, want) in [(numbers, &[][..]), (enums, &never_reached), (ranges, &[]), (wide, &[])] {
        // Other tests run at the same time, so the best of a few tries counts.
        let time = (0..5).map(|_| time_to_check(&source, want)).min().unwrap();
        assert!(time.as_millis() < 100, "took {time:?}");
    }
}

/// Each value of the first part leaves all arms that only test the second one.
#[test]
fn arms_that_test_different_parts_stay_fast() {
    let arms: String = (0..3000).map(|n| format!("({n}, _) => 1, (_, {n}) => 2, ")).collect();
    let source = format!("fn f(v: (i32, i32)) -> i32 {{ match v {{ {arms} _ => 0 }} }}");
    let time = (0..3).map(|_| time_to_check(&source, &[])).min().unwrap();
    assert!(time.as_millis() < 1000, "took {time:?}");
}

/// The type of the matched value is one level deeper than that of every expression and variable.
#[test]
fn a_pattern_with_a_type_that_is_too_deep() {
    let found: Vec<_> = (MAX_TYPE_DEPTH - 3..=MAX_TYPE_DEPTH)
        .map(|depth| {
            let ty = "*".repeat(depth as usize) + "i32";
            codes(&format!("fn f(a: {ty}) {{ match (return) {{ (x,) => {{ let mut y = a; y = x; }} }} }}"))
        })
        .collect();
    assert_eq!(found, [vec![], vec![], vec![E0105], vec![E0105]]);
}

/// Every alternative may fit every value, and each says where the variable gets its value.
#[test]
fn addresses_that_many_alternatives_keep_stay_fast() {
    let count = 2000;
    let patterns: String = (0..count).map(|n| format!("({n}, x) | ")).collect();
    let source = |last: &str| {
        let arms: String = (0..count).map(|n| format!("{n} => ({n}, &a), ")).collect();
        format!("fn f(n: i32) {{ let a = 1; let ({patterns} (_, x)) = match n {{ {arms} _ => {last} }}; }}")
    };
    for (source, want) in [(source("(0, &a)"), &[][..]), (source("(0, &1)"), &[E0316])] {
        let time = (0..3).map(|_| time_to_check(&source, want)).min().unwrap();
        assert!(time.as_millis() < 1000, "took {time:?}");
    }
}

/// Each row tests three parts that have nothing to do with each other. Nobody knows a fast way to find out whether
/// such rows cover everything.
#[test]
fn a_match_that_is_too_complicated_is_reported() {
    let (columns, mut random) = (60, 1_u32);
    let mut next = |end: u32| {
        random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (random >> 16) % end
    };
    let mut row = || {
        let mut parts = vec!["_"; columns];
        for _ in 0..3 {
            parts[next(columns as u32) as usize] = ["true", "false"][next(2) as usize];
        }
        format!("({}) => 1, ", parts.join(", "))
    };
    let rows: String = (0..400).map(|_| row()).collect();
    let ty = vec!["bool"; columns].join(", ");
    let source = |rest: &str| format!("fn f(v: ({ty})) -> i32 {{ match v {{ {rows} {rest} }} }}");
    let error = error(&source(""));
    assert_eq!((error.code, &error.message[..]), (E0313, "this `match` is too complicated to check"));
    assert_eq!(error.help.as_deref(), Some("add an arm with `_` at the end"));
    assert_eq!(codes(&source("_ => 2")), []);
}
