use crust_diagnostics::{Diagnostic, Diagnostics};
use crust_expand::expand;
use crust_hir::lower;
use crust_resolve::{FnId, resolve};
use crust_source::{Id, Interner, SourceMap};
use crust_syntax::{lex, parse, with_deep_stack};
use crust_typeck::{IntType, Type, Typed, check};

use crate::*;

const DEBUG: BuildOptions = BuildOptions { overflow_checks: true };
const RELEASE: BuildOptions = BuildOptions { overflow_checks: false };
const SUM: &str = include_str!("../../../tests/run/sum.crust");

struct Built {
    program: Program,
    typed: Typed,
    names: Interner,
}

/// Builds a program without errors, but doesn't simplify it.
fn unsimplified(source: &str, options: BuildOptions) -> Built {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let id = sources.add("test.crust".into(), source.into());
    let tokens = lex(id, &sources, &mut names, &mut out);
    let expanded = expand(parse(&tokens, &names, &mut out), &mut out);
    let resolutions = resolve(&expanded.file, &names, &mut out);
    let hir = lower(&expanded, &resolutions, &names, &mut out);
    let mut typed = check(&hir, &names, &mut out);
    let errors = out.into_sorted();
    assert!(errors.is_empty(), "{source}: {errors:?}");
    let program = build(&hir, &mut typed, options);
    assert_eq!(verify(&program, &typed.types), Ok(()), "{source}");
    Built { program, typed, names }
}

fn built(source: &str, options: BuildOptions) -> Built {
    let mut built = unsimplified(source, options);
    simplify_all(&mut built.program);
    assert_eq!(verify(&built.program, &built.typed.types), Ok(()), "{source}");
    built
}

/// What `check_initialized` reports for a program that has no other errors.
pub(crate) fn check_errors(source: &str) -> Vec<Diagnostic> {
    let built = unsimplified(source, RELEASE);
    let mut out = Diagnostics::default();
    check_initialized(&built.program, &built.names, &mut out);
    out.into_sorted()
}

fn simplify_all(program: &mut Program) {
    for index in 0..program.fns.len() {
        program.fns[FnId::from_index(index)].body.as_mut().into_iter().for_each(simplify);
    }
}

fn mir(source: &str, options: BuildOptions) -> String {
    let built = built(source, options);
    print_mir(&built.program, &built.typed.types, &built.names)
}

/// The blocks of the last function, without the list of variables.
fn blocks(source: &str, options: BuildOptions) -> String {
    let text = mir(source, options);
    let last = text.rfind("fn ").unwrap();
    let start = text[last..].find("    bb0: {").unwrap();
    text[last + start..].strip_suffix("}\n").unwrap().to_string()
}

/// The positions of these texts, which must all appear, in order.
fn assert_in_order(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        let found =
            rest.find(part).unwrap_or_else(|| panic!("`{part}` is missing or out of order in:\n{text}"));
        rest = &rest[found + part.len()..];
    }
}

#[test]
fn if_as_a_value() {
    assert_eq!(
        mir("fn pick(a: i32, b: bool) -> i32 { if b { a } else { 0 } }", RELEASE),
        "\
fn pick(_1: i32, _2: bool) -> i32 {
    let _0: i32;   // return value
    let _1: i32;   // a
    let _2: bool;  // b

    bb0: {
        if _2 -> bb1 else bb2;
    }

    bb1: {
        _0 = _1;
        goto -> bb3;
    }

    bb2: {
        _0 = 0_i32;
        goto -> bb3;
    }

    bb3: {
        return;
    }
}
"
    );
}

#[test]
fn checks_depend_on_the_build() {
    let count = |source: &str, options| mir(source, options).matches("assert").count();
    let add = "fn f(a: i32, b: i32) -> i32 { a + b }";
    assert!(mir(add, DEBUG).contains("assert !_3, \"overflow in addition\" -> bb1;"));
    assert!(!mir(add, RELEASE).contains("assert"));
    assert_eq!(count("fn f(a: i32, b: i32) -> i32 { a / b }", RELEASE), 2, "zero, and the smallest / -1");
    assert_eq!(count("fn f(a: u32, b: u32) -> u32 { a / b }", RELEASE), 1);
    assert_eq!(count("fn f(a: f64, b: f64) -> f64 { a / b }", DEBUG), 0);
    assert_eq!(count("fn f(a: i32) -> i32 { a % 7 }", DEBUG), 0, "7 is neither 0 nor -1");
    assert_eq!(count("fn f(a: i32) -> i32 { -a }", DEBUG), 1);
    assert_eq!(count("fn f(a: i32) -> i32 { -a }", RELEASE), 0);
    assert_eq!(count("fn f(a: i32) -> i32 { -5 }", DEBUG), 0);
    assert_eq!(count("fn f(a: i32, b: i32) -> i32 { a & b | a ^ !b }", DEBUG), 0);
    assert_eq!(count("fn f(a: i32) { let mut x = a; x += 1; x *= 2; x /= a; }", DEBUG), 4);
}

