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
        "x.y",
        "x.y()",
        "f.y(x)",
        "(1, x)",
        "P { a: x }",
        "P { x }",
    ] {
        assert_eq!(codes(&format!("struct P {{ a: i32 }} fn f() {{ {source} }}")), [E0200], "{source}");
    }
}

#[test]
fn uses_of_a_broken_or_ambiguous_function_are_quiet() {
    let resolved = resolved("fn f() { g; } fn g( { } fn h() { } fn h() { }");
    let tail_of_first = match &body(&resolved.file).stmts[0] {
        Stmt::Expr(expr) if matches!(expr.kind, ExprKind::Path(_)) => expr.id,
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

#[test]
fn structs_are_types() {
    let source = "fn f(p: *P, t: (i32, P)) -> P { let q: P = P { a: 1 }; 0 as *P; Q; P::new(); Q(1) }
        struct P { a: i32, next: *P, both: (P, Q) } struct Q; impl P { fn new() -> Self { Self { a: 1 } } }";
    let resolved = resolved(source);
    assert!(resolved.errors.is_empty(), "{:?}", resolved.errors);
    let mut found: Vec<_> = resolved.resolutions.names.iter().map(|(id, name)| (id.index(), *name)).collect();
    found.sort_by_key(|(id, _)| *id);
    let adts = found.iter().map(|(_, name)| match name {
        Resolution::Adt(id) => id.index(),
        other => panic!("{other:?}"),
    });
    assert_eq!(adts.collect::<Vec<_>>(), [0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 1, 0, 0, 0]);
}

#[test]
fn unknown_types_in_every_place() {
    for source in [
        "struct P { a: X }",
        "struct P(i32, *X);",
        "fn f(a: (i32, X)) { }",
        "impl X { fn f(self) -> Self { self } }",
        "fn f() { X { a: 1 }; }",
        "fn f() { X::new(); }",
        "fn f() { X::Y::new(); }",
        "fn f() { i32 { a: 1 }; }",
        "fn f() { f { a: 1 }; }",
        "fn f() { f::new(); }",
        "fn f() { let a: f; }",
        "fn f() -> Self { }",
        "fn f() { Self::new(); }",
        "struct P { a: Self }",
        "fn f() { Self; }",
        "fn f() { Self(1); Self(2); }",
        "struct P; struct Q; fn f() { P::Q::new(); }",
        "struct P; fn f() { P::i32::new(); }",
        "struct P; fn f() { X::P::new(); }",
        "struct P; struct Q; fn f() { P::Q::R::new(); }",
    ] {
        assert_eq!(codes(source), [E0202], "{source}");
    }
    assert_eq!(help("struct Point; fn f(a: Pont) { }").as_deref(), Some("did you mean `Point`?"));
    let message = |source: &str| resolved(source).errors[0].message.clone();
    assert_eq!(message("struct P; struct Q; fn f() { P::Q::new(); }"), "there is no type `Q` in `P`");
    assert_eq!(message("struct Q; fn f() { X::Q::new(); }"), "unknown type `X`");
}

#[test]
fn self_exists_only_in_methods() {
    assert_eq!(codes("struct P; impl P { fn f(self) { self; } fn g(*self) { { self.f(); } } }"), []);
    assert_eq!(codes("struct P; impl P { fn f() { self; self; } }"), [E0200]);
    assert_eq!(
        codes(
            "struct P; struct Q(i32); impl P { fn f() -> Self { Self } } impl Q { fn f() -> Self { Self(1) } }"
        ),
        []
    );
    for source in [
        "impl P { fn f(&self) { self; } }",
        "impl P { fn f(a: i32, self) { self; } }",
        "fn f(self) { self; }",
    ] {
        assert_eq!(codes(&format!("struct P; {source}")), [E0100], "{source}");
    }
    let want = "write `self`, `*self` or `*const self` as the first parameter";
    assert_eq!(help("struct P; impl P { fn f(a: i32) { self.a } }").as_deref(), Some(want));
}

#[test]
fn everything_in_a_file_shares_one_set_of_names() {
    for source in [
        "struct P; struct P;",
        "fn P() { } struct P;",
        "struct P; extern \"C\" { fn P(); }",
        "struct i32;",
        "struct P { a: i32, a: i32 }",
        "struct P; impl P { fn f() { } fn f(self) { } }",
        "struct P; impl P { fn f() { } } impl P { fn f() { } }",
    ] {
        assert_eq!(codes(source), [E0201], "{source}");
    }
    let message = |source: &str| resolved(source).errors[0].message.clone();
    assert_eq!(message("fn P() { } struct P;"), "the name `P` is defined twice");
    assert_eq!(message("struct P; struct P;"), "the struct `P` is defined twice");
    assert_eq!(codes("struct i32; struct i32;"), [E0201, E0201], "both have the same mistake");
    let source =
        "struct P { f: i32 } struct Q; fn f() { } impl P { fn f() { } fn P() { } } impl Q { fn f() { } }";
    assert_eq!(codes(source), [], "fields and methods belong to their type");
}

#[test]
fn impl_only_works_for_structs() {
    for ty in ["i32", "()", "(P, P)", "*P"] {
        let source = format!("struct P; impl {ty} {{ fn f(self) {{ self; }} fn g(a: Self) {{ }} }}");
        assert_eq!(codes(&source), [E0211], "{source}");
    }
}

#[test]
fn uses_of_a_broken_struct_are_quiet() {
    let uses = "fn f(p: P) -> P { P { a: 1 }; P::new(); P } impl P { fn g(self) -> Self { self.a } }";
    assert_eq!(codes(&format!("struct P {{ a i32 }} {uses}")), [E0100]);
    assert_eq!(codes(&format!("struct P; struct P; {uses}")), [E0201]);
}

#[test]
fn a_method_is_not_a_function_or_main() {
    assert_eq!(resolved("struct P; impl P { fn main() { } }").resolutions.main, None);
    assert_eq!(codes("struct P; impl P { fn f() { f(); } }"), [E0200]);
}
