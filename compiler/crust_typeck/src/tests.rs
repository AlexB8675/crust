use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_expand::expand;
use crust_hir::{Program, lower, verify};
use crust_resolve::resolve;
use crust_source::{Interner, SourceMap};
use crust_syntax::{lex, parse};

use crate::{Typed, check};

struct Checked {
    /// The name and final type of every variable, in order.
    locals: Vec<(String, String)>,
    errors: Vec<Diagnostic>,
}

fn check_source(source: &str) -> (Program, Typed, Interner, Diagnostics) {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let id = sources.add("test.crust".into(), source.into());
    let tokens = lex(id, &sources, &mut names, &mut out);
    let expanded = expand(parse(&tokens, &names, &mut out), &mut out);
    let resolutions = resolve(&expanded.file, &names, &mut out);
    let program = lower(&expanded, &resolutions, &names, &mut out);
    verify(&program).unwrap();
    let typed = check(&program, &names, &mut out);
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
            locals.push((names.get(body.locals[local].name.name).to_string(), typed.types.name(*ty, &names)));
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
    assert_eq!(codes("fn f() { -(128i8); -(-128i8); }"), [], "the value is checked where it is negated");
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
    assert_eq!(codes("fn f() { *(return) = 1; }"), []);
    for source in [
        "fn f(a: bool) -> i32 { if a { return 1; } else { 2 } }",
        "fn f() -> i32 { while true { } return 1; }",
        "fn f(a: bool) -> i32 { if a { return 1; } else { return 2; } }",
        "fn g(a: i32) { } fn f() -> i32 { g(return 1); }",
        "fn f() -> i32 { let x: i32 = return 1; x }",
        "fn f() -> i32 { let x = return 1; }",
        "fn f() -> i32 { 1 + return 2 }",
        "fn f() -> i32 { (return 2) + 1 }",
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
        ("fn g(p: *i32) { } fn f() { let a = 1; g(&a); }", "write `let mut a`"),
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
            "write `let mut a`, and take its address with `&a`",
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
        ("let q = P::new(); q.x = 1.0;", "write `let mut q`"),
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
        ("(&x, 1)", "(&y, 2)", "&y", "write `let mut y`"),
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
        ("s == s", E0305, "`==` works on numbers, characters, text, pointers and `bool`"),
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
        ("fn f(a: [i32; 1 + 1]) { a.foo; a[0] == \"\"; } fn g() { f(1); }", E0310),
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
