mod modules;

use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{Id, IdVec, Interner, SourceMap};
use crust_syntax::ast::{Block, Expr, ExprKind, File, Item, NodeId, Pattern, PatternKind, Stmt};
use crust_syntax::{lex, parse};

use rustc_hash::FxHashMap;

use crate::{AdtId, ConstId, ModuleId, ModuleTree, Resolution, Resolutions, resolve};

struct Resolved {
    file: File,
    resolutions: Resolutions,
    errors: Vec<Diagnostic>,
}

impl Resolved {
    fn names(&self) -> &FxHashMap<NodeId, Resolution> {
        &self.resolutions.names[ModuleId::from_index(0)]
    }
}

fn resolved(source: &str) -> Resolved {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let id = sources.add("test.crust".into(), source.into());
    let tokens = lex(id, &sources, &mut names, &mut out);
    let files = IdVec::from_iter([Some(parse(&tokens, &names, &mut out))]);
    let resolutions = resolve(&ModuleTree::single_file(id), &files, &names, &mut out);
    let file = files.into_iter().flatten().next().unwrap();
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

/// The id of a pattern that is only a name.
fn variable(pattern: &Pattern) -> NodeId {
    match pattern.kind {
        PatternKind::Bind { id, .. } => id,
        _ => panic!("{pattern:?} isn't a variable"),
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
    let [Stmt::Let { pattern: first, .. }, Stmt::Let { pattern: second, init: Some(value), .. }] =
        &body.stmts[..]
    else {
        panic!("expected two variables");
    };
    let refers_to = |expr: &Expr| resolved.names()[&expr.id];
    assert_eq!(refers_to(value), Resolution::Local(variable(first)));
    assert_eq!(refers_to(body.tail.as_ref().unwrap()), Resolution::Local(variable(second)));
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
    assert_eq!(resolved.names()[&tail_of_first], Resolution::Error);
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
    let mut found: Vec<_> = resolved.names().iter().map(|(id, name)| (id.index(), *name)).collect();
    found.sort_by_key(|(id, _)| *id);
    let adts = found.iter().map(|(_, name)| match name {
        Resolution::Adt(id) | Resolution::Member(id) => id.index(),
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
        "struct P; struct Q; fn f() { P::Q::R::new(); }",
    ] {
        assert_eq!(codes(source), [E0202], "{source}");
    }
    assert_eq!(help("struct Point; fn f(a: Pont) { }").as_deref(), Some("did you mean `Point`?"));
    let message = |source: &str| resolved(source).errors[0].message.clone();
    assert_eq!(message("struct P; struct Q; fn f() { P::Q::new(); }"), "there is no type `Q` in `P`");
    assert_eq!(message("struct Q; fn f() { X::Q::new(); }"), "unknown module `X`");
    assert_eq!(codes("struct Q; fn f() { X::Q::new(); }"), [E0200]);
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
fn impl_only_works_for_types_of_the_program() {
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

const V: &str = "enum V { Null, Number(f64), Pair { a: i32, b: *V } } struct Unit; struct M(i32);";

#[test]
fn enums_are_types_with_variants() {
    let uses = "fn f(v: V) -> *V { V::Null; V::Number(1.0); V::Pair { a: 1, b: p() }; Self2::Null; p() }
        fn p() -> *V { p() } enum Self2 { Null } impl V { fn g() -> Self { Self::Pair { a: 1, b: p() } } }";
    assert_eq!(codes(&format!("{V} {uses}")), []);
    for (source, want) in [
        ("enum V { A } struct V;", E0201),
        ("enum V { A, A }", E0201),
        ("enum V { A(i32), A }", E0201),
        ("enum V { A { x: i32, x: i32 } }", E0201),
        ("enum V { A } impl V { fn A() { } }", E0201),
        ("enum bool { A }", E0201),
        ("enum V { A(X) }", E0202),
        ("fn f() { i32::A { x: 1 }; }", E0202),
        ("enum V { A } fn f() { V::A::B { x: 1 }; }", E0202),
        ("enum V { A } fn f() { X::A { x: 1 }; }", E0202),
    ] {
        assert_eq!(codes(source), [want], "{source}");
    }
    let message = |source: &str| resolved(source).errors[0].message.clone();
    assert_eq!(message("struct V; enum V { A }"), "the name `V` is defined twice");
    assert_eq!(message("enum V { A } enum V { A }"), "the enum `V` is defined twice");
    assert_eq!(message("enum V { A, A }"), "the variant `A` is defined twice");
    assert_eq!(message("enum V { A } impl V { fn A() { } }"), "the name `A` is defined twice");
    assert_eq!(codes("enum V { A, B(i32) } enum W { A, B } fn A() { }"), [], "variants belong to their enum");
    let uses = "fn f(v: V) -> V { V::A; V { a: 1 }; V::f(); match v { V::B(x) => x, V { a } => a } }";
    assert_eq!(codes(&format!("enum V {{ A i32 }} {uses}")), [E0100]);
}

#[test]
fn a_variant_without_its_enum_is_suggested() {
    for (source, want) in [
        ("fn f() { Null; }", "did you mean `V::Null`?"),
        ("fn f() { Number(1.0); }", "did you mean `V::Number`?"),
        ("fn f() { Pair { a: 1 }; }", "did you mean `V::Pair`?"),
        ("fn f(v: V) { match v { Number(n) => 1 } }", "did you mean `V::Number`?"),
    ] {
        assert_eq!(help(&format!("{V} {source}")).as_deref(), Some(want), "{source}");
    }
}

#[test]
fn patterns_define_variables() {
    for body in [
        "let (a, mut b) = 1; a + b",
        "let M(a) = 1; a",
        "let V::Pair { a, b: (c, &d) } = 1; a + c + d",
        "match 1 { V::Number(a) if a > 1 => a, b => b, _ => 1 }",
        "if let V::Number(a) = 1 { a } else { 1 }",
        "while let a = 1 { a; }",
        "let a = 2; match a { a => a }",
        "let (a, 1) | (1, a) = 1; a",
        "let ((a, b) | (b, a)) | (a, (b | b)) = 1; a + b",
        "let _ = 1; let (_, _) = 1; let Unit = 1; let _ = Unit; let f = 1; f",
        "match 1 { V::Null => 1, Unit => 2, 'a' | 'b'..='c' => 3 }",
    ] {
        assert_eq!(codes(&format!("fn f() {{ {body} }} {V}")), [], "{body}");
    }
    for (body, want) in [
        ("if let a = 1 { } a", E0200),
        ("if let a = 1 { } else { a; }", E0200),
        ("if let a = a { }", E0200),
        ("while let a = 1 { } a", E0200),
        ("match 1 { a => 1, _ => a }", E0200),
        ("match 1 { a => 1, _ if a => 1 }", E0200),
        ("let (a, a) = 1; a", E0201),
        ("let (b, (1 | a)) = 1; a", E0321),
        ("let (a, (a | a)) = 1; a", E0201),
        ("let (a, 1) | (1, b) = 1; a + b", E0321),
        ("let (a, 1) | (1, 1) | (1, a) = 1; a", E0321),
        ("match 1 { Null | V::Null => Null }", E0320),
        ("match 1 { (Null, a) | (V::Null, a) => Null + a }", E0320),
        ("let X(a) = 1; a", E0202),
        ("let X { a } = 1; a", E0202),
        ("let X::A = 1;", E0202),
        ("let f(a) = 1; a", E0202),
        ("let i32::A = 1;", E0202),
        ("let i32(a) = 1; a", E0202),
        ("let V::A::B = 1;", E0202),
        ("let Self = 1;", E0202),
        ("let Self::A = 1;", E0202),
    ] {
        assert_eq!(codes(&format!("fn f() {{ {body} }} {V}")), [want], "{body}");
    }
    assert_eq!(codes(&format!("{V} impl V {{ fn f() {{ let Self::Null | Self::Number(_) = 1; }} }}")), []);
    assert_eq!(codes(&format!("fn f() {{ match 1 {{ Null | Number => 1, _ => 2 }} }} {V}")), [E0320, E0320]);
    assert_eq!(codes(&format!("fn f() {{ match 1 {{ (Null, 1) | (1, Null) => 1, _ => 2 }} }} {V}")), []);
}

#[test]
fn a_name_that_fits_a_struct_without_fields_is_not_a_variable() {
    let resolved =
        resolved("fn f() { let Unit = 1; let V = 1; let M = 1; } struct Unit; enum V { A } struct M(i32);");
    let found = body(&resolved.file).stmts.iter().map(|stmt| match stmt {
        Stmt::Let { pattern, .. } => resolved.names().get(&variable(pattern)).copied(),
        Stmt::Expr(_) => None,
    });
    let unit = Resolution::Adt(AdtId::from_index(0));
    assert_eq!(found.collect::<Vec<_>>(), [Some(unit), None, None]);
}

#[test]
fn a_variable_in_two_alternatives_is_the_same_one() {
    let resolved = resolved("fn f() { let (a, 1) | (1, a) = 1; a }");
    let body = body(&resolved.file);
    let Stmt::Let { pattern: Pattern { kind: PatternKind::Or(alternatives), .. }, .. } = &body.stmts[0]
    else {
        panic!("expected alternatives");
    };
    let ids = alternatives.iter().zip([0, 1]).map(|(pattern, index)| match &pattern.kind {
        PatternKind::Tuple(parts) => variable(&parts[index]),
        _ => panic!("expected a tuple"),
    });
    let [first, second] = ids.collect::<Vec<_>>()[..] else { panic!("expected two alternatives") };
    let names = resolved.names();
    assert_eq!(names.get(&first), None);
    assert_eq!(names[&second], Resolution::Local(first));
    assert_eq!(names[&body.tail.as_ref().unwrap().id], Resolution::Local(first));
}

/// A `mut` shows that a variable was meant.
#[test]
fn a_mutable_variable_is_not_a_variant_without_its_enum() {
    for (arms, want) in [
        ("Null | 2 => 1", E0320),
        ("mut Null | 2 => 1", E0321),
        ("(mut Null, 1) | (1, 2) => 1", E0321),
        ("(mut a, Null) | (1, 2) => 1", E0320),
    ] {
        assert_eq!(codes(&format!("{V} fn f(x: i32) {{ match x {{ {arms} }} }}")), [want], "{arms}");
    }
    assert_eq!(codes(&format!("{V} fn f(x: i32) {{ match x {{ mut Null => Null }} }}")), []);
}

/// What a broken pattern would have defined is unknown.
#[test]
fn names_after_a_broken_pattern_are_quiet() {
    assert_eq!(codes("fn f() { let (a, +) = 1; a; f(a); let b = a; { a } } fn g() { a; }"), [E0100, E0200]);
    assert_eq!(codes("fn f() { match 1 { (a, +) => a, _ => a } }"), [E0100, E0200]);
    assert_eq!(codes("fn f() { let (a, +) | b = 1; a + b }"), [E0100]);
    assert_eq!(codes("fn f() { { let (a, +) = 1; } a }"), [E0100, E0200]);
}

#[test]
fn a_method_is_not_a_function_or_main() {
    assert_eq!(resolved("struct P; impl P { fn main() { } }").resolutions.main, None);
    assert_eq!(codes("struct P; impl P { fn f() { f(); } }"), [E0200]);
}

/// The order of the parameters doesn't matter for what a length means.
#[test]
fn a_length_in_a_signature_is_not_a_parameter() {
    for signature in ["(N: usize, a: [i32; N]) -> [i32; N]", "(a: [i32; N], N: usize) -> [i32; N]"] {
        let resolved = resolved(&format!("const N: usize = 4; fn f{signature} {{ N; a }}"));
        assert_eq!(resolved.errors.len(), 0, "{signature}");
        let names = resolved.names().values();
        let constants = names.filter(|name| matches!(name, Resolution::Const(_))).count();
        assert_eq!(constants, 2, "{signature}");
    }
}

#[test]
fn constants_and_globals_are_known_everywhere() {
    for source in [
        "fn f() -> i32 { A + B } const A: i32 = 1; static B: i32 = 2;",
        "const A: i32 = B; const B: i32 = 2; static mut C: [i32; A] = [B; A];",
        "struct P { a: [i32; N] } enum V { A([i32; N]) } fn f(a: *[i32; N]) -> [i32; N] { *a } const N: usize = 2;",
        "impl P { fn f() { N = 1; } } struct P; static mut N: i32 = 2;",
        "const A: i32 = 1; fn f(A: i32) { A; }",
        "const A: i32 = { let x = 1; x };",
    ] {
        assert_eq!(codes(source), [], "{source}");
    }
    let resolved = resolved("const A: i32 = 1; static B: i32 = A; const C: i32 = A;");
    let Item::Static(item) = &resolved.file.items[1] else { panic!("the second item is a `static`") };
    let resolutions = resolved.resolutions;
    assert_eq!(
        resolutions.names[ModuleId::from_index(0)][&item.value.id],
        Resolution::Const(ConstId::from_index(0))
    );
    assert_eq!((resolutions.consts.len(), resolutions.statics.len()), (2, 1));
}

#[test]
fn mistakes_with_constants_are_one_error() {
    for (source, want, help) in [
        ("const A: i32 = 1; const A: i32 = 2; fn f() { A; }", E0201, None),
        ("const A: i32 = 1; static A: i32 = 2;", E0201, None),
        ("fn A() { } const A: i32 = 1;", E0201, None),
        ("const i32: i32 = 1; fn f(a: i32) { }", E0201, None),
        ("const A: i32 = nope + nope;", E0200, None),
        ("const A: nope = 1;", E0202, None),
        ("const A: i32 = 1; fn f(a: A) { }", E0202, None),
        ("const LIMIT: i32 = 1; fn f() { LIMT; }", E0200, Some("did you mean `LIMIT`?")),
        ("static LIMIT: i32 = 1; const A: i32 = LIMT;", E0200, Some("did you mean `LIMIT`?")),
        ("static A: i32 = 1; fn f() { match 1 { A => 1, _ => 2 }; }", E0310, Some("compare it with `==`")),
        ("static A: i32 = 1; fn f() { let A = 2; A; }", E0310, Some("compare it with `==`")),
        ("fn f() { match 1 { 0..=nope => 1, _ => 2 }; }", E0200, None),
    ] {
        let errors = resolved(source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!((errors[0].code, errors[0].help.as_deref()), (want, help), "{source}");
    }
    let message = |source| resolved(source).errors[0].message.clone();
    assert_eq!(message("const A: i32 = 1; fn f(a: A) { }"), "expected a type, found the constant `A`");
    assert_eq!(
        message("static A: i32 = 1; fn f(a: A) { }"),
        "expected a type, found the global variable `A`"
    );
    assert_eq!(codes("const A: i32 = nope; const B: i32 = nope;"), [E0200, E0200]);
}

#[test]
fn the_name_of_a_constant_in_a_pattern_is_not_a_variable() {
    let resolved = resolved(
        "fn f(n: i32) { match n { A => 1, B | 3 => 2, A..=B => 3, mut A => A, c => c }; } const A: i32 = 1; const B: i32 = 2;",
    );
    assert_eq!(resolved.errors.len(), 0, "{:?}", resolved.errors);
    let Stmt::Expr(Expr { kind: ExprKind::Match { arms, .. }, .. }) = &body(&resolved.file).stmts[0] else {
        panic!("the first statement is a `match`")
    };
    let resolution = |id| resolved.names().get(&id).copied();
    let constant = |index| Some(Resolution::Const(ConstId::from_index(index)));
    assert_eq!(resolution(variable(&arms[0].pattern)), constant(0));
    let PatternKind::Or(alternatives) = &arms[1].pattern.kind else { panic!("`B | 3`") };
    assert_eq!(resolution(variable(&alternatives[0])), constant(1));
    let PatternKind::Range { from, to } = &arms[2].pattern.kind else { panic!("`A..=B`") };
    assert_eq!((resolution(from.id), resolution(to.id)), (constant(0), constant(1)));
    assert_eq!(resolution(variable(&arms[3].pattern)), None, "`mut` makes a new variable");
    assert_eq!(resolution(variable(&arms[4].pattern)), None);
}
