use crust_diagnostics::Code::{E0303, E0307};
use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_hir::lower;
use crust_resolve::{FnId, resolve};
use crust_source::{Id, IdVec, Interner, SourceMap};
use crust_syntax::{lex, parse, with_deep_stack};
use crust_typeck::{TypeId, Typed, check};

use crate::*;

pub(crate) const DEBUG: BuildOptions = BuildOptions { checks: true };
pub(crate) const RELEASE: BuildOptions = BuildOptions { checks: false };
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
    let files = crust_source::IdVec::from_iter([Some(parse(&tokens, &names, &mut out))]);
    let tree = crust_resolve::ModuleTree::single_file(id);
    let resolutions = resolve(&tree, &files, &names, &mut out);
    let hir = lower(&tree, &files, &resolutions, &names, &mut out);
    let typed = check(&hir, &names, &mut out);
    let errors = out.into_sorted();
    assert!(errors.is_empty(), "{source}: {errors:?}");
    let program = build(&hir, &typed, &names, options);
    assert_eq!(verify(&program, &typed.types), Ok(()), "{source}");
    Built { program, typed, names }
}

pub(crate) fn built(source: &str, options: BuildOptions) -> Built {
    let mut built = unsimplified(source, options);
    simplify(&mut built.program);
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
    assert_eq!(count("fn f(a: i32, b: i32) -> i32 { a / b }", DEBUG), 2, "zero, and the smallest / -1");
    assert_eq!(count("fn f(a: u32, b: u32) -> u32 { a % b }", DEBUG), 1);
    assert_eq!(count("fn f(a: i32, b: i32) -> i32 { a / b % b }", RELEASE), 0);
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
        if _3 -> bb2 else bb4;
    }

    bb2: {
        _4 = _2 == 5_i32;
        if _4 -> bb4 else bb3;
    }

    bb3: {
        _2 = _2 + 1_i32;
        goto -> bb1;
    }

    bb4: {
        _0 = _2;
        return;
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
        "*(return as *i32)",
        "(return as *i32)[0]",
        "p[return]",
        "&*(return as *i32)",
        "*(return as *i32) = 1",
        "*(return as *i32) += 1",
        "*(return as *i32) <<= 1",
        "(return as *i32)[0] = 1",
        "(return as *i32)[0] += 1",
        "(return as *i32)[0] /= 2",
        "p[return] += 1",
        "**(return as **i32) += 1",
        "(return as **i32)[0][1] += 1",
        "p + (return as isize)",
        "p - (return as isize)",
        "(return as i32) + 1",
        "(return as i32) << 1",
        "1 + (return as i32)",
        "-(return as i32)",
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
    assert!(!text.contains("_1"), "{text}");
    let text = blocks("fn f(a: i32) { 7 / a; }", DEBUG);
    assert!(!text.contains("7_i32 / _1"), "{text}");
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
        ("*i32", "p - -9223372036854775808isize", vec!["_0 = offset(_1, -9223372036854775808_isize);"]),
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
    let built = built("fn f(a: i32, b: i32) -> i32 { a / b }", DEBUG);
    let graph = print_graph(&built.program, &built.typed.types, &built.names);
    assert!(graph.contains("\"f.bb0\" -> \"f.bb1\""), "{graph}");
    assert!(graph.contains("\\\"division by zero\\\""), "{graph}");
}

#[test]
fn the_example_in_the_documentation_is_right() {
    let page = include_str!("../../../docs/compiler/mir.md");
    let example = page.split_once("## Example").unwrap().1;
    let blocks: Vec<&str> = example.split("```").collect();
    assert_eq!(mir(blocks[1].strip_prefix("crust\n").unwrap(), DEBUG), blocks[3].strip_prefix('\n').unwrap());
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
        "({ return; P::new() }).x;",
        "({ return; P::new() }).sum(1);",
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
            body.blocks[BlockId::ENTRY].statements.push(Statement { kind, span, scope: ScopeId::FUNCTION });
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

/// The lines of all blocks, without the names of the blocks and the last `return`.
fn all_steps(source: &str) -> Vec<String> {
    all_steps_in(source, RELEASE)
}

fn all_steps_in(source: &str, options: BuildOptions) -> Vec<String> {
    let text = blocks(source, options);
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty() && *line != "}");
    lines.filter(|line| !line.ends_with(": {") && *line != "return;").map(String::from).collect()
}

#[test]
fn a_value_in_an_array_is_checked_and_used_in_place() {
    for (function, want) in [
        ("fn f(a: [i32; 3]) -> i32 { a[2] }", &["_0 = _1[2];"][..]),
        (
            "fn f(a: [i32; 3], i: usize) -> i32 { a[i] }",
            &[
                "_3 = _2 < 3_usize;",
                "assert _3, \"index _2 is out of bounds for length 3_usize\" -> bb1;",
                "_0 = _1[_2];",
            ],
        ),
        (
            // Type checking reports this where it could run.
            "fn f(a: [i32; 3]) { if 1 > 2 { a[3]; } }",
            &[
                "_2 = 1_i32 > 2_i32;",
                "if _2 -> bb1 else bb2;",
                "_3 = 3_usize;",
                "_4 = _3 < 3_usize;",
                "assert _4, \"index _3 is out of bounds for length 3_usize\" -> bb2;",
            ],
        ),
        ("fn f(p: *[i32; 3]) { p[1] = 5; }", &["(*_1)[1] = 5_i32;"]),
        ("fn f(p: *([i32; 3], u8)) { p.0[1] /= 5; }", &["(*_1).0[1] = (*_1).0[1] / 5_i32;"]),
        ("fn f(a: [[i32; 3]; 2]) -> i32 { a[1][0] }", &["_0 = _1[1][0];"]),
        (
            "fn f(s: *const [i32], i: usize) -> i32 { s[i] }",
            &[
                "_3 = len(_1);",
                "_4 = _2 < _3;",
                "assert _4, \"index _2 is out of bounds for length _3\" -> bb1;",
                "_5 = pointer(_1);",
                "_6 = offset(_5, _2);",
                "_0 = (*_6);",
            ],
        ),
    ] {
        assert_eq!(all_steps_in(function, DEBUG), want, "{function}");
    }
}

#[test]
fn an_index_is_read_before_later_changes() {
    for (body, want) in [
        (
            "let mut i = n; a[i] + { i = 100; 0 }",
            &["_5 = _4;", "_6 = _5 < 3_usize;", "_4 = 100_usize;", "_1[_5]"][..],
        ),
        // The pointer that leads to the array is read before the index is worked out.
        ("let mut p = &a; p[{ p = q; n }]", &["_4 = &_1;", "_5 = _4;", "_4 = _3;", "(*_5)[_2]"]),
        ("let mut t = (&a, 1); t.0[{ t.0 = q; n }]", &["_5 = _4.0;", "_4.0 = _3;", "(*_5)[_2]"]),
        ("let mut s = &a[..]; s[{ s = &q[..]; n }]", &["_6 = _4;", "len(_6)", "pointer(_6)"]),
        ("let mut b = a; b[{ b = [0; 3]; n }]", &["_4 = _1;", "_4 = [0_i32; 3];", "_4[_2]"]),
    ] {
        let source = format!("fn f(a: [i32; 3], n: usize, q: *[i32; 3]) -> i32 {{ {body} }}");
        assert_in_order(&all_steps_in(&source, DEBUG).join("\n"), want);
    }
}

