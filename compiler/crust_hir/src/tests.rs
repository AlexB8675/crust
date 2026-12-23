use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostics};
use crust_expand::expand;
use crust_resolve::{PrimitiveType, resolve};
use crust_source::{Id, IdVec, Interner, SourceMap, Span};
use crust_syntax::{lex, parse};

use crate::*;

struct Lowered {
    program: Program,
    text: String,
    codes: Vec<Code>,
}

fn lowered(source: &str) -> Lowered {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let id = sources.add("test.crust".into(), source.into());
    let tokens = lex(id, &sources, &mut names, &mut out);
    let expanded = expand(parse(&tokens, &names, &mut out), &mut out);
    let resolutions = resolve(&expanded.file, &names, &mut out);
    let program = lower(&expanded, &resolutions, &names, &mut out);
    assert_eq!(verify(&program), Ok(()), "{source}");
    let codes = out.into_sorted().iter().map(|error| error.code).collect();
    Lowered { text: print_hir(&program, &names), program, codes }
}

fn hir(source: &str) -> String {
    let lowered = lowered(source);
    assert_eq!(lowered.codes, [], "{source}");
    lowered.text
}

fn codes(source: &str) -> Vec<Code> {
    lowered(source).codes
}

/// The printed form of an expression.
fn expr(source: &str) -> String {
    let text = hir(&format!("fn f(a: i32, b: i32, c: i32, p: bool, q: bool) {{ {source} }}"));
    let body = text.split_once("{\n    ").unwrap().1;
    body.strip_suffix("\n}\n").unwrap().into()
}

#[test]
fn while_becomes_loop() {
    assert_eq!(
        hir("fn f(n: i32) { let mut i = 0; while i < n { i += 1; } }"),
        "\
fn f(n: i32) -> () {
    let mut i = 0;
    loop {
        if i < n {
            i += 1;
        } else {
            break;
        }
    }
}
"
    );
}

#[test]
fn and_or_become_if() {
    assert_eq!(expr("p && q"), "if p { q } else { false }");
    assert_eq!(expr("p || q"), "if p { true } else { q }");
    assert_eq!(expr("!(p && q) == q"), "!(if p { q } else { false }) == q");
}

#[test]
fn parentheses_appear_only_where_needed() {
    for source in [
        "a + b * c",
        "(a + b) * c",
        "a - (b - c)",
        "a - b - c",
        "-a as i64",
        "-(a as i64)",
        "*&a + -*&b",
        "&(a + b)",
        "(&a as *const i32)[1]",
        "&(&a)[b]",
        "&a as *const *const u8",
        "(a < b) == (b < c)",
        "a & b | c",
        "a & (b | c)",
        "a = b + c",
        "(a << b) as u8",
        "f(a, b + c, a, p, q)",
        "return a + b",
        "!!p",
    ] {
        assert_eq!(expr(source), source);
    }
    assert_eq!(expr("((a)) + ((b * c))"), "a + b * c");
}

#[test]
fn a_block_shows_whether_its_last_part_is_its_value() {
    assert_eq!(expr("if p { a } else { b }"), "if p {\n        a\n    } else {\n        b\n    }");
    assert_eq!(expr("if p { a; } else { };"), "if p {\n        a;\n    } else { };");
    assert_eq!(expr("let x: i64 = { a; 5 }; x"), "let x: i64 = {\n        a;\n        5\n    };\n    x");
    assert_eq!(expr("let x: i32; if p { } a;"), "let x: i32;\n    if p { }\n    a;");
}

#[test]
fn variables_with_the_same_name_can_be_told_apart() {
    assert_eq!(
        expr("let x = 1; let x = x; { let a = x; a; } a"),
        "\
let x = 1;
    let x#2 = x;
    {
        let a#2 = x#2;
        a#2;
    }
    a"
    );
}

#[test]
fn break_outside_loop() {
    assert_eq!(codes("fn f() { break; }"), [E0203]);
    assert_eq!(codes("fn f() { while true { } continue; }"), [E0203]);
    assert_eq!(codes("fn f(a: bool) { while a { if a { break; } else { continue; } } }"), []);
}

#[test]
fn break_in_a_condition_belongs_to_no_loop() {
    assert_eq!(codes("fn f() { while true { while break { } } }"), [E0203]);
}

#[test]
fn only_places_can_be_assigned_to() {
    assert_eq!(codes("fn f() { 1 = 2; }"), [E0100]);
    assert_eq!(codes("fn f() { f() += 2; f = 1; }"), [E0100, E0100]);
    assert_eq!(codes("fn f() { nope = 2; }"), [E0200]);
}

/// The value and suffix of the literal in `fn f() { LITERAL }`.
fn float(literal: &str) -> (FloatValue, Option<PrimitiveType>) {
    let lowered = lowered(&format!("fn f() {{ {literal} }}"));
    let body = lowered.program.fns[Id::from_index(0)].body.as_ref().unwrap();
    let found = body.exprs.iter_enumerated().find_map(|(_, expr)| match &expr.kind {
        ExprKind::Float { value, suffix } => Some((*value, *suffix)),
        _ => None,
    });
    found.expect("no float")
}

