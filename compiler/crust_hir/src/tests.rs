use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_expand::expand;
use crust_resolve::{AdtId, PrimitiveType, resolve};
use crust_source::{Id, IdVec, Interner, SourceMap, Span, Symbol};
use crust_syntax::{lex, parse};

use crate::*;

struct Lowered {
    program: Program,
    text: String,
    errors: Vec<Diagnostic>,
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
    let errors = out.into_sorted();
    let codes = errors.iter().map(|error| error.code).collect();
    Lowered { text: print_hir(&program, &names), program, errors, codes }
}

fn hir(source: &str) -> String {
    let lowered = lowered(source);
    assert_eq!(lowered.codes, [], "{source}");
    lowered.text
}

fn codes(source: &str) -> Vec<Code> {
    lowered(source).codes
}

fn errors(source: &str) -> Vec<Diagnostic> {
    lowered(source).errors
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

fn some_name() -> crust_source::Ident {
    let mut sources = SourceMap::default();
    let span = Span::new(sources.add("test.crust".into(), String::new()), 0, 0);
    crust_source::Ident { name: Symbol::UNDERSCORE, span }
}

/// A function whose body is `root`, the last of `kinds`, and a struct with two fields.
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
    fns.push(Function {
        name,
        owner: None,
        is_extern: false,
        has_receiver: false,
        is_broken: false,
        params: vec![],
        ret: None,
        body: Some(body),
        span,
    });
    let (mut adts, mut types) = (IdVec::new(), IdVec::new());
    let ty = types.push(TypeRef { kind: TypeRefKind::Unit, span });
    let field = || Field { name: Some(name), ty };
    let variants = vec![Variant { name, shape: Shape::Named, fields: vec![field(), field()] }];
    adts.push(Adt { name, variants });
    Program { fns, adts, types, main: None }
}