#[test]
fn new_arrays_are_built_in_place() {
    for (body, want) in [
        ("let a = [n, 2];", &["_2[0] = _1;", "_2[1] = 2_i32;"][..]),
        ("let a = [(n, 1)];", &["_2[0].0 = _1;", "_2[0].1 = 1_i32;"]),
        ("let a = [n; 100];", &["_2 = [_1; 100];"]),
        ("let a = [[0u8; 4]; 2];", &["_3 = [0_u8; 4];", "_2 = [_3; 2];"]),
        // The old values are needed until the new array is complete.
        (
            "let mut a = [n, 2]; a = [a[1], a[0]];",
            &["_2[0] = _1;", "_2[1] = 2_i32;", "_3[0] = _2[1];", "_3[1] = _2[0];", "_2 = _3;"],
        ),
        ("let mut a = [n, 2]; a = [a[1]; 2];", &["_3 = [_2[1]; 2];", "_2 = _3;"]),
    ] {
        assert_in_order(&all_steps(&format!("fn f(n: i32) {{ {body} }}")).join("\n"), want);
    }
}

#[test]
fn parts_of_slices_are_checked() {
    for (function, want) in [
        (
            "fn f(a: *[i32; 3]) -> *[i32] { &a[1..] }",
            &["_2 = _1 as *i32;", "_3 = offset(_2, 1_usize);", "_0 = slice(_3, 2_usize);"][..],
        ),
        (
            "fn f(s: *[i32], a: usize, b: usize) -> *[i32] { &s[a..b] }",
            &[
                "_4 = len(_1);",
                "_5 = _2 <= _3;",
                "assert _5, \"range start _2 is after its end _3\" -> bb1;",
                "_6 = _3 <= _4;",
                "assert _6, \"range end _3 is out of bounds for length _4\" -> bb2;",
                "_7 = pointer(_1);",
                "_8 = offset(_7, _2);",
                "_9 = _3 - _2;",
                "_0 = slice(_8, _9);",
            ],
        ),
        (
            "fn f(s: *[i32], a: usize) -> *[i32] { &s[a..] }",
            &[
                "_3 = len(_1);",
                "_4 = _2 <= _3;",
                "assert _4, \"range start _2 is after its end _3\" -> bb1;",
                "_5 = pointer(_1);",
                "_6 = offset(_5, _2);",
                "_7 = _3 - _2;",
                "_0 = slice(_6, _7);",
            ],
        ),
        // Nobody knows how many values a pointer leads to.
        ("fn f(p: *i32, n: usize) -> *[i32] { &p[0..n] }", &["_0 = slice(_1, _2);"]),
        (
            "fn f(t: str, a: usize) -> str { &t[a..] }",
            &[
                "_3 = len(_1);",
                "_4 = _2 <= _3;",
                "assert _4, \"range start _2 is after its end _3\" -> bb1;",
                "_5 = is_char_start(_1, _2);",
                "assert _5, \"byte _2 is inside a character of a text with _3 bytes\" -> bb2;",
                "_6 = pointer(_1);",
                "_7 = offset(_6, _2);",
                "_8 = _3 - _2;",
                "_0 = slice(_7, _8);",
            ],
        ),
        ("fn f(t: str) -> str { &t[..] }", &["_2 = len(_1);", "_3 = pointer(_1);", "_0 = slice(_3, _2);"]),
    ] {
        assert_eq!(all_steps_in(function, DEBUG), want, "{function}");
    }
}

#[test]
fn release_builds_trust_every_index_and_range() {
    for (function, want) in [
        ("fn f(a: [i32; 3], i: usize) -> i32 { a[i] }", &["_0 = _1[_2];"][..]),
        (
            "fn f(s: *const [i32], i: usize) -> i32 { s[i] }",
            &["_3 = pointer(_1);", "_4 = offset(_3, _2);", "_0 = (*_4);"],
        ),
        // The index is still the one from before the change.
        (
            "fn f(a: [i32; 3], n: usize) -> i32 { let mut i = n; a[i] + { i = 100; 0 } }",
            &["_3 = _2;", "_4 = _3;", "_3 = 100_usize;", "_0 = _1[_4] + 0_i32;"],
        ),
        (
            "fn f(p: *i32, a: usize, b: usize) -> *[i32] { &p[a..b] }",
            &["_4 = offset(_1, _2);", "_5 = _3 - _2;", "_0 = slice(_4, _5);"],
        ),
        (
            "fn f(s: *[i32], a: usize, b: usize) -> *[i32] { &s[a..b] }",
            &[
                "_4 = len(_1);",
                "_5 = pointer(_1);",
                "_6 = offset(_5, _2);",
                "_7 = _3 - _2;",
                "_0 = slice(_6, _7);",
            ],
        ),
        (
            "fn f(t: str, a: usize) -> str { &t[a..] }",
            &[
                "_3 = len(_1);",
                "_4 = pointer(_1);",
                "_5 = offset(_4, _2);",
                "_6 = _3 - _2;",
                "_0 = slice(_5, _6);",
            ],
        ),
    ] {
        assert_eq!(all_steps(function), want, "{function}");
    }
}

#[test]
fn a_pointer_to_an_array_becomes_a_slice() {
    let start =
        "fn g(s: *const [i32]) { } fn get() -> *[i32; 2] { panic!(\"no\") } struct S { p: *[i32; 2] }";
    for (body, want) in [
        ("g(p);", &["_4 = slice(_1, 2_usize);", "g(_4)"][..]),
        (
            "g(&[4, 5]);",
            &["_5[0] = 4_i32;", "_5[1] = 5_i32;", "_4 = &_5;", "_6 = slice(_4, 2_usize);", "g(_6)"],
        ),
        ("g(get());", &["_4 = get()", "_5 = slice(_4, 2_usize);", "g(_5)"]),
        ("g(s.p);", &["_4 = slice(_2.0, 2_usize);"]),
        ("let t: *[i32] = p;", &["_4 = slice(_1, 2_usize);"]),
        ("let t = p as *[i32];", &["_4 = slice(_1, 2_usize);"]),
        (
            "let t: *[i32] = if b { p } else { s.p };",
            &["_4 = slice(_1, 2_usize);", "_4 = slice(_2.0, 2_usize);"],
        ),
        ("let t: (*const [i32], u8) = (p, 1);", &["_4.0 = slice(_1, 2_usize);"]),
    ] {
        let source = format!("{start} fn f(p: *[i32; 2], s: S, b: bool) {{ {body} }}");
        assert_in_order(&all_steps(&source).join("\n"), want);
    }
}

