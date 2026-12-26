use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_resolve::{AdtId, ConstId, LibraryId, ModuleTree, PrimitiveType, StaticId, resolve};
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
    let files = IdVec::from_iter([Some(parse(&tokens, &names, &mut out))]);
    let tree = ModuleTree::single_file(id);
    let resolutions = resolve(&tree, &files, &names, &mut out);
    let program = lower(&tree, &files, &resolutions, &names, &mut out);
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
    assert_eq!(codes("fn f() { 'a: while continue { } }"), [E0203]);
    assert_eq!(codes("fn f() { loop { [0; { break; 3 }]; } }"), [E0203]);
    // With a label, it is clear which loop is meant.
    assert_eq!(codes("fn f() { 'a: loop { while break 'a { } } 'b: while break 'b { } }"), []);
    // This condition has a loop of its own.
    assert_eq!(codes("fn f() { while loop { break true; } { } }"), []);
}

#[test]
fn breaks_name_their_loop() {
    // An inner loop hides an outer one with the same label.
    let source =
        "'a: loop { 'b: loop { 'a: while p { break 'a; continue 'b; } break 'a 1 + 2; } break 'a a; }";
    let want = "\
'0: loop {
        '1: loop {
            loop {
                if p {
                    break;
                    continue '1;
                } else {
                    break;
                }
            }
            break '0 1 + 2;
        }
        break a;
    }";
    assert_eq!(expr(source), want);
    assert_eq!(expr("(loop { break a; }) + 1"), "(loop {\n        break a;\n    }) + 1");
    assert_eq!(expr("loop { 1 + (break a) }"), "loop {\n        1 + (break a)\n    }");
    assert_eq!(expr("loop { (break) - 1 }"), "loop {\n        (break) - 1\n    }");
    assert_eq!(expr("loop { (continue) - 1 }"), "loop {\n        continue - 1\n    }");
}

#[test]
fn what_a_for_goes_through_is_outside_of_it() {
    let source =
        "'a: loop { 'b: for i in { break 'a a; 0 }..=a { for (x, _) in { continue; b } { break 'b; } } }";
    let want = "\
loop {
        '1: for i in ({
            break a;
            0
        })..=a {
            for (x, _) in ({
                continue;
                b
            }) {
                break '1;
            }
        }
    }";
    assert_eq!(expr(source), want);
    for (source, want) in [
        ("for i in a..i { }", vec![E0200]),
        ("for i in i { }", vec![E0200]),
        ("for i in 0..a { } i;", vec![E0200]),
        ("for i in 0..a { let i = i; }", vec![]),
        ("'a: for i in { break 'a; 0 }..a { }", vec![E0213]),
        ("for i in { break; 0 }..a { }", vec![E0203]),
        ("for i in 0..a { break 1; }", vec![E0324]),
        ("for i in .. { i; }", vec![E0100]),
        ("for i in a.. { i; }", vec![E0100]),
        ("for i in ..a { i; }", vec![E0100]),
        ("for i in ..=nope { i; }", vec![E0100, E0200]),
        ("for i in (0..a, 1) { i; }", vec![E0100]),
    ] {
        assert_eq!(codes(&format!("fn f(a: i32) {{ {source} }}")), want, "{source}");
    }
}