#[test]
fn shifts_check_or_mask_the_amount() {
    let source = "fn f(a: i32, b: i8) -> i32 { a << b }";
    assert_eq!(
        blocks(source, DEBUG),
        "    bb0: {
        _3 = _2 as u64;
        _4 = _3 >= 32_u64;
        assert !_4, \"shift amount too large\" -> bb1;
    }

    bb1: {
        _5 = _2 as i32;
        _0 = _1 << _5;
        return;
    }
"
    );
    assert_eq!(
        blocks(source, RELEASE),
        "    bb0: {\n        _3 = _2 as i32;\n        _4 = _3 & 31_i32;\n        _0 = _1 << _4;\n        return;\n    }\n"
    );
    assert_eq!(
        blocks("fn f(a: i32) -> i32 { a >> 3 }", DEBUG),
        "    bb0: {\n        _0 = _1 >> 3_i32;\n        return;\n    }\n"
    );
}

#[test]
fn loops_leave_and_repeat() {
    assert_eq!(
        blocks(
            "fn f(n: i32) -> i32 { let mut i = 0; while i < n { if i == 5 { break; } i += 1; } i }",
            RELEASE
        ),
        "    bb0: {
        _2 = 0_i32;
        goto -> bb1;
    }

    bb1: {
        _3 = _2 < _1;
        if _3 -> bb3 else bb2;
    }

    bb2: {
        _0 = _2;
        return;
    }

    bb3: {
        _4 = _2 == 5_i32;
        if _4 -> bb2 else bb4;
    }

    bb4: {
        _2 = _2 + 1_i32;
        goto -> bb1;
    }
"
    );
}

#[test]
fn conditions_jump_directly() {
    let text = blocks("fn f(a: bool, b: bool, c: bool) -> i32 { if a && !b || c { 1 } else { 2 } }", RELEASE);
    assert_eq!(text.matches("if _").count(), 3, "{text}");
    assert!(!text.contains("true") && !text.contains("false"), "{text}");
}

#[test]
fn code_after_return_is_dropped() {
    let text = blocks("fn g() { } fn f() -> i32 { return 1; g(); 2 }", DEBUG);
    assert_eq!(text, "    bb0: {\n        _0 = 1_i32;\n        return;\n    }\n");
    let endless = blocks("fn g() { } fn f() { while true { } g(); }", DEBUG);
    assert_eq!(
        endless,
        "    bb0: {\n        goto -> bb1;\n    }\n\n    bb1: {\n        goto -> bb1;\n    }\n"
    );
}

#[test]
fn operands_are_evaluated_left_to_right() {
    let calls = "fn g() -> i32 { 1 } fn h() -> i32 { 2 } fn k(a: i32, b: i32) { }";
    assert_in_order(
        &blocks(&format!("{calls} fn f() -> i32 {{ g() + h() }}"), RELEASE),
        &["g()", "h()", " + "],
    );
    assert_in_order(&blocks(&format!("{calls} fn f() {{ k(g(), h()); }}"), RELEASE), &["g()", "h()", "k("]);

    // The first `x` is read before the assignment changes it.
    let text = blocks("fn f() -> i32 { let mut x = 1; x + { x = 2; x } }", RELEASE);
    assert_in_order(&text, &["_1 = 1_i32;", "_2 = _1;", "_1 = 2_i32;", "_0 = _2 + "]);
    let text = blocks("fn k(a: i32, b: i32) { } fn f() { let mut x = 1; k(x, { x = 2; 3 }); }", RELEASE);
    assert_in_order(&text, &["_2 = _1;", "_1 = 2_i32;", "k(_2, 3_i32)"]);
    let text = blocks("fn f(a: i32) -> i32 { let mut x = a; x + 1 }", RELEASE);
    assert_in_order(&text, &["_0 = _2 + 1_i32;"]);
}

#[test]
fn dropped_values_are_not_computed_but_still_checked() {
    let text = blocks("fn f(a: i32) { a + 1; 7 / a; }", RELEASE);
    assert!(!text.contains("_1 + 1") && !text.contains("7_i32 / _1"), "{text}");
    assert_in_order(&text, &["_1 == 0_i32", "\"division by zero\"", "return;"]);
    assert_in_order(&blocks("fn f(a: i32) { a + 1; }", DEBUG), &["overflows(_1 + 1_i32)", "assert"]);
}

#[test]
fn the_right_side_of_an_assignment_comes_first() {
    let text = blocks("fn f() { let mut x = 1; x += { x = 5; 1 }; }", RELEASE);
    assert_in_order(&text, &["_1 = 1_i32;", "_1 = 5_i32;", "_1 = _1 + "]);
}