#[test]
fn functions_of_arrays_slices_and_text() {
    for (function, want) in [
        ("fn f(a: [i32; 3]) -> usize { a.len() }", &["_0 = 3_usize;"][..]),
        ("fn f(p: *[i32; 3]) -> usize { p.len() }", &["_0 = 3_usize;"]),
        ("const A: [i32; 3] = [1, 2, 3]; fn f() -> usize { A.len() }", &["_0 = 3_usize;"]),
        ("fn f(p: **[i32; 3]) -> usize { (*p).len() }", &["_0 = 3_usize;"]),
        ("fn f(s: *[i32]) -> usize { s.len() }", &["_0 = len(_1);"]),
        ("fn f(s: str) -> usize { s.len() }", &["_0 = len(_1);"]),
        ("fn f(a: [i32; 3]) -> *const i32 { a.as_ptr() }", &["_2 = &_1;", "_0 = _2;"]),
        ("fn f(p: *[i32; 3]) -> *i32 { p.as_ptr() }", &["_2 = _1 as *i32;", "_0 = _2;"]),
        ("fn f(s: str) -> *const u8 { s.as_ptr() }", &["_2 = pointer(_1);", "_0 = _2;"]),
        ("fn f(s: str) -> *const [u8] { s.as_bytes() }", &["_0 = _1 as *const [u8];"]),
        (
            "fn f(s: *[i32], i: usize) -> *i32 { s.get_unchecked(i) }",
            &["_3 = pointer(_1);", "_0 = offset(_3, _2);"],
        ),
    ] {
        assert_eq!(all_steps(function), want, "{function}");
    }
}

#[test]
fn characters_and_text() {
    for (function, want) in [
        ("fn f() -> char { '\\n' }", "_0 = '\\n';"),
        ("fn f() -> str { \"a\\\"b\" }", "_0 = \"a\\\"b\";"),
        ("fn f() -> *const u8 { c\"hi\" }", "_0 = c\"hi\";"),
        ("fn f(c: char) -> u32 { c as u32 }", "_0 = _1 as u32;"),
        ("fn f(b: u8) -> char { b as char }", "_0 = _1 as char;"),
        ("fn f(a: char, b: char) -> bool { a < b }", "_0 = _1 < _2;"),
        ("fn f(a: str, b: str) -> bool { a == b }", "_0 = text_equal(_1, _2);"),
        ("fn f(a: str, b: str) -> bool { a != b }", "_0 = !_3;"),
        ("fn f() { panic!(\"no \\\"way\\\"\"); }", "panic \"no \\\"way\\\"\";"),
    ] {
        assert_eq!(all_steps(function).last().unwrap(), want, "{function}");
    }
    assert_eq!(all_steps("fn f() -> i32 { panic!(\"no\"); 1 }"), ["panic \"no\";"]);
}

#[test]
fn which_uses_take_the_address_of_an_array() {
    for (body, want) in [
        ("&a;", true),
        ("&a[1];", true),
        ("&a[1..];", true),
        ("a.as_ptr();", true),
        ("a.get_unchecked(1);", true),
        ("&t.0[0][1];", true),
        ("&t.0[0][..];", true),
        ("a[1];", false),
        ("a.len();", false),
        ("a[a.len() - 1] = a[0];", false),
        ("p[1] = 1; &p[1]; &p[..]; p.as_ptr();", false),
        ("&s[1]; &s[..]; s.as_ptr();", false),
    ] {
        let built = built(
            &format!(
                "fn f(p: *[i32; 2], s: *[i32]) {{ let mut a = [1, 2]; let mut t = ([a], 1); while true {{ {body} }} }}"
            ),
            RELEASE,
        );
        let slots = &built.program.fns[FnId::from_index(0)].body.as_ref().unwrap().slots;
        let taken = slots.iter().any(|slot| slot.name.is_some() && slot.address_taken);
        assert_eq!(taken, want, "{body}");
    }
}

#[test]
fn arrays_need_a_value_before_they_are_used() {
    for (body, count) in [
        ("let mut a: [i32; 2]; a[0] = 1;", 1),
        ("let a: [i32; 2]; a[0];", 1),
        ("let a: [i32; 2]; &a[..];", 1),
        ("let a: [i32; 2]; a.as_ptr();", 1),
        ("let a: [i32; 2]; a = [1, 2]; a[0];", 0),
        ("let s: *[i32]; s[0];", 1),
        ("let i: usize; [1, 2][i];", 1),
    ] {
        assert_eq!(check_errors(&format!("fn f() {{ {body} }}")).len(), count, "{body}");
    }
}

#[test]
fn parts_of_what_never_finishes() {
    for body in [
        "[1, return, 2];",
        "[return; 3];",
        "a[return];",
        "s[return];",
        "p[return];",
        "s[{ return; 0 }] = 1;",
        "&a[return..];",
        "&s[0..return];",
        "&t[return..1];",
        "a.get_unchecked(return);",
        "(return as *[i32])[0];",
        "(return as *[i32]).len();",
        "&(return as *[i32; 2])[..];",
        "t == (return as str);",
        "take(return as *[i32; 2]);",
        "a = [return; 2];",
        "panic!(\"no\");",
    ] {
        let start = "fn take(s: *[i32]) { } fn f(p: *i32, s: *[i32], t: str) { let mut a = [1, 2];";
        built(&format!("{start} {body} }}"), DEBUG);
    }
}

/// Removing blocks leaves steps behind that no place uses any more.
#[test]
fn the_verifier_ignores_steps_that_nothing_uses() {
    let mut built = built("fn f(a: [i32; 2], i: usize) -> i32 { a[i] }", RELEASE);
    let body = built.program.fns[FnId::from_index(0)].body.as_mut().unwrap();
    body.projections.push(Projection::Index(Slot::from_index(99)));
    assert_eq!(verify(&built.program, &built.typed.types), Ok(()));
}

#[test]
fn the_verifier_knows_counters() {
    let mut built = built("fn f(a: bool, n: i32) { for i in 0..n { } }", RELEASE);
    let body = built.program.fns[FnId::from_index(0)].body.as_mut().unwrap();
    let flag = Operand::Copy(Slot::from_index(1).into());
    for statement in body.blocks.iter_mut().flat_map(|block| &mut block.statements) {
        if let StatementKind::Assign { value: Rvalue::Next(counter), .. } = &mut statement.kind {
            *counter = flag;
        }
    }
    assert!(verify(&built.program, &built.typed.types).unwrap_err().contains("counts on from Bool"));
}