#[test]
fn the_verifier_rejects_broken_programs() {
    let id = ExprId::from_index;
    let unit = || ExprKind::Block { stmts: vec![], tail: None };
    let construct =
        |adt, variant, fields| ExprKind::Construct { adt: AdtId::from_index(adt), variant, fields };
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
        (vec![construct(1, 0, vec![])], "struct 1"),
        (vec![construct(0, 1, vec![])], "variant 1"),
        (vec![unit(), construct(0, 0, vec![(0, id(0))])], "every field once"),
        (vec![unit(), unit(), construct(0, 0, vec![(1, id(0)), (1, id(1))])], "every field once"),
        (vec![unit(), unit(), construct(0, 0, vec![(0, id(0)), (2, id(1))])], "every field once"),
        (vec![ExprKind::TypeMember { ty: TypeRefId::from_index(5), name: some_name() }], "type 5"),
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
    assert_eq!(verify(&program(vec![ExprKind::Block { stmts: vec![], tail: None }])), Ok(()));
    let unit = || ExprKind::Block { stmts: vec![], tail: None };
    let span = program(vec![unit()]).fns[crust_resolve::FnId::from_index(0)].span;
    let broken: [fn(&mut Program, TypeRefId); 6] = [
        |program, ty| {
            let span = program.fns.iter().next().unwrap().span;
            program
                .types
                .push(TypeRef { kind: TypeRefKind::Tuple(vec![TypeRefId::from_index(0), ty]), span });
        },
        |program, ty| program.adts.iter_mut().for_each(|adt| adt.variants[0].fields[1].ty = ty),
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
    let to = TypeRefId::from_index(1);
    itself.types.push(TypeRef { kind: TypeRefKind::Pointer { mutable: true, to }, span });
    assert!(verify(&itself).is_err(), "a type comes after those inside it");
}

const TYPES: &str = "struct P { x: f64, y: f64 } struct Meters(f64); struct Marker; struct Empty { }";

/// The printed form of an expression that can use the structs in `TYPES`.
fn with_types(source: &str) -> String {
    let text = hir(&format!("{TYPES} fn f(p: *P) {{ {source} }}"));
    let body = text.split_once("-> () {\n    ").unwrap().1;
    body.strip_suffix("\n}\n").unwrap().into()
}

#[test]
fn structs_and_methods() {
    let source = "struct P { x: f64, next: *const P } struct Pair((i32, P), ()); struct Marker;
        impl P { fn len(*const self) -> f64 { self.x } fn new(x: (f64,)) -> Self { Self { x: x.0, next: 0 as *P } } }
        impl Marker { fn id(self) -> Self { self } }";
    assert_eq!(
        hir(source),
        "\
struct P { x: f64, next: *const P }
struct Pair((i32, P), ());
struct Marker;

fn P::len(self: *const P) -> f64 {
    self.x
}

fn P::new(x: (f64,)) -> P {
    P { x: x.0, next: 0 as *P }
}

fn Marker::id(self: Marker) -> Marker {
    self
}
"
    );
}

#[test]
fn uses_of_structs() {
    for source in [
        "P { y: 1.0, x: 2.0 }",
        "P { x: p.x, y: (*p).y }.x",
        "Meters(1.5).0",
        "Marker",
        "Empty { }",
        "P::new(1, 2)",
        "P::new",
        "i32::new()",
        "p.len(1, p.x).x[0].y()",
        "(p.x)(1)",
        "(1, (2, 3.0), (p,), ())",
        "p.x = 1.0",
        "p.both.x += 1.0",
        "&p.x",
        "(-p.x).y",
        "&(&p).x",
    ] {
        assert_eq!(with_types(source), source);
    }
    assert_eq!(with_types("let x = 1; let y = 2; P { y, x }").lines().last(), Some("    P { y: y, x: x }"));
    assert_eq!(with_types("Marker { }"), "Marker");
}

#[test]
fn struct_literals_need_every_field_once() {
    for (source, want) in [
        ("P { x: 1.0 }", vec![E0314]),
        ("P { }", vec![E0314]),
        ("P { x: 1.0, x: 2.0, y: 3.0 }", vec![E0314]),
        ("P { x: 1.0, x: 2.0 }", vec![E0314]),
        ("P { x: 1.0, y: 1.0, z: 1.0 }", vec![E0311]),
        ("P { x: 1.0, z: 1.0 }", vec![E0311]),
        ("P { x: nope, z: nope }", vec![E0200, E0311]),
        ("P { x: nope }", vec![E0314, E0200]),
        ("Marker { x: 1 }", vec![E0311]),
        ("Meters { }", vec![E0314]),
        ("Meters { x: 1.0 }", vec![E0314]),
        ("Meters()", vec![E0301]),
        ("Meters(1.0, 2.0)", vec![E0301]),
        ("Meters(1.0, 2 3)", vec![E0100]),
        ("P(1.0, 2.0)", vec![E0300]),
        ("P", vec![E0300]),
        ("Meters", vec![E0300]),
        ("Empty", vec![E0300]),
        ("P = 1", vec![E0300]),
        ("Marker = 1", vec![E0100]),
    ] {
        let source = format!("{TYPES} fn f() {{ {source}; }}");
        assert_eq!(codes(&source), want, "{source}");
    }
}

#[test]
fn a_field_defined_twice_is_one_error() {
    let source = "struct P { x: i32, y: f64, x: bool, z: i32 } fn f() { P { x: 1, y: 2.0, z: 3 }; }";
    assert_eq!(codes(source), [E0201]);
    let source = "struct P { x: i32, x: i32 } fn f(p: *P) { P { x: 1 }; }";
    assert_eq!(codes(source), [E0201]);
}

#[test]
fn a_literal_with_very_many_fields_is_fast() {
    let count = 20_000;
    let list = |value: &str| (0..count).map(|index| format!("field{index}: {value}, ")).collect::<String>();
    let source = format!("struct P {{ {} }} fn f() {{ P {{ {} }}; }}", list("i32"), list("1"));
    let start = std::time::Instant::now();
    assert_eq!(codes(&source), []);
    assert!(start.elapsed().as_secs() < 5, "took {:?}", start.elapsed());
}

#[test]
fn self_is_a_value_too() {
    let text = hir(
        "struct M; struct N(i32); impl M { fn f() -> Self { Self } } impl N { fn f() -> Self { Self(1) } }",
    );
    assert!(text.contains("M\n}"), "{text}");
    assert!(text.contains("N(1)\n}"), "{text}");
}

#[test]
fn the_verifier_rejects_broken_items() {
    let source = "struct P { x: i32 } impl P { fn f(self) { } }";
    type Change = fn(&mut Program);
    let broken: [(Change, &str); 4] = [
        (|program| program.adts.iter_mut().for_each(|adt| adt.variants.clear()), "struct 0 has no variant"),
        (|program| function(program).params.clear(), "has no parameter for `self`"),
        (|program| function(program).owner = Some(AdtId::from_index(9)), "uses struct 9"),
        (
            |program| {
                let span = function(program).span;
                program.types.push(TypeRef { kind: TypeRefKind::Tuple(Vec::new()), span });
            },
            "is a tuple without values",
        ),
    ];
    fn function(program: &mut Program) -> &mut Function {
        program.fns.iter_mut().next().unwrap()
    }
    for (change, want) in broken {
        let mut program = lowered(source).program;
        change(&mut program);
        let error = verify(&program).unwrap_err();
        assert!(error.contains(want), "{error}");
    }
}

#[test]
fn arrays_slices_and_text() {
    for source in [
        "[a, b + 1, c]",
        "[]",
        "[a; 4][b][c]",
        "[[a, b]; 0]",
        "&[a, b][a..b + c]",
        "&(&(&a)[..b])[c..]",
        "&f(a, b, c, p, q)[..]",
        "(&[a, b][a..b]).len()",
        "'a' as u32 + '\\n' as u32",
        r#""a\"é" == "\t""#,
        r#"c"x""#,
        r#"panic!("no")"#,
        "let x: [i32; 3];",
        "let x: *const [[str; 2]] = &[[\"a\"; 2]];",
        "let x: *[char];",
    ] {
        assert_eq!(expr(source), source);
    }
    // What a slice is made from is a part of the slice, not a value of its own.
    assert!(matches!(
        lowered("fn f(a: i32) { &[a][1..2]; }").program.fns[Id::from_index(0)].body.as_ref().unwrap().exprs
            [ExprId::from_index(4)]
        .kind,
        ExprKind::Slice { from: Some(_), to: Some(_), .. }
    ));
}

#[test]
fn a_range_only_makes_a_slice() {
    let one = |source: &str| {
        let errors = errors(&format!("fn f(a: *i32, i: usize) {{ {source}; }}"));
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code, E0100, "{source}");
        errors[0].help.clone().unwrap()
    };
    for source in ["1..3", "a[1..3]", "a[i..].len()", "f(a, ..2)", "a[1..2] = 3", "&(1..2)"] {
        assert_eq!(one(source), "write `&a[1..3]` for a part of an array, a slice or a text", "{source}");
    }
    assert_eq!(one("&a[1..=i]"), "write `..` and the number after the last one");
}

#[test]
fn lengths_are_numbers_for_now() {
    assert_eq!(codes("fn f(a: [i32; 0x10usize]) { [1; 1_000]; }"), []);
    for source in [
        "fn f(n: usize) { [0; n]; }",
        "fn f(a: [i32; 2 + 2]) { }",
        "fn f(a: *[[i32; 1.5]]) { }",
        "fn f() { [0; -1]; }",
    ] {
        assert_eq!(codes(source), [E0310], "{source}");
    }
    for (source, message, help) in [
        ("struct S([i32; 3u8]);", "the length of an array must be a `usize`", Some("write `3`")),
        ("fn f() { [0; 18446744073709551616]; }", "`18446744073709551616` is too large for a length", None),
    ] {
        let error = errors(source).remove(0);
        assert_eq!((error.code, &*error.message, error.help.as_deref()), (E0310, message, help), "{source}");
    }
    // What is wrong with these has been reported.
    assert_eq!(codes("fn f() { [0; n]; }"), [E0200]);
    assert_eq!(codes("fn f(a: [i32; 1 +]) { }"), [E0100]);
}