#[test]
fn marks_for_the_checks_are_removed() {
    let source = "fn f() -> i32 { let x; x = 1; x }";
    let built = unsimplified(source, RELEASE);
    let before = print_mir(&built.program, &built.typed.types, &built.names);
    assert_in_order(&before, &["declare _1;", "_1 = 1_i32;", "change _1;", "read _1;", "_0 = _1;"]);
    assert_eq!(
        blocks(source, RELEASE),
        "    bb0: {\n        _1 = 1_i32;\n        _0 = _1;\n        return;\n    }\n"
    );
}

#[test]
fn literals_keep_their_exact_value() {
    let text = blocks(
        "fn f() { let a = -128i8; let b = 18446744073709551615u64; let c = -0.1f32; let d = 0.1; }",
        DEBUG,
    );
    assert_in_order(&text, &["-128_i8", "18446744073709551615_u64", "-0.1_f32", "0.1_f64"]);
}

#[test]
fn values_without_content_are_never_stored() {
    let text = blocks("fn g() { } fn f() { let u = g(); g(); u }", DEBUG);
    assert_in_order(&text, &["g()", "_1 = ();", "g()", "return;"]);
    assert!(!text.contains("_0 ="), "{text}");
}

#[test]
fn deeply_nested_code_is_built() {
    let nested =
        |depth: usize| format!("fn f(a: i32) -> i32 {{ {}a{} }}", "(1 + ".repeat(depth), ")".repeat(depth));
    let chain = |terms: usize| format!("fn f(a: i32) -> i32 {{ {} }}", vec!["a"; terms].join(" + "));
    with_deep_stack(|| {
        assert_eq!(mir(&nested(900), DEBUG).matches("assert").count(), 900);
        assert_eq!(mir(&chain(1_500), DEBUG).matches("assert").count(), 1_499);
    });
}

/// Replaces the value in the first statement of a body.
fn set_value(body: &mut Body, value: Rvalue) {
    body.blocks[BlockId::ENTRY].statements[0].kind = StatementKind::Assign { target: Slot::RETURN, value };
}

fn set_terminator(body: &mut Body, kind: TerminatorKind) {
    body.blocks[BlockId::ENTRY].terminator.kind = kind;
}

#[test]
fn verifier_catches_wrong_types_and_bad_blocks() {
    type Change = fn(&mut Body, &mut Typed);
    let changes: [(Change, &str); 7] = [
        (|body, _| set_value(body, Rvalue::Use(Operand::Bool(true))), "bool"),
        (|body, _| set_terminator(body, TerminatorKind::Goto(BlockId::from_index(9))), "bb9"),
        (|body, _| set_value(body, Rvalue::Use(Operand::Slot(Slot::from_index(7)))), "_7"),
        (
            |body, typed| {
                let u8 = typed.types.intern(Type::Int(IntType::U8));
                set_value(body, Rvalue::Use(Operand::Int(300, u8)));
            },
            "300",
        ),
        (
            |body, _| {
                let cond = Operand::Slot(Slot::from_index(1));
                set_terminator(
                    body,
                    TerminatorKind::If { cond, then: BlockId::ENTRY, otherwise: BlockId::ENTRY },
                );
            },
            "bool",
        ),
        (
            |body, _| {
                let (callee, target, next) = (FnId::from_index(0), Slot::RETURN, BlockId::ENTRY);
                set_terminator(body, TerminatorKind::Call { callee, args: vec![], target, next });
            },
            "argument",
        ),
        (|body, _| body.param_count = 5, "parameter"),
    ];
    for (change, want) in changes {
        let mut built = built("fn f(a: i32) -> i32 { a + 1 }", RELEASE);
        change(built.program.fns[FnId::from_index(0)].body.as_mut().unwrap(), &mut built.typed);
        let error = verify(&built.program, &built.typed.types).unwrap_err();
        assert!(error.contains(want), "{error}");
    }
}

#[test]
fn the_graph_names_every_block_and_escapes_text() {
    let built = built("fn f(a: i32, b: i32) -> i32 { a / b }", RELEASE);
    let graph = print_graph(&built.program, &built.typed.types, &built.names);
    assert!(graph.contains("\"f.bb0\" -> \"f.bb1\""), "{graph}");
    assert!(graph.contains("\\\"division by zero\\\""), "{graph}");
}

#[test]
fn the_example_in_the_documentation_is_right() {
    let page = include_str!("../../../docs/compiler/mir.md");
    let example = page.split_once("## Example").unwrap().1;
    let blocks: Vec<&str> = example.split("```").collect();
    assert_eq!(
        mir(blocks[1].strip_prefix("crust\n").unwrap(), RELEASE),
        blocks[3].strip_prefix('\n').unwrap()
    );
}

#[test]
fn sample_program_snapshots() {
    insta::assert_snapshot!("sum_debug", mir(SUM, DEBUG));
    let built = built(SUM, RELEASE);
    insta::assert_snapshot!("sum_graph", print_graph(&built.program, &built.typed.types, &built.names));
}