#[test]
fn the_verifier_knows_arrays_and_slices() {
    let source = "fn f(a: [i32; 2], s: *[i32], i: usize) -> i32 { let t = [a[1]; 3]; s[i] }";
    let problem = |change: fn(&mut Body)| {
        let mut built = built(source, RELEASE);
        change(built.program.fns[FnId::from_index(0)].body.as_mut().unwrap());
        verify(&built.program, &built.typed.types).unwrap_err()
    };
    let step = |step: Projection| {
        let mut built = built(source, RELEASE);
        built.program.fns[FnId::from_index(0)].body.as_mut().unwrap().projections[0] = step;
        verify(&built.program, &built.typed.types).unwrap_err()
    };
    for (error, want) in [
        (step(Projection::Element(2)), "takes the step Element(2)"),
        (step(Projection::Index(Slot::from_index(1))), "Array"),
        (step(Projection::Index(Slot::from_index(99))), "_99 doesn't exist"),
        (problem(|body| set_value(body, Rvalue::Len(Operand::Copy(Slot::from_index(1).into())))), "Array"),
        (problem(|body| set_value(body, Rvalue::Repeat(Operand::Int(0, TypeId::I32), 2))), "Int(I32)"),
        (
            problem(|body| {
                let slice = Operand::Copy(Slot::from_index(2).into());
                set_value(body, Rvalue::TextEqual(slice, slice));
            }),
            "Slice",
        ),
        (
            problem(|body| {
                let (index, len) = (Operand::Bool(true), Operand::Int(1, TypeId::USIZE));
                let kind = TerminatorKind::Assert {
                    cond: index,
                    expected: true,
                    panic: PanicKind::Index { index, len },
                    next: BlockId::ENTRY,
                };
                set_terminator(body, kind);
            }),
            "Bool",
        ),
    ] {
        assert!(error.contains(want), "{error}");
    }
}

const V: &str = "enum V { Null, Number(f64), Pair { a: i32, b: i32 } }";

#[test]
fn a_match_on_an_enum_is_one_switch() {
    let source = format!(
        "{V} fn f(v: V) -> f64 {{ match v {{
            V::Null => 0.0, V::Number(n) => n, V::Pair {{ a: 0, .. }} => 1.0, V::Pair {{ a, .. }} => a as f64
        }} }}"
    );
    let want = r"
    bb0: {
        _4 = variant(_1);
        switch _4 { 0 -> bb1, 1 -> bb2, 2 -> bb3, else bb7 };
    }

    bb1: {
        _0 = 0.0_f64;
        goto -> bb6;
    }

    bb2: {
        _2 = (_1 as Number).0;
        _0 = _2;
        goto -> bb6;
    }

    bb3: {
        switch (_1 as Pair).0 { 0 -> bb4, else bb5 };
    }

    bb4: {
        _0 = 1.0_f64;
        goto -> bb6;
    }

    bb5: {
        _3 = (_1 as Pair).0;
        _0 = _3 as f64;
        goto -> bb6;
    }

    bb6: {
        return;
    }

    bb7: {
        unreachable;
    }
";
    assert_eq!(blocks(&source, RELEASE).trim_end(), want.trim_start_matches('\n').trim_end());
    let text = mir(&source, DEBUG);
    assert_eq!((text.matches("variant(").count(), text.matches("if ").count()), (1, 0));
}

#[test]
fn enums_are_built_in_place() {
    let steps = |body: &str| steps(&format!("{V} fn f(n: f64) -> V {{ {body} }}"));
    assert_eq!(steps("V::Null"), ["variant(_0) = Null;", "return;"]);
    assert_eq!(steps("V::Number(n)"), ["(_0 as Number).0 = _1;", "variant(_0) = Number;", "return;"]);
    assert_eq!(
        steps("V::Pair { b: 2, a: 1 }"),
        ["(_0 as Pair).1 = 2_i32;", "(_0 as Pair).0 = 1_i32;", "variant(_0) = Pair;", "return;"]
    );
    let changes = steps("let mut v = V::Null; v = V::Number(n); v = V::Null; v");
    assert_eq!(
        changes,
        [
            "variant(_2) = Null;",
            "(_3 as Number).0 = _1;",
            "variant(_3) = Number;",
            "_2 = _3;",
            "variant(_2) = Null;",
            "_0 = _2;",
            "return;"
        ],
        "the old value stays until the new one is complete"
    );
}

/// How often each of these texts appears in the MIR of a function `f` with this parameter.
fn count_in_match(ty: &str, arms: &str, texts: [&str; 4]) -> [usize; 4] {
    let source = format!("{V} fn f(v: {ty}, g: bool) -> i32 {{ match v {{ {arms} }} }}");
    let text = blocks(&source, RELEASE);
    texts.map(|part| text.matches(part).count())
}

#[test]
fn what_tests_a_match_makes() {
    for (ty, arms, want) in [
        ("i32", "1 => 1, 2 | 3 => 2, 5..=9 => 3, _ => 4", [1, 0, 0, 0]),
        ("i32", "_ => 1", [0, 0, 0, 0]),
        ("i32", "0..=1000 => 1, _ => 2", [0, 1, 1, 1]),
        ("u32", "0..=1000 => 1, _ => 2", [0, 1, 0, 1]),
        ("u8", "0..=99 => 1, 100..=255 => 2", [0, 2, 1, 1]),
        ("u8", "0..=255 => 1", [0, 0, 0, 0]),
        ("char", "'a'..='z' | '_' => 1, '\\u{1000}'..='\\u{10ffff}' => 2, _ => 3", [1, 1, 1, 0]),
        ("bool", "true => 1, false => 2", [1, 0, 0, 0]),
        ("f64", "1.5 => 1, 2.5 => 2, _ => 3", [0, 2, 0, 0]),
        ("str", "\"a\" => 1, \"b\" => 2, _ => 3", [0, 2, 0, 0]),
        // The rows with the same range share one test.
        ("(i32, i32)", "(0..=99, 1) => 1, (0..=99, 2) => 2, _ => 3", [1, 1, 1, 1]),
        ("(i32, i32)", "(1, 1) => 1, (2, 1) => 2, (1, 2) => 3, _ => 4", [3, 0, 0, 0]),
        // The second arm fits both variants, so what comes after it is tested afresh.
        ("V", "V::Null => 1, _ if g => 2, V::Number(_) => 3, V::Pair { .. } => 4", [2, 1, 0, 0]),
        ("V", "V::Null | V::Number(_) => 1, V::Pair { a: 1 | 2, .. } => 2, _ => 3", [2, 0, 0, 0]),
        ("(V, i32)", "(V::Null | V::Number(_), 1) => 1, _ => 2", [2, 0, 0, 0]),
        ("(V, i32)", "(V::Pair { a: n, b: 1 } | V::Pair { b: n, .. }, 1) => n, _ => 2", [3, 0, 0, 0]),
    ] {
        assert_eq!(count_in_match(ty, arms, ["switch", "if ", " >= ", " <= "]), want, "{ty}: {arms}");
    }
}