#[test]
fn mistakes_with_labels() {
    for (source, code) in [
        ("loop { break 'a; }", E0213),
        ("loop { continue 'a; }", E0213),
        ("break 'a a;", E0213),
        ("'a: loop { } loop { continue 'a; }", E0213),
        ("'a: loop { [0; { break 'a; 3 }]; }", E0213),
        ("while p { break 1; }", E0324),
        ("'a: while p { loop { break 'a 1; } }", E0324),
        ("while let 1 = a { break 1; }", E0324),
    ] {
        assert_eq!(codes(&format!("fn f(p: bool, a: i32) {{ {source} }}")), [code], "{source}");
    }
    // The value is still checked.
    assert_eq!(codes("fn f() { while true { break nope; } }"), [E0324, E0200]);
    let help = |source: &str| errors(source)[0].help.clone().unwrap();
    assert_eq!(
        help("fn f() { loop { break 'a; } }"),
        "write `'a'` for the character, or `'a:` in front of a loop"
    );
    assert_eq!(help("fn f() { loop { break 'ab; } }"), "write `'ab:` in front of the loop that is meant");
    let several = "fn f() { 'a: loop { 'b: loop { 'c: loop { break 'd; } } } }";
    assert_eq!(help(several), "the loops around this are called `'a`, `'b` and `'c`");
    assert_eq!(help("fn f() { 'a: loop { loop { break 'd; } } }"), "the loop around this is called `'a`");
    assert_eq!(help("fn f() { 'a: loop { 'a: loop { break 'd; } } }"), "the loop around this is called `'a`");
    let twice = "fn f() { 'a: loop { 'b: loop { 'a: loop { break 'd; } } } }";
    assert_eq!(help(twice), "the loops around this are called `'a` and `'b`");
    let keyword = "write a name in front of the loop that is meant, such as `'outer:`";
    assert_eq!(help("fn f() { loop { break 'loop; } }"), keyword);
    assert_eq!(help("fn f() { loop { break '_; } }"), "write `'_'` for the character");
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
    let modules = ModuleTree::single_file(span.file);
    let module = modules.libraries[LibraryId::PROGRAM].root;
    let mut exprs = IdVec::new();
    let mut root = None;
    for kind in kinds {
        root = Some(exprs.push(Expr { kind, span }));
    }
    let body = Body { module, locals: IdVec::new(), exprs, root: root.unwrap() };
    let mut fns = IdVec::new();
    fns.push(Function {
        name,
        module,
        is_pub: false,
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
    let field = || Field { name: Some(name), ty, is_pub: false };
    let variants = vec![Variant { name, shape: Shape::Named, fields: vec![field(), field()] }];
    adts.push(Adt { kind: AdtKind::Struct, name, module, variants });
    let (consts, statics, lengths) = (IdVec::new(), IdVec::new(), IdVec::new());
    let (adt_names, lost) = (IdVec::new(), IdVec::new());
    Program { modules, fns, adts, consts, statics, lengths, types, main: None, adt_names, lost }
}

#[test]
fn the_verifier_rejects_broken_programs() {
    let id = ExprId::from_index;
    let unit = || ExprKind::Block { stmts: vec![], tail: None };
    let construct =
        |adt, variant, fields| ExprKind::Construct { adt: AdtId::from_index(adt), variant, fields };
    let pattern = |kind| Pattern { kind, span: some_name().span };
    let bind = |kind| ExprKind::Let { pattern: pattern(kind), ty: None, init: None };
    let any = || pattern(PatternKind::Any);
    let leave = |target, value| ExprKind::Break { target: LoopId::from_index(target), value };
    let repeat =
        |loop_id, source, body| ExprKind::Loop { id: LoopId::from_index(loop_id), source, body: id(body) };
    let each = |loop_id, values, body| ExprKind::For {
        id: LoopId::from_index(loop_id),
        pattern: any(),
        values: ForValues::Each(id(values)),
        body: id(body),
    };
    let statements = |stmts| ExprKind::Block { stmts, tail: None };
    let fields = |variant, fields| PatternKind::Adt { adt: AdtId::from_index(0), variant, fields };
    for (kinds, want) in [
        (vec![ExprKind::Local(LocalId::from_index(9))], "_9"),
        (vec![ExprKind::Fn(crust_resolve::FnId::from_index(4))], "function 4"),
        (vec![ExprKind::Const(ConstId::from_index(4))], "constant 4"),
        (vec![ExprKind::Static(StaticId::from_index(4))], "static 4"),
        (
            vec![unit(), ExprKind::Repeat { value: id(0), len: Length::Calculated(LengthId::from_index(4)) }],
            "length 4",
        ),
        (vec![ExprKind::Return(Some(id(7)))], "expression 7"),
        (vec![leave(0, None)], "isn't around it"),
        (vec![ExprKind::Continue { target: LoopId::from_index(0) }], "isn't around it"),
        (vec![leave(1, None), repeat(0, LoopSource::Loop, 0)], "isn't around it"),
        (
            vec![unit(), repeat(0, LoopSource::Loop, 0), leave(0, None), statements(vec![id(1), id(2)])],
            "isn't around it",
        ),
        (
            vec![unit(), leave(0, Some(id(0))), repeat(0, LoopSource::While, 1)],
            "a value to a loop without one",
        ),
        (vec![unit(), leave(0, Some(id(0))), unit(), each(0, 2, 1)], "a value to a loop without one"),
        // What a `for` goes through is outside of it.
        (vec![leave(0, None), unit(), each(0, 0, 1)], "isn't around it"),
        (vec![unit(), unit(), each(0, 0, 1), unit(), each(0, 2, 3)], "loop 0 twice"),
        (vec![unit(), repeat(0, LoopSource::Loop, 0), repeat(0, LoopSource::Loop, 1)], "loop 0 twice"),
        (vec![unit(), ExprKind::Block { stmts: vec![id(0), id(0)], tail: None }], "two parents"),
        (vec![unit(), unit()], "no parent"),
        (
            vec![ExprKind::Bool(true), ExprKind::Bool(true), ExprKind::Assign { place: id(0), value: id(1) }],
            "assigned",
        ),
        (vec![bind(PatternKind::Bind(LocalId::from_index(9)))], "_9"),
        (vec![bind(PatternKind::Tuple(vec![pattern(PatternKind::Bind(LocalId::from_index(8)))]))], "_8"),
        (vec![bind(PatternKind::Or(vec![any()]))], "fewer than two"),
        (vec![bind(fields(1, vec![]))], "variant 1"),
        (vec![bind(fields(0, vec![(2, any())]))], "a field that doesn't exist"),
        (vec![bind(fields(0, vec![(1, any()), (1, any())]))], "a field that doesn't exist"),
        (vec![unit(), bind(PatternKind::Literal(id(0)))], "isn't a literal"),
        (vec![unit(), bind(PatternKind::Range(id(0), id(0)))], "isn't a literal"),
        (vec![bind(PatternKind::Literal(id(7)))], "expression 7"),
        (
            vec![unit(), ExprKind::Match { value: id(0), arms: vec![], source: MatchSource::IfLet }],
            "`if let` with 0 arms",
        ),
        (vec![construct(1, 0, vec![])], "type definition 1"),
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
            let param = |function: &Function| Param { name: function.name, ty, restrict: None };
            program.fns.iter_mut().for_each(|function| function.params.push(param(function)));
        },
        |program, ty| {
            let function = program.fns.iter_mut().next().unwrap();
            let pattern = Pattern { kind: PatternKind::Any, span: function.span };
            let kind = ExprKind::Let { pattern, ty: Some(ty), init: None };
            let body = function.body.as_mut().unwrap();
            body.exprs[body.root].kind = kind;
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
    for is_static in [false, true] {
        let mut program = program(vec![unit()]);
        let body = program.fns.iter_mut().next().unwrap().body.take().unwrap();
        let global = Global { name: some_name(), mutable: false, ty: missing, body };
        match is_static {
            true => _ = program.statics.push(global),
            false => _ = program.consts.push(global),
        }
        assert!(verify(&program).unwrap_err().contains("type 3"));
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
fn restrict() {
    let source = "struct N { next: *N } impl N { fn f(restrict *self, restrict o: *const [N]) { } fn g(restrict *const self) { } }
        fn h(restrict s: str, n: *N) { }";
    assert_eq!(
        hir(source),
        "\
struct N { next: *N }

fn N::f(restrict self: *N, restrict o: *const [N]) -> () { }

fn N::g(restrict self: *const N) -> () { }

fn h(restrict s: str, n: *N) -> () { }
"
    );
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
        (|program| program.adts.iter_mut().for_each(|adt| adt.variants.clear()), "struct 0 has 0 variants"),
        (|program| function(program).params.clear(), "has no parameter for `self`"),
        (|program| function(program).owner = Some(AdtId::from_index(9)), "uses type definition 9"),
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

const V: &str = "enum V { Null, Number(f64), Pair { a: i32, b: *V } }";

/// The printed form of an expression that can use `V`.
fn with_v(source: &str) -> String {
    let text = hir(&format!(
        "{V} struct Unit; struct P {{ x: i32, y: i32 }} fn f(v: V, p: *V, i: i32) {{ {source} }}"
    ));
    let body = text.split_once("-> () {\n    ").unwrap().1;
    body.strip_suffix("\n}\n").unwrap().into()
}

#[test]
fn enums() {
    let source = "enum V { Null, Number(f64), Pair { a: i32, b: *V } } enum Empty { }
        struct After; impl V { fn f(*self) -> Self { Self::Null } }";
    assert_eq!(
        hir(source),
        "\
enum V { Null, Number(f64), Pair { a: i32, b: *V } }
enum Empty { }
struct After;

fn V::f(self: *V) -> V {
    V::Null
}
"
    );
    for source in ["V::Null", "V::Number(1.5)", "V::Pair { b: p, a: 1 }", "V::new(1)", "V::new"] {
        assert_eq!(with_v(source), source);
    }
}

#[test]
fn patterns() {
    for pattern in [
        "_",
        "a",
        "mut a",
        "1",
        "-1",
        "1.5",
        "-0.5f32",
        "'a'",
        "true",
        "\"é\"",
        "-3..=4",
        "'a'..='z'",
        "&a",
        "&&(1 | 2)",
        "()",
        "(a,)",
        "(a, (_, 2 | 3))",
        "Unit",
        "P { x: 1, y: a }",
        "P { y: a, .. }",
        "P { .. }",
        "V::Null | V::Number(1.0)",
        "V::Number(_)",
        "V::Pair { a: _, b: &V::Null }",
    ] {
        let source = format!("let {pattern} = v;");
        assert_eq!(with_v(&source), source);
    }
    assert_eq!(with_v("let P { x, mut y } = v;"), "let P { x: x, y: mut y } = v;");
    assert_eq!(with_v("let (a, 1) | (1, mut a) = v; a"), "let (mut a, 1) | (1, mut a) = v;\n    a");
    assert_eq!(
        with_v("let a: i32 = 1; let (a, b): (i32, i32) = v; a"),
        "\
let a: i32 = 1;
    let (a#2, b): (i32, i32) = v;
    a#2"
    );
}

#[test]
fn matches() {
    assert_eq!(
        with_v("match v { V::Number(n) if n > 1.0 => n, V::Null => { i; } a => (a, 1) } match v { }"),
        "\
match v {
        V::Number(n) if n > 1.0 => n,
        V::Null => {
            i;
        }
        a => (a, 1),
    }
    match v { }"
    );
    assert_eq!(
        with_v("if let V::Number(n) = v { n } else if let a = 1 { a }"),
        "\
if let V::Number(n) = v {
        n
    } else {
        if let a = 1 {
            a
        }
    }"
    );
    assert_eq!(
        with_v("while let V::Number(n) = v { break; }"),
        "\
loop {
        if let V::Number(n) = v {
            break;
        } else {
            break;
        }
    }"
    );
    assert_eq!(codes("fn f(a: bool) { while let true = break { } }"), [E0203]);
}

#[test]
fn values_and_patterns_must_fit_their_variant() {
    for (source, want) in [
        ("V::Number;", vec![E0300]),
        ("V::Pair;", vec![E0300]),
        ("V::Null();", vec![E0300]),
        ("V::Null { a: 1 };", vec![E0311]),
        ("V::Number { };", vec![E0314]),
        ("V::Pair { a: 1 };", vec![E0314]),
        ("V::Pair { a: 1, b: 1, c: 1 };", vec![E0311]),
        ("V::Number(1.0, 2.0);", vec![E0301]),
        ("V::Nope { a: 1 };", vec![E0311]),
        ("P::Nope { a: 1 };", vec![E0311]),
        ("V;", vec![E0300]),
        ("V(1);", vec![E0300]),
        ("V { a: 1 };", vec![E0300]),
        ("let V::Nope = 1;", vec![E0311]),
        ("let V::Nope(a) = 1; a;", vec![E0311]),
        ("let V::Nope { a } = 1; a;", vec![E0311]),
        ("let P::Nope = 1;", vec![E0311]),
        ("let V(a) = 1; a;", vec![E0300]),
        ("let V { a } = 1; a;", vec![E0300]),
        ("let V::Null(a) = 1; a;", vec![E0314]),
        ("let V::Number = 1;", vec![E0314]),
        ("let V::Number(a, b) = 1; a; b;", vec![E0301]),
        ("let V::Number { a } = 1; a;", vec![E0314]),
        ("let V::Pair(a, b) = 1; a; b;", vec![E0314]),
        ("let V::Pair { a } = 1; a;", vec![E0314]),
        ("let V::Pair { a, a: b, .. } = 1; a; b;", vec![E0314]),
        ("let V::Pair { a, c, .. } = 1; a; c;", vec![E0311]),
        ("let V::Null { .. } = 1; let Unit { } = 1;", vec![]),
        ("let Unit;", vec![E0100]),
        ("let Unit: Unit;", vec![E0100]),
        ("match 1 { (Null | Null) | 1 => { } }", vec![E0320]),
        ("match 1 { 1 | ((Null | Null) | Null) => { } }", vec![E0320]),
        ("let P(a) = 1; a;", vec![E0314]),
    ] {
        let source = format!("{V} struct Unit; struct P {{ x: i32 }} fn f() {{ {source} }}");
        assert_eq!(codes(&source), want, "{source}");
    }
    let one = |source: &str| {
        let error = errors(&format!("{V} fn f() {{ {source}; }}")).remove(0);
        (error.message, error.help.unwrap_or_default())
    };
    for (source, message, help) in [
        ("let V::Nul = 1", "`V` has no variant `Nul`", "did you mean `V::Null`?"),
        ("V::Number", "expected a value, found the variant `V::Number`", "write `V::Number(…)`"),
        ("V", "expected a value, found the enum `V`", "write one of its variants, such as `V::Null`"),
        ("let V::Number = 1", "the fields of `V::Number` are in parentheses", "write `V::Number(…)`"),
        (
            "let V::Pair { a } = 1",
            "the field `b` is missing",
            "write `..` at the end for fields that aren't needed",
        ),
    ] {
        assert_eq!(one(source), (message.into(), help.into()), "{source}");
    }
}

#[test]
fn help_has_the_names_of_the_source() {
    let source = |body: &str| {
        format!(
            "use E as F; use E::Red; enum E {{ Red(i32), Blue }} struct Late {{ x: i32 }} fn f() {{ {body}; }}"
        )
    };
    for (body, want) in [
        ("F::Red", "write `F::Red(…)`"),
        ("Red", "write `Red(…)`"),
        ("F", "write one of its variants, such as `F::Red`"),
        ("let F::Bleu = 1", "did you mean `F::Blue`?"),
        ("let Red { } = 1", "write `Red(…)`"),
        ("F::Red { }", "write `F::Red(…)`"),
        ("Late", "write `Late { … }`"),
    ] {
        let errors = errors(&source(body));
        assert_eq!(errors.len(), 1, "{body}: {errors:?}");
        assert_eq!(errors[0].help.as_deref(), Some(want), "{body}");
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
        assert_eq!(
            one(source),
            "write `&a[1..3]` for a part of an array, a slice or a text, or `for i in 1..3`",
            "{source}"
        );
    }
    assert_eq!(one("&a[1..=i]"), "write `..` and the number after the last one");
}

#[test]
fn constants_and_globals() {
    assert_eq!(
        hir("const N: usize = 2 + 2; static mut T: [i32; N] = [1; N]; pub static P: *const i32 = &T[0]; \
             fn f() -> usize { T = [0; 8 / N]; N }"),
        "\
const N: usize = 2 + 2;
static mut T: [i32; N] = [1; N];
static P: *const i32 = &T[0];

fn f() -> usize {
    T = [0; 8 / N];
    N
}
"
    );
    let codes_and_help = |source| {
        let error = errors(source).remove(0);
        (error.code, error.help.unwrap_or_default())
    };
    let help = "a constant can't change; write `static mut` for a global variable";
    assert_eq!(codes_and_help("const A: i32 = 1; fn f() { A = 2; }"), (E0100, help.into()));
    assert_eq!(codes_and_help("const A: i32 = 1; fn f() { A += 2; }"), (E0100, help.into()));
    assert_eq!(codes("const A: i32 = 1; fn f() { let A; }"), [E0100]);
    assert_eq!(codes("const A: i32 = 1; fn f() { let A: i32; }"), [E0100]);
    assert_eq!(codes("static A: i32 = 1; fn f() { let A; }"), [E0310]);
}

#[test]
fn lengths_are_constants() {
    assert_eq!(
        hir("struct P { a: [i32; N * 2] } const N: usize = 1; \
             fn f(a: *[[u8; 0x10usize]; { 4 }]) { [a; [1; [2].len()].len()]; let b: [u8; (N)]; }"),
        "\
struct P { a: [i32; N * 2] }
const N: usize = 1;

fn f(a: *[[u8; 16]; {
    4
}]) -> () {
    [a; [1; [2].len()].len()];
    let b: [u8; N];
}
"
    );
    // The variables of a function don't exist while the program is compiled.
    for source in [
        "fn f(n: usize) { [0; n]; }",
        "fn f(n: usize) { [0; 2 * n + n]; }",
        "fn f(n: usize) { let n = 1; let a: [i32; n]; }",
        "fn f(n: usize) { [0; [0; n].len()]; }",
        "fn f(n: usize, a: [i32; n]) { }",
        "fn f(a: [i32; n], n: usize) { }",
        "fn f(n: usize) -> [i32; n] { return; }",
        "fn f(n: usize, a: [i32; { let m = n; 1 }]) { }",
    ] {
        assert_eq!(codes(source), [E0310], "{source}");
    }
    assert_eq!(codes("fn f() { [0; { let n = 1; n }]; }"), [], "type checking reports this");
    let error = errors("fn f(count: usize) { [0; count]; }").remove(0);
    assert_eq!(error.message, "the value of `count` isn't known while the program is compiled");
    // What is wrong with these has been reported.
    assert_eq!(codes("fn f() { [0; n]; }"), [E0200]);
    assert_eq!(codes("fn f(a: [i32; 1 +]) { }"), [E0100]);
    assert_eq!(codes("fn f() { [0; { break; 1 }]; }"), [E0203]);
}

#[test]
fn constants_in_patterns() {
    let constants = "const A: i32 = 1; const B: i32 = 2; ";
    let source = "fn f(n: i32) -> () {
    match n {
        A => 1,
        -5..=A | 7 => 2,
        A..=B | B => 3,
        c => c,
    };
}
";
    assert!(hir(&format!("{constants}{source}")).ends_with(source));
    for source in ["fn f(n: i32) { match 1 { 0..=n => 1, _ => 2 }; }", "fn f(n: i32) { let n..=5 = 1; }"] {
        assert_eq!(codes(source), [E0310], "{source}");
    }
    assert_eq!(codes("fn f(n: i32) { match 1 { 0..=f => 1, _ => 2 }; }"), [E0310]);
}