#[test]
fn integer_with_a_float_suffix_is_a_float() {
    assert_eq!(float("1f32"), (FloatValue { as_f32: 1.0, as_f64: 1.0 }, Some(PrimitiveType::F32)));
    assert_eq!(expr("1f32 + 2.5f64 + 1e300"), "1.0f32 + 2.5f64 + 1e300");
}

#[test]
fn floats_are_rounded_once() {
    // Just above the middle between two `f32`s. Going through `f64` first loses the last digit,
    // lands exactly in the middle, and then rounds the wrong way.
    let (value, _) = float("1.000000059604644775390626");
    assert_eq!(value.as_f32, 1.000_000_1);
    assert_eq!(value.as_f64 as f32, 1.0);
}

#[test]
fn extern_functions_have_no_body() {
    assert_eq!(
        hir("extern \"C\" { fn put(c: i32) -> i32; } fn f() { }"),
        "\
extern fn put(c: i32) -> i32;

fn f() -> () { }
"
    );
}

/// A function whose body is `root`, the last of `kinds`.
fn program(kinds: Vec<ExprKind>) -> Program {
    let (mut names, mut sources) = (Interner::default(), SourceMap::default());
    let span = Span::new(sources.add("test.crust".into(), String::new()), 0, 0);
    let name = crust_source::Ident { name: names.intern("f"), span };
    let mut exprs = IdVec::new();
    let mut root = None;
    for kind in kinds {
        root = Some(exprs.push(Expr { kind, span }));
    }
    let body = Body { locals: IdVec::new(), exprs, root: root.unwrap() };
    let mut fns = IdVec::new();
    fns.push(Function { name, is_extern: false, params: vec![], ret: None, body: Some(body), span });
    Program { fns, types: IdVec::new(), main: None }
}

#[test]
fn the_verifier_rejects_broken_programs() {
    let id = ExprId::from_index;
    let unit = || ExprKind::Block { stmts: vec![], tail: None };
    for (kinds, want) in [
        (vec![ExprKind::Local(LocalId::from_index(9))], "_9"),
        (vec![ExprKind::Fn(crust_resolve::FnId::from_index(4))], "function 4"),
        (vec![ExprKind::Return(Some(id(7)))], "expression 7"),
        (vec![ExprKind::Break], "outside a loop"),
        (vec![unit(), ExprKind::Block { stmts: vec![id(0), id(0)], tail: None }], "two parents"),
        (vec![unit(), unit()], "no parent"),
        (
            vec![ExprKind::Bool(true), ExprKind::Bool(true), ExprKind::Assign { place: id(0), value: id(1) }],
            "assigned",
        ),
    ] {
        let error = verify(&program(kinds)).unwrap_err();
        assert!(error.contains(want), "{error}");
    }
}

#[test]
fn the_example_in_the_documentation_is_right() {
    let page = include_str!("../../../docs/compiler/hir.md");
    let example = page.split_once("## Example").unwrap().1;
    let blocks: Vec<&str> = example.split("```").collect();
    assert_eq!(hir(blocks[1].strip_prefix("crust\n").unwrap()), blocks[3].strip_prefix('\n').unwrap());
}

#[test]
fn sample_program_snapshot() {
    insta::assert_snapshot!(hir(include_str!("../../../tests/run/sum.crust")));
}

#[test]
fn places_can_be_assigned_to() {
    assert_eq!(codes("fn f(p: *i32) { *p = 1; p[1] = 2; *p += 1; }"), []);
    for place in ["1", "&a", "g()", "a + 1", "g", "-a", "(a as u8)"] {
        assert_eq!(codes(&format!("fn g() {{ }} fn f(a: i32) {{ {place} = 1; }}")), [E0100], "{place}");
    }
}

#[test]
fn the_verifier_rejects_types_that_do_not_exist() {
    let missing = TypeRefId::from_index(3);
    let unit = || ExprKind::Block { stmts: vec![], tail: None };
    let span = program(vec![unit()]).fns[crust_resolve::FnId::from_index(0)].span;
    let broken: [fn(&mut Program, TypeRefId); 4] = [
        |program, ty| program.fns.iter_mut().for_each(|function| function.ret = Some(ty)),
        |program, ty| {
            program.fns.iter_mut().for_each(|function| function.params.push((function.name, ty)));
        },
        |program, ty| {
            let function = program.fns.iter_mut().next().unwrap();
            let local = Local { name: function.name, ty: Some(ty), mutable: false };
            function.body.as_mut().unwrap().locals.push(local);
        },
        |program, ty| {
            let span = program.fns.iter().next().unwrap().span;
            program.types.push(TypeRef { kind: TypeRefKind::Pointer { mutable: true, to: ty }, span });
        },
    ];
    for (index, change) in broken.iter().enumerate() {
        let mut program = program(vec![unit()]);
        change(&mut program, missing);
        let error = verify(&program).expect_err(&format!("change {index}"));
        assert!(error.contains("type 3"), "{error}");
    }
    let mut itself = program(vec![unit()]);
    let to = TypeRefId::from_index(0);
    itself.types.push(TypeRef { kind: TypeRefKind::Pointer { mutable: true, to }, span });
    assert!(verify(&itself).is_err(), "a type comes after those inside it");
}