#[test]
fn guards_go_on_with_the_arms_below() {
    let count = |arms: &str| {
        let source = format!(
            "fn check(p: *i32) -> bool {{ true }}
            fn f(w: (i32, i32), p: *(i32, i32)) -> i32 {{ let mut v = w; {arms} }}"
        );
        assert!(!blocks(&source, RELEASE).contains("the matched value changed"));
        let text = blocks(&source, DEBUG);
        ["= check(", "the matched value changed", "switch"].map(|part| text.matches(part).count())
    };
    let guard = "if check(&v.0)";
    assert_eq!(count(&format!("match w {{ (1, _) {guard} => 1, (1, 2) => 2, _ => 3 }}")), [1, 0, 2]);
    assert_eq!(count(&format!("match v {{ (1, _) {guard} => 1, (1, 2) => 2, _ => 3 }}")), [1, 0, 3]);
    let last = "(-2147483648..=0, _) => 2, (1..=2147483647, _) => 3";
    assert_eq!(count(&format!("match v {{ (1, _) {guard} => 1, {last} }}")), [1, 1, 1]);
    assert_eq!(count(&format!("match w {{ (1, _) {guard} => 1, {last} }}")), [1, 0, 1]);
    assert_eq!(count(&format!("match *p {{ (1, _) {guard} => 1, {last} }}")), [1, 1, 1]);
    // One guard, although it is tried for each alternative.
    let alternatives = "match w { (x, _) | (_, x) if x > 5 && check(&v.0) => x, _ => 3 }";
    assert_eq!(count(alternatives), [1, 0, 1]);
}

#[test]
fn a_let_can_take_a_value_apart() {
    let steps =
        |body: &str| steps(&format!("{V} struct Q {{ x: i32, y: V }} fn f(p: Q, q: *Q) {{ {body} }}"));
    assert_eq!(steps("let Q { x, .. } = p;"), ["_3 = _1.0;", "return;"]);
    assert_eq!(steps("let Q { x, .. } = q;"), ["_3 = &(*_2).0;", "return;"]);
    assert_eq!(steps("let Q { x: &x, .. } = q;"), ["_3 = (*_2).0;", "return;"]);
    assert_eq!(steps("let Q { x: _, y: _ } = *q;"), ["return;"]);
    assert_eq!(steps("let &r = q;"), ["_3 = (*_2);", "return;"]);
    assert_eq!(steps("let (a, (b, _)) = (1, (2, p));")[3..], ["_3 = _5.0;", "_4 = _5.1.0;", "return;"]);
    assert_eq!(steps("let _ = p;"), ["return;"]);
}

#[test]
fn matches_on_what_never_finishes() {
    let source = |body: &str| format!("{V} fn f(v: V) -> i32 {{ {body} }}");
    for body in [
        "match return 1 { 1 => 1, _ => 2 }",
        "let (a, b) = return 1;",
        "let (a, b) = (return 1, 2); a",
        "match (return 1, v) { (_, V::Null) => 1, _ => 2 }",
        "match v { V::Null => return 1, _ => return 2 } 3",
        "match v { _ if return 1 => 1, _ => 2 }",
        "match v { V::Pair { a: n, .. } | V::Pair { b: n, .. } if return n => 1, _ => 2 }",
        "if let V::Null = v { return 1; } else { return 2; }",
        "while let V::Null = v { return 1; } 2",
        "while true { match v { V::Null => break, _ => continue } } 1",
    ] {
        mir(&source(body), DEBUG);
    }
}

#[test]
fn matched_variables_need_a_value() {
    let codes = |body: &str| -> Vec<Code> {
        let errors = check_errors(&format!("{V} fn f(g: bool) {{ {body} }}"));
        errors.iter().map(|error| error.code).collect()
    };
    for (body, want) in [
        ("let v: V; match v { V::Null => { } _ => { } }", vec![E0303]),
        ("let v: V; match v { _ => { } }", vec![E0303]),
        ("let v: V; let _ = v;", vec![E0303]),
        ("let v: (V, i32); if let (_, 1) = v { }", vec![E0303]),
        ("let v: *V; if let V::Null = v { }", vec![E0303]),
        ("let x; match g { true => { x = 1; } false => { } } x;", vec![E0303]),
        ("let x; match g { true => { x = 1; } false => { x = 2; } } x;", vec![]),
        ("let x; match g { true => { x = 1; } false => return } x;", vec![]),
        ("while g { match 1 { n if g => { n; } n => { n; } } let (a, b) = (1, 2); a + b; }", vec![]),
        ("let (a, b) = (1, 2); a = 2;", vec![E0307]),
        ("let (mut a, b) = (1, 2); a = 2;", vec![]),
        ("match 1 { n => { n = 2; } }", vec![E0307]),
        ("let v = V::Null; match v { V::Null => { v = V::Null; } _ => { } }", vec![E0307]),
    ] {
        assert_eq!(codes(body), want, "{body}");
    }
}

#[test]
fn large_matches_have_few_blocks() {
    let count = |source: &str| {
        built(source, RELEASE).program.fns.iter().last().unwrap().body.as_ref().unwrap().blocks.len()
    };
    let arms: String = (0..1000).map(|n| format!("{n} => {n}, ")).collect();
    let blocks = count(&format!("fn f(n: i32) -> i32 {{ match n {{ {arms} _ => 0 }} }}"));
    assert!(blocks < 1010, "{blocks} blocks");
    let ranges: String = (0..1000).map(|n| format!("{}..={} => {n}, ", n * 1000, n * 1000 + 500)).collect();
    let blocks = count(&format!("fn f(n: i32) -> i32 {{ match n {{ {ranges} _ => 0 }} }}"));
    assert!(blocks < 2010, "{blocks} blocks");

    let variants =
        |row: usize| (0..8).map(move |column| format!("E::V{}", row / 6_usize.pow(column % 4) % 6));
    let rows: String = (0..200)
        .map(|row| format!("({}) => {row}, ", variants(row).collect::<Vec<_>>().join(", ")))
        .collect();
    let source = format!(
        "enum E {{ V0, V1, V2, V3, V4, V5 }} fn f(v: (E, E, E, E, E, E, E, E)) -> i32 {{ match v {{ {rows} _ => 0 }} }}"
    );
    let blocks = count(&source);
    assert!(blocks < 200 * 8 * 4, "{blocks} blocks");

    // Alternatives with names, next to each other: they aren't multiplied.
    let columns = 12;
    let ty = vec!["(i32, i32)"; columns].join(", ");
    let parts: Vec<_> = (0..columns).map(|n| format!("((n{n}, 1) | (1, n{n}))")).collect();
    let source = format!("fn f(v: ({ty})) -> i32 {{ match v {{ ({}) => n0, _ => 0 }} }}", parts.join(", "));
    let blocks = count(&source);
    assert!(blocks < columns * 6 * 4, "{blocks} blocks");
}

