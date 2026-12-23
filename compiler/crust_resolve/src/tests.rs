use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{Id, Interner, SourceMap};
use crust_syntax::ast::{Block, Expr, ExprKind, File, Item, Stmt};
use crust_syntax::{lex, parse};

use crate::{Resolution, Resolutions, resolve};

struct Resolved {
    file: File,
    resolutions: Resolutions,
    errors: Vec<Diagnostic>,
}

fn resolved(source: &str) -> Resolved {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let id = sources.add("test.crust".into(), source.into());
    let tokens = lex(id, &sources, &mut names, &mut out);
    let file = parse(&tokens, &names, &mut out);
    let resolutions = resolve(&file, &names, &mut out);
    Resolved { file, resolutions, errors: out.into_sorted() }
}

fn codes(source: &str) -> Vec<Code> {
    resolved(source).errors.iter().map(|error| error.code).collect()
}

fn help(source: &str) -> Option<String> {
    let errors = resolved(source).errors;
    assert_eq!(errors.len(), 1, "{source}: {errors:?}");
    errors[0].help.clone()
}

/// The body of the first function.
fn body(file: &File) -> &Block {
    match &file.items[0] {
        Item::Fn(function) => function.body.as_ref().unwrap(),
        _ => panic!("the first item isn't a function"),
    }
}

#[test]
fn functions_can_be_used_before_they_are_defined() {
    assert_eq!(codes("fn a() { b() } fn b() { }"), []);
    assert_eq!(codes("fn a() { b() } extern \"C\" { fn b(); }"), []);
}

#[test]
fn a_later_let_shadows_an_earlier_one_after_its_own_value() {
    let resolved = resolved("fn f() { let x = 1; let x = x; x }");
    assert_eq!(resolved.errors.len(), 0);
    let body = body(&resolved.file);
    let [Stmt::Let { id: first, .. }, Stmt::Let { id: second, init: Some(value), .. }] = &body.stmts[..]
    else {
        panic!("expected two variables");
    };
    let refers_to = |expr: &Expr| resolved.resolutions.names[&expr.id];
    assert_eq!(refers_to(value), Resolution::Local(*first));
    assert_eq!(refers_to(body.tail.as_ref().unwrap()), Resolution::Local(*second));
}

#[test]
fn block_scopes_end() {
    assert_eq!(codes("fn f() { { let a = 1; } a; }"), [E0200]);
    assert_eq!(codes("fn f(a: bool) { if a { let b = 1; } else { b; } }"), [E0200]);
    assert_eq!(codes("fn f() { let a = 1; { let a = 2; } a; }"), []);
    assert_eq!(codes("fn f(a: i32) { } fn g() { a; }"), [E0200]);
}

#[test]
fn a_name_is_visible_only_after_its_let() {
    assert_eq!(codes("fn f() { let a = a; }"), [E0200]);
}

#[test]
fn the_same_unknown_name_is_reported_once_per_function() {
    assert_eq!(codes("fn f() { nope; nope; 1 + nope; }"), [E0200]);
    assert_eq!(codes("fn f() { nope; } fn g() { nope; }"), [E0200, E0200]);
}

#[test]
fn suggests_a_close_name() {
    assert_eq!(help("fn f(total: i32) { totl; }").as_deref(), Some("did you mean `total`?"));
    assert_eq!(help("fn print_all() { print_al(); }").as_deref(), Some("did you mean `print_all`?"));
    assert_eq!(help("fn f(bat: i32, cat: i32) { rat; }").as_deref(), Some("did you mean `bat`?"));
    assert_eq!(help("fn f(total: i32) { banana; }"), None);
}

#[test]
fn duplicates() {
    assert_eq!(codes("fn f() { } fn f() { }"), [E0201]);
    assert_eq!(codes("fn f(a: i32, a: i32) { }"), [E0201]);
    let errors = resolved("fn f() { } fn f() { }").errors;
    assert_eq!((errors[0].primary.span.start, errors[0].secondary[0].span.start), (14, 3));
}

#[test]
fn unknown_type() {
    assert_eq!(codes("fn f(a: int) { }"), [E0202]);
    assert_eq!(codes("extern \"C\" { fn f() -> string; } fn g() { let a: nope; 1 as nah; }"), [E0202; 3]);
    for (wrong, right) in
        [("int", "i32"), ("float", "f32"), ("double", "f64"), ("usiz", "usize"), ("boolean", "bool")]
    {
        assert_eq!(help(&format!("fn f(a: {wrong}) {{ }}")), Some(format!("did you mean `{right}`?")));
    }
}

#[test]
fn every_kind_of_expression_is_searched() {
    for source in [
        "-x",
        "x + 1",
        "1 + x",
        "x && true",
        "true || x",
        "x as i32",
        "x = 1",
        "x += 1",
        "if x { }",
        "if true { x }",
        "if true { } else { x }",
        "while x { }",
        "while true { x; }",
        "{ x }",
        "return x",
        "x()",
        "f(x)",
    ] {
        assert_eq!(codes(&format!("fn f() {{ {source} }}")), [E0200], "{source}");
    }
}

#[test]
fn uses_of_a_broken_or_ambiguous_function_are_quiet() {
    let resolved = resolved("fn f() { g; } fn g( { } fn h() { } fn h() { }");
    let tail_of_first = match &body(&resolved.file).stmts[0] {
        Stmt::Expr(expr) if matches!(expr.kind, ExprKind::Name(_)) => expr.id,
        _ => panic!("expected a name"),
    };
    assert_eq!(resolved.resolutions.names[&tail_of_first], Resolution::Error);
    let found: Vec<_> = resolved.errors.iter().map(|error| error.code).collect();
    assert_eq!(found, [E0102, E0201]);
}

#[test]
fn finds_main() {
    assert_eq!(resolved("fn f() { } fn main() { }").resolutions.main.map(|id| id.index()), Some(1));
    assert_eq!(resolved("extern \"C\" { fn main(); }").resolutions.main, None);
}

#[test]
fn an_unknown_function_is_reported_once_per_file() {
    assert_eq!(codes("fn a() { missing(); missing(); } fn b() { missing(1); }"), [E0200]);
    assert_eq!(
        codes("fn a() { missing; } fn b() { missing; }"),
        [E0200; 2],
        "these may be different variables"
    );
}

#[test]
fn an_underscore_is_not_a_name() {
    assert_eq!(codes("fn f(_: i32, _: i32) { let _ = 1; let _ = 2; }"), []);
    assert_eq!(codes("fn f() { _; }"), [E0100]);
}
