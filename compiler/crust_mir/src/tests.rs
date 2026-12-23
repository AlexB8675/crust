use crust_diagnostics::{Diagnostic, Diagnostics};
use crust_expand::expand;
use crust_hir::lower;
use crust_resolve::{FnId, resolve};
use crust_source::{Id, Interner, SourceMap};
use crust_syntax::{lex, parse, with_deep_stack};
use crust_typeck::{TypeId, Typed, check};

use crate::*;

const DEBUG: BuildOptions = BuildOptions { overflow_checks: true };
pub(crate) const RELEASE: BuildOptions = BuildOptions { overflow_checks: false };
const SUM: &str = include_str!("../../../tests/run/sum.crust");

pub(crate) struct Built {
    pub program: Program,
    pub typed: Typed,
    pub names: Interner,
}

/// Builds a program without errors, but doesn't simplify it.
pub(crate) fn unsimplified(source: &str, options: BuildOptions) -> Built {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let id = sources.add("test.crust".into(), source.into());
    let tokens = lex(id, &sources, &mut names, &mut out);
    let expanded = expand(parse(&tokens, &names, &mut out), &mut out);
    let resolutions = resolve(&expanded.file, &names, &mut out);
    let hir = lower(&expanded, &resolutions, &names, &mut out);
    let typed = check(&hir, &names, &mut out);
    let errors = out.into_sorted();
    assert!(errors.is_empty(), "{source}: {errors:?}");
    let program = build(&hir, &typed, options);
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
    check_initialized(&built.program, &built.typed.types, &built.names, &mut out);
    out.into_sorted()
}