#[test]
fn the_verifier_knows_enums_and_switches() {
    let source = format!("{V} fn f(v: V, n: u8) -> V {{ match n {{ 1 => v, _ => V::Null }} }}");
    let problem = |change: &dyn Fn(&mut Body)| {
        let mut built = built(&source, RELEASE);
        change(built.program.fns.iter_mut().last().unwrap().body.as_mut().unwrap());
        verify(&built.program, &built.typed.types).unwrap_err()
    };
    type Cases = Vec<(i128, BlockId)>;
    let cases = |body: &mut Body, change: &dyn Fn(&mut Cases)| {
        let TerminatorKind::Switch { cases, .. } = &mut body.blocks[BlockId::ENTRY].terminator.kind else {
            panic!("the first block ends with a switch")
        };
        change(cases);
    };
    let add = |body: &mut Body, target: u32, variant: u32| {
        let target = Slot::from_index(target as usize).into();
        let block = &mut body.blocks[BlockId::ENTRY];
        let kind = StatementKind::SetVariant { target, variant };
        block.statements.push(Statement { kind, span: block.terminator.span, scope: ScopeId::FUNCTION });
    };
    type Change<'a> = &'a dyn Fn(&mut Body);
    let changes: [(Change, &str); 6] = [
        (&|body| cases(body, &|cases| cases.push(cases[0])), "has two cases for 1"),
        (&|body| cases(body, &|cases| cases[0].0 = 256), "has a case for 256"),
        (&|body| cases(body, &|cases| cases[0].1 = BlockId::from_index(99)), "jumps to bb99"),
        (
            &|body| {
                let value = Operand::Copy(Slot::from_index(1).into());
                let otherwise = BlockId::ENTRY;
                set_terminator(body, TerminatorKind::Switch { value, cases: Vec::new(), otherwise });
            },
            "has a switch on Adt",
        ),
        (&|body| add(body, 0, 3), "uses variant 3 of Adt"),
        (&|body| add(body, 2, 0), "uses variant 0 of Int(U8)"),
    ];
    for (change, want) in changes {
        let problem = problem(change);
        assert!(problem.contains(want), "{problem}");
    }
}

const GLOBALS: &str = "struct P { x: i32, y: (bool, char) } enum E { No, Yes(i32) }
    impl P { fn grow(*self) { self.x += 1; } fn x(*const self) -> i32 { self.x } fn new() -> P { P1 } }
    const N: usize = 3; const DEBUG: bool = false; const NAME: str = \"a\"; const HALF: f32 = 0.1;
    const P1: P = P { x: 1, y: (true, 'a') }; const LIST: [i32; N] = [1, 2, 3];
    const BYTES: *const u8 = c\"b\"; const PORT: *u8 = 4096 as *u8;
    static mut COUNT: i32 = 0; static TABLE: [E; 2] = [E::No, E::Yes(2)]; static mut CURRENT: P = P1;
    static ZEROS: [f32; 1000] = [0.5; 1000]; static AT: *const E = &TABLE[1]; const PART: *const [E] = &TABLE[1..]; ";

#[test]
fn values_of_globals_are_printed() {
    let text = mir(GLOBALS, RELEASE);
    let globals: Vec<_> = text.lines().take_while(|line| !line.is_empty()).collect();
    assert_eq!(
        globals,
        [
            "const N: usize = 3;",
            "const DEBUG: bool = false;",
            "const NAME: str = \"a\";",
            "const HALF: f32 = 0.1;",
            "const P1: P = P(1, (true, 'a'));",
            "const LIST: [i32; 3] = [1, 2, 3];",
            "const BYTES: *const u8 = c\"b\";",
            "const PORT: *u8 = 4096;",
            "const PART: *const [E] = slice(&TABLE[1], 1);",
            "static mut COUNT: i32 = 0;",
            "static TABLE: [E; 2] = [No, Yes(2)];",
            "static mut CURRENT: P = P(1, (true, 'a'));",
            "static ZEROS: [f32; 1000] = [0.5; 1000];",
            "static AT: *const E = &TABLE[1];",
        ]
    );
}

#[test]
fn a_very_long_value_is_cut() {
    let mut source = String::from("struct S0; const C0: S0 = S0;");
    for index in 1..100 {
        let last = index - 1;
        source += &format!(
            "struct S{index}(S{last}, S{last}); const C{index}: S{index} = S{index}(C{last}, C{last});"
        );
    }
    let text = mir(&source, RELEASE);
    assert!(text.len() < 200_000, "{}", text.len());
    assert!(text.contains('…'));
    let longest = text.lines().max_by_key(|line| line.len()).unwrap();
    assert_eq!(longest.matches('…').count(), 1, "{longest}");
    assert!(longest.ends_with("…;"), "{longest}");
}

#[test]
fn simple_constants_are_used_like_literals() {
    let code = |body: &str| blocks(&format!("{GLOBALS} fn f(i: usize) {{ {body} }}"), RELEASE);
    assert_in_order(&code("let a = i + N;"), &["_2 = _1 + 3_usize;"]);
    assert_in_order(&code("let a = HALF;"), &["_2 = 0.1_f32;"]);
    assert_in_order(&code("let a = NAME; let b = BYTES;"), &["_2 = \"a\";", "_3 = c\"b\";"]);
    assert_in_order(&code("let a = LIST.len();"), &["_2 = 3_usize;"]);
    let skipped = code("if DEBUG { i / 0; } while DEBUG { } if DEBUG && i > 1 { } ");
    assert_eq!(skipped, "    bb0: {\n        return;\n    }\n");
}

#[test]
fn globals_are_used_through_their_address() {
    let code = |body: &str| blocks(&format!("{GLOBALS} fn f(i: usize) {{ {body} }}"), RELEASE);
    assert_in_order(&code("COUNT = 2;"), &["_2 = &COUNT;", "(*_2) = 2_i32;"]);
    assert_in_order(&code("COUNT += 2;"), &["_2 = &COUNT;", "(*_2) = (*_2) + 2_i32;"]);
    assert_in_order(&code("let a = P1.y.1;"), &["_3 = &P1;", "_2 = (*_3).1.1;"]);
    assert_in_order(&code("let a = LIST[1];"), &["_3 = &LIST;", "_2 = (*_3)[1];"]);
    assert_in_order(&code("let a = LIST[i];"), &["_3 = &LIST;", "_2 = (*_3)[_1];"]);
    assert_in_order(&code("let a = &CURRENT.y;"), &["_3 = &CURRENT;", "_2 = &(*_3).1;"]);
    assert_in_order(&code("let a = &CURRENT;"), &["_3 = &CURRENT;", "_2 = _3;"]);
    assert_in_order(&code("let a = PORT;"), &["_3 = &PORT;", "_2 = (*_3);"]);
    // The function could still read the variable while it writes its result.
    assert_in_order(&code("CURRENT = P::new();"), &["_2 = P::new()", "_3 = &CURRENT;", "(*_3) = _2;"]);
}

#[test]
fn a_method_can_only_change_a_copy_of_a_constant() {
    let code = |body: &str| blocks(&format!("{GLOBALS} fn f() {{ {body} }}"), RELEASE);
    assert_in_order(&code("P1.grow();"), &["_1 = &P1;", "_2 = (*_1);", "_3 = &_2;", "P::grow(_3)"]);
    assert_in_order(&code("P1.x();"), &["_1 = &P1;", "P::x(_1)"]);
    assert_in_order(&code("CURRENT.grow();"), &["_1 = &CURRENT;", "P::grow(_1)"]);
}

#[test]
fn parameters_show_their_restrict() {
    let text = mir(
        "extern \"C\" { fn c(restrict p: *const u8, n: i32); }
        fn f(a: *i32, restrict b: *const [i32], restrict s: str) { }",
        RELEASE,
    );
    assert_in_order(
        &text,
        &[
            "extern fn c(restrict _1: *const u8, _2: i32) -> ();",
            "fn f(_1: *i32, restrict _2: *const [i32], restrict _3: str) -> () {",
        ],
    );
}

#[test]
fn the_verifier_checks_the_values_of_globals() {
    use crust_resolve::StaticId;
    use crust_typeck::{Address, ConstValue};
    for value in [
        ConstValue::Bool(true),
        ConstValue::Aggregate { variant: 0, fields: [ConstValue::Int(1)].into() },
        ConstValue::Aggregate { variant: 1, fields: [ConstValue::Int(1), ConstValue::Unit].into() },
        ConstValue::Aggregate { variant: 0, fields: [ConstValue::Int(1 << 40), ConstValue::Unit].into() },
    ] {
        let mut built = unsimplified("struct P { x: i32, y: () } static A: P = P { x: 1, y: () };", RELEASE);
        built.program.statics.iter_mut().for_each(|global| global.value = value.clone());
        assert!(verify(&built.program, &built.typed.types).is_err(), "{value:?}");
    }
    let missing = Address { of: StaticId::from_index(9), path: Vec::new() };
    for start in [ConstValue::Address(missing), ConstValue::Int(-1), ConstValue::Bool(true)] {
        let mut built = unsimplified("static A: [i32; 2] = [1, 2]; static S: *const [i32] = &A;", RELEASE);
        let value = ConstValue::Slice { start: start.clone().into(), len: 1 };
        built.program.statics[StaticId::from_index(1)].value = value;
        assert!(verify(&built.program, &built.typed.types).is_err(), "{start:?}");
    }
    let mut built = unsimplified("static A: i32 = 1; fn f() -> i32 { A }", RELEASE);
    built.program.statics = IdVec::new();
    assert!(verify(&built.program, &built.typed.types).is_err());
}

/// The scope of every named variable, with the scopes around it from the inside to the outside.
fn scopes(built: &Built) -> Vec<(&str, Vec<usize>)> {
    let body = built.program.fns.iter().last().unwrap().body.as_ref().unwrap();
    let around = |scope| std::iter::successors(Some(scope), |scope: &ScopeId| body.scopes[*scope].parent);
    let named = body.slots.iter().filter_map(|slot| Some((slot.name?, slot.scope)));
    named
        .map(|(name, scope)| (built.names.get(name.name), around(scope).map(|scope| scope.index()).collect()))
        .collect()
}

/// `continue` goes to the block that counts on. Behind the last number, nothing is added, so that never overflows.
#[test]
fn for_over_a_range() {
    let f = |range: &str| {
        format!(
            "fn g(n: u8) {{ }} fn f(a: u8, b: u8) {{ for i in {range} {{ if i == 3 {{ continue; }} g(i); }} }}"
        )
    };
    let up_to_b = "    bb0: {
        _4 = _1;
        goto -> bb1;
    }

    bb1: {
        _5 = _4 < _2;
        if _5 -> bb2 else bb5;
    }

    bb2: {
        _3 = _4;
        _6 = _3 == 3_u8;
        if _6 -> bb4 else bb3;
    }

    bb3: {
        _7 = g(_3) -> bb4;
    }

    bb4: {
        _4 = next(_4);
        goto -> bb1;
    }

    bb5: {
        return;
    }
";
    let through_b = "    bb0: {
        _4 = _1;
        _5 = _4 <= _2;
        if _5 -> bb1 else bb5;
    }

    bb1: {
        _3 = _4;
        _6 = _3 == 3_u8;
        if _6 -> bb3 else bb2;
    }

    bb2: {
        _7 = g(_3) -> bb3;
    }

    bb3: {
        _8 = _4 == _2;
        if _8 -> bb5 else bb4;
    }

    bb4: {
        _4 = next(_4);
        goto -> bb1;
    }

    bb5: {
        return;
    }
";
    for options in [DEBUG, RELEASE] {
        assert_eq!(blocks(&f("a..b"), options), up_to_b);
        assert_eq!(blocks(&f("a..=b"), options), through_b);
    }
}

#[test]
fn the_ends_of_a_range_are_read_once() {
    let changes = "fn f(a: i32, b: i32) { let mut x = a; let mut y = b; for i in x..y { x = 5; y = 6; } }";
    let text = blocks(changes, RELEASE);
    // `y` is copied before the first round, and the counter isn't `x`.
    assert_in_order(&text, &["_6 = _4;", "_7 = _3;", "_7 < _6", "_5 = _7;", "_3 = 5_i32;", "_7 = next(_7)"]);
    // The second end changes the first one.
    let text = blocks("fn f(a: i32) { let mut x = a; for i in x..({ x = 9; x }) { } }", RELEASE);
    assert_in_order(&text, &["_4 = _2;", "_2 = 9_i32;", "_5 = _4;", "_5 < _2"]);
    // Nothing can change these, so nothing is copied.
    let text = blocks("fn g() { } fn f(a: i32) { for i in 0..a { g(); } }", RELEASE);
    assert_in_order(&text, &["_3 = 0_i32;", "_3 < _1", "_2 = _3;"]);
}

/// The array is only copied before the loop if something in there could change it.
#[test]
fn arrays_are_kept() {
    let head = "const LIST: [i32; 3] = [1, 2, 3]; static mut ALL: [i32; 3] = [1, 2, 3];
        struct Q { list: [i32; 3] } fn g(n: i32) { } fn make() -> [i32; 3] { LIST }";
    // The names of variables stand behind their types.
    let count = |source: &str, body: &str| {
        let text = mir(&format!("{head} fn f{} {{ {body} }} }}", source.replace(" => ", " { ")), RELEASE);
        let last = &text[text.rfind("fn ").unwrap()..];
        last.lines().filter(|line| line.trim_end().ends_with(": [i32; 3];")).count()
    };
    for (source, body, want) in [
        ("(a: [i32; 3]) => for x in a", "g(x);", 0),
        ("() => let a = [1, 2, 3]; for x in a", "g(x);", 0),
        ("() => for x in LIST", "g(x);", 0),
        ("() => let mut a = [1, 2, 3]; for x in a", "x;", 0),
        ("(p: *[i32; 3]) => for x in *p", "x;", 0),
        // The result of the call itself.
        ("() => for x in make()", "g(x);", 1),
        ("() => for x in [1, 2, 3]", "g(x);", 1),
        ("() => let mut a = [1, 2, 3]; for x in a", "g(x);", 1),
        ("() => let mut a = [1, 2, 3]; for x in a", "a[2] = x;", 1),
        ("() => let mut a = [1, 2, 3]; for x in a", "a[2] += x;", 1),
        ("() => let mut a = [1, 2, 3]; let p = &a; for x in a", "p[2] = x;", 1),
        ("(p: *[i32; 3]) => for x in *p", "g(x);", 1),
        ("(q: *Q) => for x in q.list", "g(x);", 1),
        ("() => for x in ALL", "g(x);", 1),
        // Only pointers are read.
        ("(p: *[i32; 3]) => for x in p", "g(*x);", 0),
        ("() => let mut a = [1, 2, 3]; for x in &a", "g(*x);", 0),
    ] {
        assert_eq!(count(source, body), want, "{source} {{ {body} }}");
    }
}