fn simplify_all(program: &mut Program) {
    program.fns.iter_mut().filter_map(|function| function.body.as_mut()).for_each(simplify);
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
fn nothing_is_built_after_an_operand_that_never_finishes() {
    for expr in [
        "*(return)",
        "(return)[0]",
        "p[return]",
        "&*(return)",
        "*(return) = 1",
        "*(return) += 1",
        "*(return) <<= 1",
        "(return)[0] = 1",
        "(return)[0] += 1",
        "(return)[0] /= 2",
        "p[return] += 1",
        "**(return) += 1",
        "(return)[0][1] += 1",
        "p + return",
        "p - return",
        "(return) + 1",
        "(return) << 1",
        "-(return)",
        "*p = return",
        "*{ return; p } += 1",
    ] {
        for options in [DEBUG, RELEASE] {
            let text = blocks(&format!("fn f(p: *i32) {{ {expr}; }}"), options);
            assert_eq!(text, "    bb0: {\n        return;\n    }\n", "{expr}");
        }
    }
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
fn writes_through_a_pointer() {
    assert!(mir("fn f(p: *i32) { *p = 1; }", RELEASE).contains("(*_1) = 1_i32;"));
    assert_in_order(&blocks("fn f(p: **i32) { **p += 2; }", RELEASE), &["(*(*_1)) = (*(*_1)) + 2_i32;"]);
}

#[test]
fn pointer_operators() {
    for (ty, value, want) in [
        ("i32", "*p", vec!["_0 = (*_1);"]),
        ("i32", "p[i]", vec!["_4 = offset(_1, _3);", "_0 = (*_4);"]),
        ("*i32", "&p[i]", vec!["_4 = offset(_1, _3);", "_0 = _4;"]),
        ("*i32", "&*p", vec!["_0 = _1;"]),
        ("*const *i32", "&p", vec!["_0 = &_1;"]),
        ("*i32", "p + i", vec!["_0 = offset(_1, _3);"]),
        ("*i32", "p + 3", vec!["_0 = offset(_1, 3_isize);"]),
        ("*i32", "p - 3", vec!["_0 = offset(_1, -3_isize);"]),
        ("*i32", "p - i", vec!["_4 = -_3;", "_0 = offset(_1, _4);"]),
        ("isize", "p - q", vec!["_0 = distance(_1, _2);"]),
        ("bool", "p < q", vec!["_0 = _1 < _2;"]),
        ("usize", "p as usize", vec!["_0 = _1 as usize;"]),
        ("usize", "*&(i + 1)", vec!["_5 = _3 + 1_usize;", "_4 = &_5;", "_0 = (*_4);"]),
    ] {
        let source = format!("fn f(p: *i32, q: *const i32, i: usize) -> {ty} {{ {value} }}");
        assert_eq!(
            blocks(&source, RELEASE)
                .lines()
                .map(str::trim)
                .filter(|line| line.contains(" = "))
                .collect::<Vec<_>>(),
            want,
            "{value}"
        );
    }
}

#[test]
fn a_call_can_change_an_earlier_operand() {
    let change = "fn change(p: *i32) -> i32 { *p = 5; 1 }";
    let text = blocks(&format!("{change} fn f() -> i32 {{ let mut x = 1; x + change(&x) }}"), RELEASE);
    assert_in_order(&text, &["_2 = _1;", "&_1;", "= change(", "_0 = _2 + "]);
    let text = blocks(&format!("{change} fn f(p: *i32) -> i32 {{ *p + change(p) }}"), RELEASE);
    assert_in_order(&text, &["_2 = (*_1);", "= change(_1)", "_0 = _2 + "]);
    // Nothing says that a variable without `mut` can't change through a pointer.
    let source = "fn f() -> i32 { let x = 1; let p = &x as *i32; x + { *p = 2; 1 } }";
    let text = blocks(source, RELEASE);
    assert_in_order(&text, &["_4 = _1;", "(*_2) = 2_i32;", "_0 = _4 + 1_i32;"]);
    // Without a pointer to it, it can't.
    let text = blocks(&format!("{change} fn f(p: *i32) -> i32 {{ let x = 1; x + change(p) }}"), RELEASE);
    assert_in_order(&text, &["= change(_1)", "_0 = _2 + "]);
}

#[test]
fn the_place_of_an_assignment_comes_last() {
    let calls = "fn to() -> *i32 { to() } fn value() -> i32 { 1 }";
    let text = blocks(&format!("{calls} fn f() {{ *to() = value(); }}"), RELEASE);
    assert_in_order(&text, &["= value()", "= to()", ") = "]);
    let text = blocks(&format!("{calls} fn f(a: i32) {{ let mut x = a; *to() = x; }}"), RELEASE);
    assert_in_order(&text, &["_3 = _2;", "= to()", ") = _3;"]);
    let text = blocks(&format!("{calls} fn f(a: i32) {{ let mut x = a; *to() += x; }}"), RELEASE);
    assert_in_order(&text, &["_3 = _2;", "= to()", " + _3;"]);
    let text = blocks("fn f(p: *i32) { let mut q = p; q[{ q = p; 1 }] = 2; }", RELEASE);
    assert_in_order(&text, &["_3 = _2;", "_2 = _1;", "offset(_3, 1_isize)", ") = 2_i32;"]);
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
    body.blocks[BlockId::ENTRY].statements[0].kind =
        StatementKind::Assign { target: Slot::RETURN.into(), value };
}

fn set_terminator(body: &mut Body, kind: TerminatorKind) {
    body.blocks[BlockId::ENTRY].terminator.kind = kind;
}

#[test]
fn verifier_catches_wrong_types_and_bad_blocks() {
    type Change = fn(&mut Body);
    let changes: [(Change, &str); 9] = [
        (|body| set_value(body, Rvalue::Use(Operand::Bool(true))), "Bool"),
        (|body| set_terminator(body, TerminatorKind::Goto(BlockId::from_index(9))), "bb9"),
        (|body| set_value(body, Rvalue::Use(Operand::Copy(Slot::from_index(7).into()))), "_7"),
        (|body| set_value(body, Rvalue::Use(Operand::Int(300, TypeId::U8))), "300"),
        (
            |body| {
                let cond = Operand::Copy(Slot::from_index(1).into());
                set_terminator(
                    body,
                    TerminatorKind::If { cond, then: BlockId::ENTRY, otherwise: BlockId::ENTRY },
                );
            },
            "Bool",
        ),
        (
            |body| {
                let (callee, target, next) = (FnId::from_index(0), Slot::RETURN.into(), BlockId::ENTRY);
                set_terminator(body, TerminatorKind::Call { callee, args: vec![], target, next });
            },
            "argument",
        ),
        (|body| body.param_count = 5, "parameter"),
        (
            |body| {
                body.projections.push(Projection::Deref);
                let place = Place { slot: Slot::from_index(1), path: Path { start: 0, len: 1 } };
                set_value(body, Rvalue::Use(Operand::Copy(place)));
            },
            "takes the step Deref from Int(I32)",
        ),
        (
            |body| {
                let place = Place { slot: Slot::from_index(1), path: Path { start: 3, len: 1 } };
                set_value(body, Rvalue::Use(Operand::Copy(place)));
            },
            "path",
        ),
    ];
    for (change, want) in changes {
        let mut built = built("fn f(a: i32) -> i32 { a + 1 }", RELEASE);
        change(built.program.fns[FnId::from_index(0)].body.as_mut().unwrap());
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

const POINT: &str = "struct P { x: i32, y: i32 }
    impl P {
        fn new() -> P { P { x: 1, y: 2 } }
        fn sum(self, n: i32) -> i32 { self.x }
        fn see(*const self) -> i32 { self.x }
        fn grow(*self, n: i32) { self.x += n; }
    }";

/// The steps in the only block of a function, one line each.
fn steps(function: &str) -> Vec<String> {
    let text = blocks(&format!("{POINT} {function}"), RELEASE);
    let lines = text.lines().map(str::trim);
    lines
        .filter(|line| !line.is_empty() && !line.starts_with("bb") && *line != "}")
        .map(String::from)
        .collect()
}

#[test]
fn structs_are_built_in_place() {
    let new = steps("fn f(a: i32) -> P { P { y: a, x: 1 } }");
    assert_eq!(new, ["_0.1 = _1;", "_0.0 = 1_i32;", "return;"], "in the order of the source");
    let nested = steps("fn f(a: i32) { let t = ((a, 2), P { x: 3, y: a }); }");
    let want = ["_2.0.0 = _1;", "_2.0.1 = 2_i32;", "_2.1.0 = 3_i32;", "_2.1.1 = _1;", "return;"];
    assert_eq!(nested, want);
    let dropped = steps("fn f() { P { x: 1, y: P::new().y }; }");
    assert_eq!(dropped, ["_1 = P::new() -> bb1;", "return;"]);
}

#[test]
fn a_variable_keeps_its_old_value_until_the_new_one_is_complete() {
    let start = "let mut p = P::new();";
    let through_temporary = ["_2.0 = _1.1;", "_2.1 = _1.0;", "_1 = _2;", "return;"];
    for value in ["P { x: p.y, y: p.x }", "{ P { x: p.y, y: p.x } }"] {
        let steps = steps(&format!("fn f() {{ {start} p = {value}; }}"));
        assert_eq!(steps[1..], through_temporary, "{value}");
    }
    let chosen = steps("fn f(a: bool) { let mut t = (1, 2); t = if a { (t.1, t.0) } else { t }; }");
    assert_eq!(chosen.last().unwrap(), "return;");
    assert!(chosen.contains(&"_3.0 = _2.1;".into()) && chosen.contains(&"_2 = _3;".into()), "{chosen:?}");
    let behind_pointer = steps("fn f(p: *P) { *p = P { x: p.y, y: p.x }; }");
    assert_eq!(behind_pointer, ["_2.0 = (*_1).1;", "_2.1 = (*_1).0;", "(*_1) = _2;", "return;"]);
}

#[test]
fn results_go_straight_to_variables_that_nobody_else_can_reach() {
    assert_eq!(steps("fn f() { let mut p = P::new(); p = P::new(); }")[1], "_1 = P::new() -> bb2;");
    let reachable = steps("fn f() { let mut p = P::new(); let q = &p; p = P::new(); }");
    assert_eq!(reachable[2..4], ["_3 = P::new() -> bb2;", "_1 = _3;"]);
    let field = steps("fn f() { let t = (P::new(), 1); }");
    assert_eq!(field[0], "_1.0 = P::new() -> bb1;");
}

#[test]
fn fields_and_pointers() {
    for (function, want) in [
        ("fn f(p: P) -> i32 { p.y }", "_0 = _1.1;"),
        ("fn f(p: *P) -> i32 { p.y }", "_0 = (*_1).1;"),
        ("fn f(p: ***P) -> i32 { p.y }", "_0 = (*(*(*_1))).1;"),
        ("fn f(t: (i32, *(bool, P))) -> i32 { t.1.1.x }", "_0 = (*_1.1).1.0;"),
        ("fn f(p: *P) -> *i32 { &p.y }", "_0 = &(*_1).1;"),
        ("fn f(p: *P) -> *P { &*p }", "_0 = _1;"),
        ("fn f(p: *P) { p.y = 1; }", "(*_1).1 = 1_i32;"),
        ("fn f(p: *P) { p.y += p.x; }", "(*_1).1 = (*_1).1 + (*_1).0;"),
    ] {
        assert_eq!(steps(function)[0], want, "{function}");
    }
}

#[test]
fn how_methods_get_their_value() {
    for (function, want) in [
        ("fn f(p: P) { p.sum(3); }", &["_2 = P::sum(_1, 3_i32) -> bb1;"][..]),
        ("fn f(p: *P) { p.sum(3); }", &["_2 = P::sum((*_1), 3_i32) -> bb1;"]),
        ("fn f(p: P) { p.see(); }", &["_2 = &_1;", "_3 = P::see(_2) -> bb1;"]),
        (
            "fn f(p: *P) { p.see(); p.grow(1); }",
            &["_2 = P::see(_1) -> bb1;", "_3 = P::grow(_1, 1_i32) -> bb2;"],
        ),
        ("fn f(p: **P) { p.grow(1); }", &["_2 = P::grow((*_1), 1_i32) -> bb1;"]),
        ("fn f(t: *(P, P)) { t.1.grow(1); }", &["_2 = &(*_1).1;", "_3 = P::grow(_2, 1_i32) -> bb1;"]),
        ("fn f() { P::new().see(); }", &["_1 = P::new() -> bb1;", "_2 = &_1;", "_3 = P::see(_2) -> bb2;"]),
        ("fn f(p: P) { P::sum(p, 1); }", &["_2 = P::sum(_1, 1_i32) -> bb1;"]),
    ] {
        assert_eq!(steps(function)[..want.len()], *want, "{function}");
    }
}

#[test]
fn values_are_read_before_later_changes() {
    let start = "fn f(q: P) -> i32 { let mut p = P::new();";
    for (value, want) in [
        ("p.x + { p.x = 5; 1 }", &["_3 = _2.0;", "_2.0 = 5_i32;", "_0 = _3 + 1_i32;"][..]),
        ("p.sum({ p.x = 5; 1 })", &["_3 = _2;", "_2.0 = 5_i32;", "_0 = P::sum(_3, 1_i32) -> bb2;"]),
        ("{ p.grow({ p.x = 5; 1 }); 0 }", &["_3 = &_2;", "_2.0 = 5_i32;", "_4 = P::grow(_3, 1_i32) -> bb2;"]),
        ("q.x + { p.x = 5; 1 }", &["_2.0 = 5_i32;", "_0 = _1.0 + 1_i32;"]),
    ] {
        assert_eq!(steps(&format!("{start} {value} }}"))[1..=want.len()], *want, "{value}");
    }
}

#[test]
fn members_of_what_never_finishes() {
    for body in [
        "({ return; }).x;",
        "({ return; }).sum(1);",
        "P { x: 1, y: return };",
        "P::new().sum(return);",
        "let t = (1, return, 2);",
        "(return, 1).1;",
        "P { x: return, y: 1 }.grow(2);",
    ] {
        built(&format!("{POINT} fn f() {{ {body} }}"), DEBUG);
    }
}

#[test]
fn the_verifier_knows_fields_and_temporaries() {
    let source = format!("{POINT} fn same(p: P, n: i32) -> P {{ p }} fn f(p: P) {{ same(P::new(), p.x); }}");
    let problem = |change: fn(&mut Body)| {
        let mut built = built(&source, RELEASE);
        let last = built.program.fns.len() - 1;
        change(built.program.fns[FnId::from_index(last)].body.as_mut().unwrap());
        verify(&built.program, &built.typed.types).unwrap_err()
    };
    assert!(problem(|body| body.projections[0] = Projection::Field(2)).contains("takes the step Field(2)"));
    assert!(problem(|body| body.projections[0] = Projection::Deref).contains("takes the step Deref"));
    let used_twice = [
        problem(|body| {
            let value = Rvalue::Use(Operand::Copy(Slot::from_index(2).into()));
            let kind = StatementKind::Assign { target: Slot::from_index(1).into(), value };
            let span = body.blocks[BlockId::ENTRY].terminator.span;
            body.blocks[BlockId::ENTRY].statements.push(Statement { kind, span });
        }),
        // The function would write its result over its own argument.
        problem(|body| {
            for block in body.blocks.iter_mut() {
                if let TerminatorKind::Call { target, .. } = &mut block.terminator.kind {
                    *target = Slot::from_index(2).into();
                }
            }
        }),
    ];
    for problem in used_twice {
        assert!(problem.contains("_2 is passed to a function, but also used elsewhere"), "{problem}");
    }
}

#[test]
fn code_after_a_return_takes_no_addresses() {
    let built = built(&format!("{POINT} fn f() {{ (return as *P).grow(1); }}"), RELEASE);
    let body = built.program.fns.iter().last().unwrap().body.as_ref().unwrap();
    assert!(!body.slots[Slot::RETURN].address_taken);
}