#[test]
fn plain_enums_are_compared_by_their_number() {
    let head = "enum E { A, B } ";
    let text = blocks(&format!("{head} fn f(v: E, w: E) -> bool {{ v == w }}"), DEBUG);
    assert_in_order(&text, &["_3 = variant(_1);", "_4 = variant(_2);", "_0 = _3 == _4;"]);
    let text = blocks(&format!("{head} fn f(v: E) -> u32 {{ v as u32 }}"), DEBUG);
    assert_in_order(&text, &["_2 = variant(_1);", "_0 = _2;"]);
    // The left side is copied first if the right side could change it.
    let text = blocks(&format!("{head} fn f(p: *E) -> bool {{ *p == {{ *p = E::B; E::A }} }}"), DEBUG);
    assert_in_order(&text, &["_2 = (*_1);", "(*_1) = _3;", "_5 = variant(_2);"]);
}

#[test]
fn for_over_a_slice() {
    let text = blocks("fn g(n: *i32) { } fn f(s: *[i32]) { for x in s { g(x); } }", DEBUG);
    let want = "    bb0: {
        _3 = pointer(_1);
        _4 = len(_1);
        _5 = 0_usize;
        goto -> bb1;
    }

    bb1: {
        _6 = _5 < _4;
        if _6 -> bb2 else bb4;
    }

    bb2: {
        _7 = offset(_3, _5);
        _2 = _7;
        _8 = g(_2) -> bb3;
    }

    bb3: {
        _5 = next(_5);
        goto -> bb1;
    }

    bb4: {
        return;
    }
";
    assert_eq!(text, want);
    // The parts that the pattern names are read from the array itself.
    let text = blocks("fn f(a: [(i32, bool); 3]) { for (x, _) in a { x; } }", DEBUG);
    assert_in_order(&text, &["_3 = 0_usize;", "_4 = _3 < 3_usize;", "_2 = _1[_3].0;", "_3 = next(_3);"]);
}

#[test]
fn loops_that_are_left_at_once() {
    // Nothing counts on if no round gets to its end.
    let text = blocks("fn f(a: i32) -> i32 { for i in 0..=a { return i; } 7 }", RELEASE);
    assert!(!text.contains("next("), "{text}");
    // An end that never finishes.
    let text = blocks("fn f() -> i32 { for i in 0..(return 3) { } 7 }", RELEASE);
    assert_eq!(text, "    bb0: {\n        _0 = 3_i32;\n        return;\n    }\n");
}

#[test]
fn a_loop_variable_has_a_scope_of_its_own() {
    let source = "fn g(n: i32) { } fn f(i: i32) {
        for i in 0..i { let j = i; g(j); }
        for 0..=9 | _ in 0..i { let k = 1; }
        let last = 2;
    }";
    let want =
        [("i", vec![0]), ("i", vec![1, 0]), ("j", vec![2, 1, 0]), ("k", vec![3, 0]), ("last", vec![4, 0])];
    assert_eq!(scopes(&built(source, RELEASE)), want);
}

#[test]
fn scopes_keep_shadowed_names_apart() {
    let shadowed = built("fn f(a: i32) { let x = 1; let x = x + a; { let x = 2.0; } let b = x; }", RELEASE);
    let want = [
        ("a", vec![0]),
        ("x", vec![1, 0]),
        ("x", vec![2, 1, 0]),
        ("x", vec![3, 2, 1, 0]),
        ("b", vec![4, 2, 1, 0]),
    ];
    assert_eq!(scopes(&shadowed), want);
    // The value of a variable is calculated before its name means anything.
    let body = shadowed.program.fns.iter().last().unwrap().body.as_ref().unwrap();
    let statements = body.blocks[BlockId::ENTRY].statements.iter().map(|statement| statement.scope.index());
    assert_eq!(statements.collect::<Vec<_>>(), [0, 1, 2, 2]);
    assert_eq!(body.blocks[BlockId::ENTRY].terminator.scope.index(), 4);

    let source = "enum Shape { Circle(f64), Box { w: f64, h: f64 }, Dot }
        fn f(s: Shape) -> f64 {
            let (one, two) = (1.0, 2.0);
            match s {
                Shape::Circle(r) if r > one => { let two = r; two }
                Shape::Circle(r) => r,
                Shape::Box { w, h: r } => w * r,
                _ => two,
            }
        }";
    let want = [
        ("s", vec![0]),
        ("one", vec![1, 0]),
        ("two", vec![1, 0]),
        ("r", vec![2, 1, 0]),
        ("two", vec![5, 2, 1, 0]),
        ("r", vec![3, 1, 0]),
        ("w", vec![4, 1, 0]),
        ("r", vec![4, 1, 0]),
    ];
    assert_eq!(scopes(&built(source, RELEASE)), want);
    // Nothing gets to these variables, so there is nothing to show.
    let source = "fn f() { return; let x = 1; { let y = x; } }";
    assert_eq!(scopes(&built(source, RELEASE)), [("x", vec![0]), ("y", vec![0])]);
}

/// Debuggers can only be told about scopes whose code is in one piece.
#[test]
fn every_scope_is_one_piece() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/run");
    let files = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let is_source = |path: &std::path::PathBuf| path.extension().is_some_and(|end| end == "crust");
    let mut count = 0;
    for path in files.filter(is_source) {
        let built = built(&std::fs::read_to_string(&path).unwrap(), DEBUG);
        for function in built.program.fns.iter() {
            let Some(body) = &function.body else { continue };
            // Jumps belong to what comes before them.
            let steps = body.blocks.iter().flat_map(|block| {
                let is_jump =
                    matches!(block.terminator.kind, TerminatorKind::Goto(_) | TerminatorKind::Unreachable);
                let last = (!is_jump).then_some(block.terminator.scope);
                block.statements.iter().map(|statement| statement.scope).chain(last)
            });
            let mut left = std::collections::BTreeSet::new();
            let mut open: Vec<ScopeId> = Vec::new();
            for scope in steps {
                let around = std::iter::successors(Some(scope), |scope| body.scopes[*scope].parent);
                let mut now: Vec<_> = around.collect();
                now.reverse();
                left.extend(open.iter().filter(|scope| !now.contains(scope)).copied());
                let again = now.iter().find(|scope| left.contains(scope));
                let (path, name) = (path.display(), &function.path);
                assert!(again.is_none(), "{path}: {name}: goes back to scope {again:?}\n{}", {
                    print_mir(&built.program, &built.typed.types, &built.names)
                });
                (open, count) = (now, count + 1);
            }
        }
    }
    assert!(count > 1_000, "{count}");
}
