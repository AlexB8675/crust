use crust_diagnostics::Code::*;
use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_source::{Interner, SourceMap};

use crate::ast::{File, Item};
use crate::{lex, parse, print_ast, with_deep_stack};

struct Parsed {
    file: File,
    tree: String,
    errors: Vec<Diagnostic>,
    names: Interner,
}

fn parsed(source: &str) -> Parsed {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let id = sources.add("test.crust".into(), source.into());
    let tokens = lex(id, &sources, &mut names, &mut out);
    let file = parse(&tokens, &names, &mut out);
    Parsed { tree: print_ast(&file, &names), file, errors: out.into_sorted(), names }
}

fn codes(source: &str) -> Vec<Code> {
    with_deep_stack(|| parsed(source).errors.iter().map(|error| error.code).collect())
}

/// The suggestion of the only error.
fn help(source: &str) -> String {
    let errors = parsed(source).errors;
    assert_eq!(errors.len(), 1, "{source}: {errors:?}");
    errors[0].help.clone().unwrap_or_default()
}

/// The tree of a file without mistakes.
fn tree(source: &str) -> String {
    let parsed = parsed(source);
    assert!(parsed.errors.is_empty(), "{source}: {:?}", parsed.errors);
    parsed.tree
}

/// The tree of a single expression.
fn expr(source: &str) -> String {
    let tree = tree(&format!("fn f() {{ {source} }}"));
    tree.trim_end().strip_prefix("(fn f () (block (tail ").unwrap().strip_suffix(")))").unwrap().into()
}

/// The names of the functions that ended up in the tree.
fn functions(source: &str) -> Vec<String> {
    let parsed = parsed(source);
    let name = |item: &Item| match item {
        Item::Fn(function) => Some(parsed.names.get(function.name.name).to_string()),
        _ => None,
    };
    parsed.file.items.iter().filter_map(name).collect()
}

#[test]
fn precedence() {
    for (source, want) in [
        ("1 + 2 * 3", "(+ 1 (* 2 3))"),
        ("1 - 2 - 3", "(- (- 1 2) 3)"),
        ("-a as i64 * b", "(* (as (neg a) i64) b)"),
        ("a | b & c == d", "(== (| a (& b c)) d)"),
        ("a || b && !c", "(or a (and b (not c)))"),
        ("a = b += 1", "(= a (+= b 1))"),
        ("a << 1 + 2", "(<< a (+ 1 2))"),
        ("a ^ b | c & d ^ e", "(| (^ a b) (^ (& c d) e))"),
        ("(1 + 2) * 3", "(* (+ 1 2) 3)"),
        ("-f(1, 2)(3,)", "(neg (call (call f 1 2) 3))"),
        ("(a < b) == (c < d)", "(== (< a b) (< c d))"),
        ("return a + 1", "(return (+ a 1))"),
        ("0xffu8 + 1.5f32", "(+ 255u8 1.5f32)"),
        ("*p + -*q", "(+ (deref p) (neg (deref q)))"),
        ("&x as *u8", "(as (address x) *u8)"),
        ("&*p[i + 1][2]", "(address (deref (index (index p (+ i 1)) 2)))"),
        ("a && &&b == &c", "(and a (== (address (address b)) (address c)))"),
        ("a--*b", "(- a (neg (deref b)))"),
        ("*f(&x)[0] = 1", "(= (deref (index (call f (address x)) 0)) 1)"),
        ("-a.b.c(1).d[2]", "(neg (index (field (method c (field a b) 1) d) 2))"),
        ("&a.b as *u8", "(as (address (field a b)) *u8)"),
        ("t.0.1 + t.1 .0", "(+ (field (field t 0) 1) (field (field t 1) 0))"),
        ("P::new(1).x", "(field (call P::new 1) x)"),
        ("P { x: a.b, y }.x", "(field (struct P (x (field a b)) (y y)) x)"),
        ("(a.f)(1)", "(call (field a f) 1)"),
        ("(1, 2.5)", "(tuple 1 2.5)"),
        ("(1,)", "(tuple 1)"),
        ("()", "(tuple)"),
        ("((a), (b, ()))", "(tuple a (tuple b (tuple)))"),
        (
            "if (P { x: 1 }) == f(P { x: 2 }) { }",
            "(if (== (struct P (x 1)) (call f (struct P (x 2)))) (block))",
        ),
    ] {
        assert_eq!(expr(source), want);
    }
}

#[test]
fn if_and_blocks_are_expressions() {
    assert_eq!(expr("1 + if a { 2 } else { 3 }"), "(+ 1 (if a (block (tail 2)) (block (tail 3))))");
    assert_eq!(expr("if a { } else if b { }"), "(if a (block) (if b (block)))");
    assert_eq!(expr("{ let x: i32; x }"), "(block (let x (type i32)) (tail x))");
}

#[test]
fn loops_with_labels() {
    for (source, want) in [
        ("loop { }", "(loop (block))"),
        ("'a: loop { break 'a; }", "(loop 'a (block (break 'a)))"),
        ("'a: while p { continue 'a; }", "(while 'a p (block (continue 'a)))"),
        ("'a: while let 1 = x { }", "(while 'a (let 1 x) (block))"),
        ("'a: for x in y { }", "(for 'a x y (block))"),
        ("let x = 'a: loop { };", "(let x (loop 'a (block)))"),
        ("1 + loop { }", "(+ 1 (loop (block)))"),
    ] {
        let tree = tree(&format!("fn f() {{ {source} }}"));
        assert!(tree.contains(want), "{source}: {tree}");
    }
    // They end a statement, like the other blocks.
    assert_eq!(codes("fn f() { loop { } 'a: loop { } -1; 'b: while p { } loop { } }"), []);
}

#[test]
fn break_values() {
    for (source, want) in [
        ("break", "break"),
        ("break 1 + 2", "(break (+ 1 2))"),
        ("break 'a", "(break 'a)"),
        ("break 'a 1", "(break 'a 1)"),
        ("break 'a 'b'", "(break 'a 'b')"),
        ("break -1", "(break (neg 1))"),
        ("break { 1 }", "(break (block (tail 1)))"),
        ("break 'a: loop { }", "(break (loop 'a (block)))"),
        ("break 'a 'b: loop { }", "(break 'a (loop 'b (block)))"),
        ("break loop { }", "(break (loop (block)))"),
        ("(break, break)", "(tuple break break)"),
        ("match a { 1 => break, _ => break 2 }", "(match a (arm 1 break) (arm _ (break 2)))"),
        ("if break { } else { }", "(if break (block) (block))"),
        ("if (break { true }) { }", "(if (break (block (tail true))) (block))"),
        ("while break 'a { }", "(while (break 'a) (block))"),
    ] {
        assert_eq!(expr(source), want, "{source}");
    }
}

#[test]
fn for_loops() {
    for (source, want) in [
        ("for i in 0..n { i }", "(for i (.. 0 n) (block (tail i)))"),
        ("for i in (0..=n) { }", "(for i (..= 0 n) (block))"),
        ("'a: for _ in 0..3 { break 'a; }", "(for 'a _ (.. 0 3) (block (break 'a)))"),
        ("for (a, mut b) in pairs { }", "(for (tuple a mut b) pairs (block))"),
        ("for &x in &s[1..] { }", "(for (& x) (address (index s (.. 1 _))) (block))"),
        ("for x in f(P { a: 1 }) { }", "(for x (call f (struct P (a 1))) (block))"),
        ("for x in x { } -1;", "(for x x (block)) (neg 1)"),
        ("for i in a.. { }", "(for i (.. a _) (block))"),
        ("for i in a.. { b; }\n { c; }", "(for i (.. a _) (block b)) (tail (block c))"),
        ("for i in break { }", "(for i break (block))"),
        ("for i in { a }..b { }", "(for i (.. (block (tail a)) b) (block))"),
        ("for i in { a } { }", "(for i (block (tail a)) (block))"),
        ("for i in { a }\n { }", "(for i (block (tail a)) (block))"),
        ("1 + for x in y { }", "(+ 1 (for x y (block)))"),
    ] {
        let source = format!("fn f() {{ {source} }}");
        let tree = tree(&source);
        assert!(tree.contains(want), "{source}: {tree}");
    }
}

#[test]
fn mistakes_in_for_loops_are_one_error() {
    for (source, message) in [
        ("for i 0..n { i; }", "expected `in`, found a number"),
        // This reads like the pattern `P { }`.
        ("for i { } 3;", "expected `in`, found a number"),
        ("for i { g(i); }", "expected `,` or `}`, found `(`"),
        ("for i { g(i); } while i { h(); } i;", "expected `,` or `}`, found `(`"),
        ("for P { x y } in ps { x; }", "expected `,` or `}`, found name `y`"),
        ("for in x { }", "expected a variable name, found `in`"),
        ("for i in { }", "expected what the loop goes through, found `{`"),
        ("for i in { i; }\n i;", "expected what the loop goes through, found `{`"),
        ("for i in { i; };", "expected what the loop goes through, found `{`"),
        ("for i in 0..= { }", "expected the last number of the range, found `{`"),
        ("for i in 0..{ 3 } { i; }", "a block at the end of a range needs parentheses here"),
        ("for i in 0..={ let a = 3; a } { i; }", "a block at the end of a range needs parentheses here"),
        ("for i in 0..{ 3 } + 1 { i; }", "a block at the end of a range needs parentheses here"),
        ("for i in 0..{ 3 }.x { i; }", "a block at the end of a range needs parentheses here"),
        ("for i in 0..={ 3 } as u8 { i; }", "a block at the end of a range needs parentheses here"),
        ("for i in { i; } let a = 3;", "expected what the loop goes through, found `{`"),
        ("for i in { i; } g(i);", "expected what the loop goes through, found `{`"),
        ("for i in P { a: 1 } { }", "a struct literal needs parentheses here"),
        ("for i in 0..3 i;", "expected `{`, found name `i`"),
        ("for (i = 0; i < 3; i++) { i; }", "a `for` goes through values, and has no condition"),
        ("for (int i = 0; i < 3; i++) { i; }", "a `for` goes through values, and has no condition"),
        ("for (;;) { }", "a `for` goes through values, and has no condition"),
        ("for i = 0; i < 3; i++ { i; }", "a `for` goes through values, and has no condition"),
        ("for i = 0; i < 3 { i; }", "a `for` goes through values, and has no condition"),
        ("for (i = 0; i < 3; i++) g(i);", "a `for` goes through values, and has no condition"),
        ("for i = 3 { i; }", "expected `in`, found `=`"),
        ("for i; \n i;", "expected `in`, found `;`"),
        ("for i : x { i; }", "expected `in`, found `:`"),
        ("for i in 0..3 { } else { }", "expected an expression, found `else`"),
    ] {
        let errors = parsed(&format!("fn f() {{ {source} }} fn g() {{ }}")).errors;
        let messages: Vec<_> = errors.iter().map(|error| error.message.as_str()).collect();
        assert_eq!(messages, [message], "{source}");
    }
}

/// The braces of the body can end up in the pattern. Then there is no body, but that isn't another mistake.
#[test]
fn a_broken_pattern_in_a_head_is_one_error() {
    for head in ["if let P", "while let P", "for p"] {
        for rest in ["{ g(v); } v;", "{ g(v); }", "{ x y } = v { x; }", "{ g(v); }\n while v { v; }"] {
            let messages: Vec<_> = parsed(&format!("fn f() {{ {head} {rest} }} fn g() {{ }}"))
                .errors
                .iter()
                .map(|error| error.message.clone())
                .collect();
            assert_eq!(messages.len(), 1, "{head} {rest}: {messages:?}");
        }
    }
}

#[test]
fn mistakes_in_labels_are_one_error() {
    for (source, help) in [
        ("'a: { }", "only `loop`, `while` and `for` can have a label"),
        ("'a: if p { }", "only `loop`, `while` and `for` can have a label"),
        ("'a: x = 1;", "only `loop`, `while` and `for` can have a label"),
        ("'a: 'b: loop { }", "a loop can have only one label"),
        ("'loop: loop { }", "it is a keyword"),
        ("'_: loop { }", "names use the letters a to z, digits and `_`, and don't start with a digit"),
    ] {
        assert_eq!(self::help(&format!("fn f() {{ {source} }} fn g() {{ }}")), help, "{source}");
    }
    let many = format!("fn f() {{ {} loop {{ }} }}", "'a: ".repeat(100_000));
    assert_eq!(codes(&many), [E0100]);
    assert_eq!(codes("fn f() { let x = 1 'a: loop { } } fn g() { }"), [E0101]);
    assert_eq!(codes("fn f() { continue 'a 1; } fn g() { }"), [E0100]);
}

#[test]
fn a_block_at_the_start_of_a_statement_ends_it() {
    assert_eq!(tree("fn f() { if a { } -1 }"), "(fn f () (block (if a (block)) (tail (neg 1))))\n");
    assert_eq!(tree("fn f() { while a { } (b) }"), "(fn f () (block (while a (block)) (tail b)))\n");
}

#[test]
fn block_like_statements_need_no_semicolon() {
    assert_eq!(codes("fn f() { if a { } while b { } { } c }"), []);
    assert_eq!(codes("fn f() { if a { }; ; c; }"), []);
}

#[test]
fn sample_program_snapshot() {
    insta::assert_snapshot!(tree(include_str!("../../../../tests/run/sum.crust")));
}

#[test]
fn one_mistake_one_error() {
    for (source, want) in [
        ("fn f() { let x = 1 let y = 2; }", vec![E0101]),
        ("fn f() { let = 1; let y = ; } fn g() { 1 + }", vec![E0100, E0100, E0100]),
        ("fn f( { } fn g() { }", vec![E0102]),
        ("fn f() { (1 + 2; }", vec![E0102]),
        ("fn f() { a < b < c; }", vec![E0103]),
        ("fn f() { a < b == c > d; }", vec![E0103]),
        ("trait X { a: i32 } fn g() { }", vec![E0100]),
        ("fn f() { a b c; d; }", vec![E0100]),
        ("fn f() { g(1 2); g(1; }", vec![E0100, E0102]),
        ("fn f() { g(1, *, 3); }", vec![E0100]),
        ("fn f(a i32, b: i32) -> { }", vec![E0100, E0100]),
        ("fn f() { if a b { c d } else { e; } }", vec![E0100, E0100]),
        ("fn f() { if { 1 }", vec![E0100]),
        ("fn f() { ) ] else }", vec![E0100]),
        ("fn f() { } } fn g() { }", vec![E0100]),
        ("fn f(); fn g() { }", vec![E0100]),
        ("fn (a: i32) { } fn g() { }", vec![E0100]),
        ("extern \"C\" { fn a() fn b() { } }", vec![E0101, E0100]),
        ("extern { fn a(); }", vec![E0100]),
        ("fn", vec![E0100]),
        ("", vec![]),
    ] {
        assert_eq!(codes(source), want, "{source}");
    }
}

#[test]
fn an_invalid_token_is_reported_only_once() {
    for source in [
        "fn f() { let x = 0b12; }",
        "fn f() { a § b; }",
        "fn f() { let § = 1; }",
        "fn f(§) { }",
        "§ fn f() { }",
    ] {
        assert_eq!(codes(source).len(), 1, "{source}");
    }
}

#[test]
fn a_missing_semicolon_is_marked_after_the_previous_token() {
    let errors = parsed("fn f() {\n    let x = 1\n    let y = 2;\n}").errors;
    assert_eq!((errors[0].primary.span.start, errors[0].primary.span.end), (22, 22));
    assert_eq!(errors[0].message, "missing `;`");
}

#[test]
fn an_unclosed_bracket_shows_both_ends() {
    let errors = parsed("fn f() { (1 + 2; }").errors;
    assert_eq!(errors[0].primary.span.start, 9);
    assert_eq!(errors[0].primary.text, "never closed");
    assert_eq!(
        (errors[0].secondary[0].span.start, errors[0].secondary[0].text.as_str()),
        (15, "expected `)` before this")
    );

    let errors = parsed("fn f() {\n    a;\n\nfn g() { }").errors;
    assert_eq!((errors.len(), errors[0].code, errors[0].primary.span.start), (1, E0102, 7));
}

#[test]
fn code_after_a_broken_function_is_still_parsed() {
    assert_eq!(functions("fn f( { } fn g() { }"), ["f", "g"]);
    assert_eq!(functions("fn f() { let x = (1 { ; ] } } fn g() { }"), ["f", "g"]);
    assert_eq!(functions("struct X { a: i32 } fn g() { }"), ["g"]);
}

#[test]
fn code_after_a_broken_statement_is_still_parsed() {
    assert_eq!(
        parsed("fn f() { let x =\n let y = 2; y }").tree,
        "(fn f () (block (let x error) (let y 2) (tail y)))\n"
    );
    assert_eq!(
        parsed("fn f(a: i32 b: i32) { }").tree,
        "(fn f ((a i32) (b i32)) (block))\n",
        "a missing comma doesn't lose the next parameter"
    );
}

#[test]
fn only_a_function_with_a_broken_signature_is_marked() {
    let broken = |source: &str| match &parsed(source).file.items[0] {
        Item::Fn(function) => function.signature_is_broken,
        _ => panic!("{source}"),
    };
    assert!(broken("fn f( { }"));
    assert!(broken("fn f(a: §) { }"));
    assert!(!broken("fn f() { 1 + }"));
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let parentheses = |deep| codes(&format!("fn f() {{ {}1{} }}", "(".repeat(deep), ")".repeat(deep)));
    assert_eq!(parentheses(100_000), [E0105]);
    assert_eq!(parentheses(1_900), []);

    let deep = 5_000;
    let nested = |open: &str, middle: &str, close: &str| {
        codes(&format!("fn f() {{ {}{middle}{} }} fn g() {{ 1 + }}", open.repeat(deep), close.repeat(deep)))
    };
    for (open, middle, close) in [
        ("(", "1", ")"),
        ("{", "1", "}"),
        ("-", "1", ""),
        ("a = ", "1", ""),
        ("1 + ", "1", ""),
        ("", "1", " as i32"),
        ("", "f", "()"),
        ("f(", "1", ")"),
        ("if a { } else ", "{ }", ""),
        ("if a { ", "1", " }"),
        ("return ", "1", ""),
        ("", "a", ".b"),
        ("", "a", ".b()"),
        ("P { a: ", "1", " }"),
        ("(1, ", "2", ")"),
    ] {
        assert_eq!(nested(open, middle, close), [E0105, E0100], "{open}{middle}{close}");
    }
    let sum = |terms| codes(&format!("fn f() {{ {} }}", vec!["1"; terms].join("+")));
    assert_eq!(sum(5_000), [E0105]);
    assert_eq!(sum(1_500), []);
}

#[test]
fn a_long_function_is_not_a_deep_one() {
    for statement in
        ["a = 1; ", "a += b * 2; ", "let x = -a as i32; ", "f(a); ", "if a { b } ", "{ a = 1; } "]
    {
        assert_eq!(codes(&format!("fn f() {{ {} }}", statement.repeat(5_000))), [], "{statement}");
    }
    let arguments = "a = b + 1, ".repeat(5_000);
    assert_eq!(codes(&format!("fn f() {{ g({arguments}); }}")), []);
}

#[test]
fn parentheses_do_not_add_height() {
    let source = format!("fn f() {{ {}a{} }}", "(1 + ".repeat(900), ")".repeat(900));
    assert_eq!(codes(&source), []);
}

#[test]
fn long_chains_inside_deep_nesting_add_up() {
    // Each level is shallow on its own, but the finished tree would be 10,000 levels high.
    let level = " + 1".repeat(100);
    let source = format!("fn f() {{ {}1{} }}", "(".repeat(100), format!("{level})").repeat(100));
    assert_eq!(codes(&source), [E0105]);
}

#[test]
fn many_mistakes_take_linear_time() {
    for garbage in ["( ; ] ", "f ( 1 ; ", "{ ( } ) ", "let x = ( { ; } "] {
        let source = format!("fn f() {{ {} }}", garbage.repeat(20_000));
        let start = std::time::Instant::now();
        assert!(!codes(&source).is_empty());
        assert!(start.elapsed().as_secs() < 5, "{garbage}: took {:?}", start.elapsed());
    }
}

#[test]
fn what_the_lexer_reports_is_not_reported_again() {
    for source in [
        "fn f() { let a = $5; }",
        "fn f() { let a = “x”; }",
        "fn f() { 40 § 2 }",
        "fn f() { g(1 § 2, § 3, 4 §); }",
        "fn f() { $\n g(); }",
        "fn f() { g() $\n g(); let a = 1; @ }",
        "fn f() { if $ { g(); } while a $ { } }",
        "fn f(a: $int, b: i32) -> § { }",
        "fn f() { let $a = 1; 1 + 0b2 + 3; }",
        "@ fn f() { } $",
    ] {
        let found = codes(source);
        let is_lexical = |code: &Code| matches!(code, Code::E0001 | Code::E0003);
        assert!(!found.is_empty() && found.iter().all(is_lexical), "{source}: {found:?}");
    }
    let many = format!("fn f() {{ {} }}", "$ 1 ".repeat(5_000));
    assert!(codes(&many).iter().all(|code| *code == Code::E0001));
}

#[test]
fn a_reported_character_does_not_stop_the_parser() {
    assert_eq!(codes("fn f() { $\n) }"), [Code::E0001, Code::E0100]);
    assert_eq!(codes("fn f() { $\n, 1; $\n] g(); }"), [Code::E0001, Code::E0100, Code::E0001, Code::E0100]);
}

#[test]
fn a_forgotten_arrow_is_explained() {
    let parsed = parsed("fn f(a: i32) i32 { a }");
    assert_eq!(parsed.errors[0].message, "expected `->` or `{`, found name `i32`");
    assert_eq!(parsed.errors[0].help.as_deref(), Some("write `->` before the type of the result"));
    assert_eq!(parsed.tree, tree("fn f(a: i32) -> i32 { a }"));
    assert_eq!(codes("fn f() -> i32 = 5 { } fn g() { }"), [Code::E0100]);
    assert_eq!(codes("fn f() 5 { } fn g() 6 { }"), [Code::E0100; 2]);
}

#[test]
fn junk_in_an_extern_block_does_not_hide_the_rest() {
    let source = "extern \"C\" { const X: i32; fn a(); struct S { x: i32 } fn b(); 5 }";
    let Item::Extern(block) = &parsed(source).file.items[0] else { panic!("expected a block") };
    assert_eq!(block.fns.len(), 2);
    assert_eq!(codes(source), [Code::E0100; 3]);
    assert_eq!(codes("extern \"C\" { fn a(); 5"), [Code::E0102]);
    assert_eq!(codes("extern \"C\" {\n let x = 1;\n fn a();\n}"), [Code::E0100]);
}

#[test]
fn keywords_of_later_versions_are_reserved() {
    for word in [
        "const", "dyn", "enum", "for", "impl", "in", "loop", "match", "move", "restrict", "self", "static",
        "struct", "super", "trait", "type", "use", "where",
    ] {
        assert_eq!(codes(&format!("fn f() {{ let {word} = 1; }}")), [E0100], "{word}");
        assert_eq!(codes(&format!("fn f(a: i32, {word}: i32, b: i32) {{ }}")), [E0100], "{word}");
    }
    assert_eq!(help("fn f() { let match = 1; }"), "`match` is a keyword; use another name");
    assert_eq!(help("fn f(type: i32) { }"), "`type` is a keyword; use another name");
    assert_eq!(help("fn in() { }"), "`in` is a keyword; use another name");
    assert_eq!(codes("fn f() { let\n}\nfn g() { }"), [E0100], "a keyword on the next line is something else");
}

#[test]
fn increment_is_one_error() {
    assert_eq!(codes("fn f() { let mut i = 0; i++; i--; }"), [E0100, E0100]);
    assert_eq!(help("fn f() { let mut i = 0; i++; }"), "write `i += 1`");
    assert_eq!(help("fn f() { let mut i = 0; i-- }"), "write `i -= 1`");
    assert_eq!(help("fn f() { while i++ < 3 { } }"), "write `i += 1`");
    assert_eq!(help("fn f() { let mut i = 0; ++i; }"), "write `i += 1`");
    assert_eq!(codes("fn f() { 1++; g(i--, ++2); }"), [E0100; 3]);
}

#[test]
fn two_signs_in_a_row_can_be_right() {
    assert_eq!(expr("x - -1"), "(- x (neg 1))");
    assert_eq!(expr("x--1"), "(- x (neg 1))");
    assert_eq!(expr("- -1"), "(neg (neg 1))");
}

#[test]
fn long_else_if_chains_give_one_error() {
    let chain = |links| {
        let source = format!("fn f() {{ {}{{ }} }} fn g() {{ }}", "if a { b; } else ".repeat(links));
        codes(&source)
    };
    assert_eq!(chain(3_000), [E0105]);
    assert_eq!(chain(1_500), []);
}

#[test]
fn an_underscore_stands_for_something_unused() {
    assert_eq!(tree("fn f(_: i32, _: i32) { let _ = 1; }"), "(fn f ((_ i32) (_ i32)) (block (let _ 1)))\n");
    assert_eq!(codes("fn f() { _; }"), [E0100]);
    assert_eq!(codes("fn f() { _ = 1; }"), [E0100]);
}

#[test]
fn increments_are_found_everywhere() {
    for (source, place) in [
        ("a * i++;", "i"),
        ("-i++;", "i"),
        ("i++ as f64;", "i"),
        ("i++ - 1;", "i"),
        ("i++ + 1;", "i"),
        ("return ++i;", "i"),
        ("g(1, ++i, 2);", "i"),
        ("g(i++, 2);", "i"),
        ("g(++1);", "…"),
    ] {
        assert_eq!(help(&format!("fn f() {{ {source} }}")), format!("write `{place} += 1`"), "{source}");
    }
    assert_eq!(expr("a - --b"), "(- a (neg (neg b)))");
    assert_eq!(expr("a--b"), "(- a (neg b))");
}

#[test]
fn pointer_types() {
    assert_eq!(
        tree("extern \"C\" { fn g(p: *u8, q: *const *const i32) -> **i32; }"),
        "(extern \"C\" (fn g ((p *u8) (q *const *const i32)) **i32))\n"
    );
}

#[test]
fn references_and_mutable_pointers_get_a_hint() {
    for (source, want) in [
        ("fn f(p: &i32) { }", "Crust has pointers instead of references: write `*const T` or `*T`"),
        ("fn f(p: &mut i32) { }", "Crust has pointers instead of references: write `*const T` or `*T`"),
        ("fn f(p: &[i32]) { }", "Crust has pointers instead of references: write `*const T` or `*T`"),
        (
            "fn f(p: *mut i32) { }",
            "write `*T`; a pointer can change what it points to unless it is `*const T`",
        ),
        (
            "fn f(restrict p: *mut i32) { }",
            "write `*T`; a pointer can change what it points to unless it is `*const T`",
        ),
        ("fn f() { g(&mut x); }", "write `&x`; it can change `x` if that is declared with `let mut`"),
        ("fn f() { g(&&mut x); }", "write `&x`; it can change `x` if that is declared with `let mut`"),
    ] {
        assert_eq!(codes(source), [E0100], "{source}");
        assert_eq!(help(source), want, "{source}");
    }
}

#[test]
fn references_are_read_as_pointers() {
    let source = "fn f(p: &i32, q: &mut i32, r: &&i32, s: &mut *u8) -> &i32 { }";
    let want = "(fn f ((p *const i32) (q *i32) (r *const *const i32) (s **u8)) *const i32 (block))\n";
    assert_eq!(parsed(source).tree, want);
    let source = "fn f(a: &[i32], b: &mut [i32], c: &&[i32], d: &[i32; 2]) { }";
    let want = "(fn f ((a *const [i32]) (b *[i32]) (c *const *const [i32]) (d *const [i32; 2])) (block))\n";
    assert_eq!(parsed(source).tree, want);
}

#[test]
fn an_index_that_is_not_closed_is_one_error() {
    assert_eq!(codes("fn f() { p[1; } fn g() { }"), [E0102]);
    assert_eq!(codes("fn f() { p[1 2]; } fn g() { }"), [E0100]);
    assert_eq!(codes("fn f() { p[]; }"), [E0100]);
}

#[test]
fn deeply_nested_types_are_one_error() {
    let source = |stars: usize| format!("fn f(p: {}i32) {{ }} fn g() {{ }}", "*".repeat(stars));
    assert_eq!(codes(&source(1_990)), []);
    assert_eq!(codes(&source(100_000)), [E0105]);
    with_deep_stack(|| assert_eq!(functions(&source(100_000)), ["f", "g"]));
    let cast = format!("fn f() {{ 0 as {}i32; }}", "*".repeat(100_000));
    assert_eq!(codes(&cast), [E0105]);
}

#[test]
fn structs() {
    let source = "pub struct P { pub x: f64, y: (i32, *P), } struct Meters(f64, pub u8); struct Marker; struct Empty { }";
    let want =
        "(pub struct P (x f64) (y (i32 *P)))\n(struct Meters (f64) (u8))\n(struct Marker)\n(struct Empty)\n";
    assert_eq!(tree(source), want);
    assert_eq!(tree("fn f(a: (i32), b: (i32,), c: ()) { }"), "(fn f ((a i32) (b (i32)) (c ())) (block))\n");
}

#[test]
fn methods() {
    let source = "impl P { fn a(self) { } pub fn b(*self, n: i32) -> Self { self.x } fn c(*const self); fn d() { Self::a } }";
    assert_eq!(
        parsed(source).tree,
        "(impl P (fn a (self) (block)) (pub fn b (*self (n i32)) Self (block (tail (field self x)))) \
         (fn c (*const self) (block (tail error))) (fn d () (block (tail Self::a))))\n"
    );
    assert_eq!(codes(source), [E0100], "only `c` has no body");
}

#[test]
fn misplaced_and_borrowed_receivers_are_explained() {
    let borrowed = "write `*self` to change the value, or `*const self` to only read it";
    let mutable = "write `*T`; a pointer can change what it points to unless it is `*const T`";
    for (source, want) in [
        ("impl P { fn f(&self) { } }", borrowed),
        ("impl P { fn f(&mut self, a: i32) { } }", borrowed),
        ("impl P { fn f(&restrict self) { } }", borrowed),
        ("impl P { fn f(restrict &self) { } }", borrowed),
        ("impl P { fn f(restrict &mut self) { } }", borrowed),
        ("impl P { fn f(*&self) { } }", borrowed),
        ("impl P { fn f(&&self) { } }", borrowed),
        ("impl P { fn f(**self) { } }", "write `self`, `*self` or `*const self`"),
        ("impl P { fn f(restrict mut self) { } }", "write `self`, `*self` or `*const self`"),
        ("impl P { fn f(mut self, a: i32) { } }", "write `self`, `*self` or `*const self`"),
        ("impl P { fn f(mut &self) { } }", borrowed),
        ("impl P { fn f(*mut self) { } }", mutable),
        ("impl P { fn f(restrict *mut self) { } }", mutable),
        ("impl P { fn f(restrict *const mut self) { } }", mutable),
        ("impl P { fn f(self: *P) { } }", "write `self`, `*self` or `*const self`, without a type"),
        ("impl P { fn f(a: i32, *self) { } }", "write it before the other parameters"),
        ("fn f(*self) { }", "put the function in an `impl` block, or give the parameter a name and a type"),
        ("extern \"C\" { fn f(self); }", "give the parameter a name and a type"),
    ] {
        assert_eq!(codes(source), [E0100], "{source}");
        assert_eq!(help(source), want, "{source}");
    }
}

#[test]
fn a_parameter_with_mut_is_explained() {
    let method = "write `self`, `*self` or `*const self`, without a type";
    let change = "leave out the `mut`; to change `a`, write `let mut a = a;` in the function";
    let missing = "leave out the `mut`, and give the parameter a name";
    for (source, want, tree) in [
        ("fn f(mut a: i32, b: i32) { }", change, "(a i32) (b i32)"),
        ("fn f(mut _: i32, b: i32) { }", "leave out the `mut`", "(_ i32) (b i32)"),
        ("fn f(mut: i32, b: i32) { }", missing, "(b i32)"),
        ("fn f(b: i32, mut) { }", missing, "(b i32)"),
        ("fn f(mut mut a: i32, b: i32) { }", change, "(a i32) (b i32)"),
        ("fn f(mut fn: i32, b: i32) { }", "`fn` is a keyword; use another name", "(b i32)"),
        ("fn f(mut (a, c): i32, b: i32) { }", "leave out the `mut`", "(b i32)"),
        ("fn f(b: i32, match) { }", "`match` is a keyword; use another name", "(b i32)"),
        ("impl P { fn f(mut self: *P, b: i32) { } }", method, "(b i32)"),
    ] {
        assert_eq!((codes(source), help(source)), (vec![E0100], want.into()), "{source}");
        assert!(
            parsed(source).tree.contains(&format!("(fn f ({tree})")),
            "{source}: {}",
            parsed(source).tree
        );
    }
}

#[test]
fn restrict() {
    let source = "fn f(restrict a: *N, restrict b: *const N, c: *[N], restrict d: str, restrict e: M, restrict _: **N) { }";
    let want = "(fn f ((restrict a *N) (restrict b *const N) (c *[N]) (restrict d str) (restrict e M) \
                (restrict _ **N)) (block))\n";
    assert_eq!(tree(source), want);
    let source = "impl N { fn f(restrict *self, restrict p: *N) { } fn g(restrict *const self) { } fn h(restrict self) { } }";
    let want = "(impl N (fn f (restrict *self (restrict p *N)) (block)) (fn g (restrict *const self) (block)) \
                (fn h (restrict self) (block)))\n";
    assert_eq!(tree(source), want);
    let source = "extern \"C\" { fn f(restrict a: *u8); }";
    assert_eq!(tree(source), "(extern \"C\" (fn f ((restrict a *u8))))\n");
    // It is a word like any other in the language before this one.
    assert_eq!(codes("fn alias(alias: i32) { }"), []);
}

#[test]
fn a_misplaced_restrict_is_one_error_and_changes_nothing_else() {
    let param = "it belongs before the name of a parameter, as in `restrict p: *T`";
    let receiver = "write it before the `*`, as in `restrict *self`";
    let once = "write it once";
    for (source, want, without) in [
        ("fn f(q: *restrict i32) { }", param, "fn f(q: *i32) { }"),
        ("fn f(q: *const restrict i32) { }", param, "fn f(q: *const i32) { }"),
        ("fn f(q: *restrict const i32) { }", param, "fn f(q: *const i32) { }"),
        ("fn f(q: restrict *const [i32]) { }", param, "fn f(q: *const [i32]) { }"),
        ("fn f(q: *restrict [i32]) { }", param, "fn f(q: *[i32]) { }"),
        ("fn f(q: **restrict i32) { }", param, "fn f(q: **i32) { }"),
        ("fn f(q: *restrict restrict i32) { }", param, "fn f(q: *i32) { }"),
        ("fn f(q: (*restrict i32, i32)) { }", param, "fn f(q: (*i32, i32)) { }"),
        ("fn f(restrict q: *restrict i32) { }", param, "fn f(restrict q: *i32) { }"),
        ("extern \"C\" { fn f(q: *restrict i32); }", param, "extern \"C\" { fn f(q: *i32); }"),
        ("fn f() -> *restrict i32 { p }", param, "fn f() -> *i32 { p }"),
        ("fn f() -> restrict str { p }", param, "fn f() -> str { p }"),
        ("struct S { a: *restrict i32 }", param, "struct S { a: *i32 }"),
        ("struct S { restrict a: *i32, b: i32 }", param, "struct S { a: *i32, b: i32 }"),
        ("struct S(restrict str);", param, "struct S(str);"),
        ("fn f(q: *i32) { let p: *restrict i32 = q; }", param, "fn f(q: *i32) { let p: *i32 = q; }"),
        ("fn f(q: *i32) { let restrict p = q; }", param, "fn f(q: *i32) { let p = q; }"),
        ("fn f(q: *i32) { let restrict mut p = q; }", param, "fn f(q: *i32) { let mut p = q; }"),
        ("fn f(q: *i32) { q as *const restrict u8; }", param, "fn f(q: *i32) { q as *const u8; }"),
        ("static A: *restrict i32 = &B;", param, "static A: *i32 = &B;"),
        ("fn f() { let (restrict a, b) = c; }", param, "fn f() { let (a, b) = c; }"),
        ("fn f() { let (a, restrict mut b) = c; }", param, "fn f() { let (a, mut b) = c; }"),
        ("fn f() { if let M::A(restrict p) = m { } }", param, "fn f() { if let M::A(p) = m { } }"),
        (
            "fn f() { match m { M::A(restrict _) => 1, _ => 2 } }",
            param,
            "fn f() { match m { M::A(_) => 1, _ => 2 } }",
        ),
        ("fn f() { match m { restrict a => 1 } }", param, "fn f() { match m { a => 1 } }"),
        ("fn f() { let P { restrict x, y } = p; }", param, "fn f() { let P { x, y } = p; }"),
        ("fn f() { let P { x: restrict z, y } = p; }", param, "fn f() { let P { x: z, y } = p; }"),
        ("fn f() { let P { y, restrict mut x } = p; }", param, "fn f() { let P { y, mut x } = p; }"),
        ("fn f() { let (restrict &a, b) = c; }", param, "fn f() { let (&a, b) = c; }"),
        ("fn f() { let (restrict (a, b), c) = d; }", param, "fn f() { let ((a, b), c) = d; }"),
        ("fn f() { let restrict (a, b) = c; }", param, "fn f() { let (a, b) = c; }"),
        ("fn f() { let restrict restrict a = c; }", param, "fn f() { let a = c; }"),
        ("fn f() { let restrict P { x, y } = p; }", param, "fn f() { let P { x, y } = p; }"),
        (
            "fn f() { match n { restrict 1 | 2 => 3, _ => 4 } }",
            param,
            "fn f() { match n { 1 | 2 => 3, _ => 4 } }",
        ),
        (
            "fn f() { match n { 1 | restrict -2 => 3, _ => 4 } }",
            param,
            "fn f() { match n { 1 | -2 => 3, _ => 4 } }",
        ),
        ("fn f() { restrict let p = q; g(p) }", param, "fn f() { let p = q; g(p) }"),
        ("fn f() { restrict let (a, mut b) = c; }", param, "fn f() { let (a, mut b) = c; }"),
        ("static mut restrict A: *i32 = &B;", param, "static mut A: *i32 = &B;"),
        ("static restrict mut A: *i32 = &B;", param, "static mut A: *i32 = &B;"),
        ("static restrict A: *i32 = &B;", param, "static A: *i32 = &B;"),
        ("fn f(p restrict: *i32) { }", param, "fn f(p: *i32) { }"),
        ("struct S { a restrict: *i32 }", param, "struct S { a: *i32 }"),
        ("static A restrict: *i32 = &B;", param, "static A: *i32 = &B;"),
        ("fn f restrict (p: *i32) { }", param, "fn f(p: *i32) { }"),
        ("extern \"C\" restrict { fn f(); }", param, "extern \"C\" { fn f(); }"),
        ("enum E restrict { A, B }", param, "enum E { A, B }"),
        (
            "fn f() { match n { restrict | 1 | 2 => 3, _ => 4 } }",
            param,
            "fn f() { match n { | 1 | 2 => 3, _ => 4 } }",
        ),
        // C++ has it there for the `this` of a method.
        ("fn f(p: *i32) restrict { }", param, "fn f(p: *i32) { }"),
        ("fn f(p: *i32) restrict -> i32 { 1 }", param, "fn f(p: *i32) -> i32 { 1 }"),
        ("impl P { fn f(*self) restrict { } }", param, "impl P { fn f(*self) { } }"),
        ("extern \"C\" { fn f(q: *i32) restrict; }", param, "extern \"C\" { fn f(q: *i32); }"),
        ("impl P { fn f(*restrict self) { } }", receiver, "impl P { fn f(*self) { } }"),
        ("impl P { fn f(*const restrict self) { } }", receiver, "impl P { fn f(*const self) { } }"),
        ("impl P { fn f(*restrict const self) { } }", receiver, "impl P { fn f(*const self) { } }"),
        ("impl P { fn f(restrict restrict *self) { } }", once, "impl P { fn f(restrict *self) { } }"),
        ("fn f(restrict restrict q: *i32) { }", once, "fn f(restrict q: *i32) { }"),
        ("fn f(restrict restrict restrict q: *i32) { }", once, "fn f(restrict q: *i32) { }"),
    ] {
        assert_eq!(codes(source), [E0106], "{source}");
        assert_eq!(help(source), want, "{source}");
        assert_eq!(parsed(source).tree, tree(without), "{source}");
    }
}

#[test]
fn restrict_together_with_other_mistakes() {
    for (source, want) in [
        ("fn f(restrict: *i32, b: i32) { }", "`restrict` is a keyword; use another name"),
        ("fn f(restrict) { }", "`restrict` is a keyword; use another name"),
        ("fn f() { let restrict = 1; }", "`restrict` is a keyword; use another name"),
        ("struct S { restrict: i32, b: i32 }", "`restrict` is a keyword; use another name"),
        (
            "fn f(restrict mut p: *i32) { }",
            "leave out the `mut`; to change `p`, write `let mut p = p;` in the function",
        ),
        (
            "fn f(mut restrict p: *i32) { }",
            "leave out the `mut`; to change `p`, write `let mut p = p;` in the function",
        ),
    ] {
        assert_eq!(codes(source), [E0100], "{source}");
        assert_eq!(help(source), want, "{source}");
    }
    for source in ["restrict fn f() { }", "restrict struct S { }", "fn f() { restrict p = 1; }"] {
        assert_eq!(codes(source), [E0100], "{source}");
    }
    // The brackets behind it still belong together.
    for source in [
        "extern \"C\" restrict { fn a(); 1; fn b(); }",
        "enum E restrict { A B }",
        "fn f restrict (a b: i32) { }",
    ] {
        assert_eq!(codes(source)[..1], [E0106], "{source}");
        assert_eq!(codes(source)[1..], codes(&source.replace("restrict ", "")), "{source}");
    }
    // Without a `*`, it would be a second mistake.
    for start in ["const", "mut", "dyn"] {
        let source = format!("impl P {{ fn f(restrict {start} self) {{ }} }}");
        assert_eq!(codes(&source), [E0100], "{source}");
        assert!(!parsed(&source).tree.contains("restrict"), "{source}");
    }
    for ty in ["*mut const i32", "*const const [i32]"] {
        assert_eq!(codes(&format!("fn f(restrict q: {ty}) {{ }}")), [E0100], "{ty}");
    }
    let source = "fn f(restrict p: &i32, restrict q: *mut i32) { }";
    assert_eq!(codes(source), [E0100, E0100]);
    assert_eq!(parsed(source).tree, tree("fn f(restrict p: *const i32, restrict q: *i32) { }"));
}

#[test]
fn a_struct_literal_in_a_condition_needs_parentheses() {
    for source in [
        "fn f() { if a == P { x: 1 } { } b }",
        "fn f() { while P { x, y }.x { } b }",
        "fn f() { if a { } else if P { x: 1 } == a { } b }",
    ] {
        assert_eq!(codes(source), [E0100], "{source}");
        assert_eq!(
            help(source),
            "write `(P { … })`, so that the `{` doesn't look like the start of the block"
        );
    }
    let source = "fn f() { if a == V::P { x: 1 } { } }";
    assert_eq!(
        help(source),
        "write `(V::P { … })`, so that the `{` doesn't look like the start of the block"
    );
    assert_eq!(codes("fn f() { if a { b } while a { } if a { b.c } }"), []);
    assert_eq!(codes("fn f() { if g(P { x: 1 }) && { P { x: 1 }.y } && p[P { x: 1 }.z] { } }"), []);
}

#[test]
fn broken_structs_and_literals_are_one_error() {
    for source in [
        "struct P { x f64, y: f64 } fn g() { }",
        "struct P { x: f64; y: f64 } fn g() { }",
        "struct P { x: f64 y: f64 } fn g() { }",
        "struct P { type: f64 } fn g() { }",
        "struct P { pub type: f64 } fn g() { }",
        "struct P { pub } fn g() { }",
        "struct P { pub, x: f64 } fn g() { }",
        "struct P { pub: f64 } fn g() { }",
        "struct P { x: (f64, +) } fn g() { }",
        "struct P<T> { x: T } fn g() { }",
        "struct { x: f64 } fn g() { }",
        "struct P(x: f64); fn g() { }",
        "impl { fn f() { } } fn g() { }",
        "impl P { fn f() { } x: i32 } fn g() { }",
        "impl P { x: i32 fn f() { } } fn g() { }",
        "pub impl P { } fn g() { }",
        "fn f() { P { x = 1, y: 2 }; } fn g() { }",
        "fn f() { P { 1, 2 }; } fn g() { }",
        "fn f() { a.; } fn g() { }",
        "fn f() { a.match; } fn g() { }",
        "fn f() { a.b.(1); } fn g() { }",
        "fn f() { P::; } fn g() { }",
        "fn f() { (1, 2; } fn g() { }",
        "fn f() { (1 2); } fn g() { }",
        "fn f() { struct P { x: f64 } } fn g() { }",
    ] {
        assert_eq!(codes(source).len(), 1, "{source}: {:?}", codes(source));
        assert_eq!(functions(source).last().map(String::as_str), Some("g"), "{source}");
    }
    assert_eq!(codes("struct P { x: f64 fn g() { }"), [E0102]);
    assert_eq!(codes("struct P(f64)\nfn g() { }"), [E0101]);
    assert_eq!(codes("struct P\nfn g() { }"), [E0101]);
}

#[test]
fn a_literal_can_have_any_number_of_short_fields() {
    let fields: Vec<_> = (0..3_000).map(|index| format!("f{index}")).collect();
    assert_eq!(codes(&format!("fn f() {{ P {{ {} }}; }}", fields.join(", "))), []);
}

#[test]
fn only_a_broken_struct_is_marked() {
    let broken = |source: &str| match &parsed(source).file.items[0] {
        Item::Struct(item) => item.is_broken,
        _ => panic!("{source}"),
    };
    assert!(broken("struct P { x f64 }"));
    assert!(!broken("struct P { x: f64 } fn f() { 1 + }"));
}

#[test]
fn deeply_nested_tuple_types_are_one_error() {
    let source =
        |deep: usize| format!("fn f(p: {}i32{}) {{ }} fn g() {{ }}", "(".repeat(deep), ",)".repeat(deep));
    assert_eq!(codes(&source(1_990)), []);
    assert_eq!(codes(&source(100_000)), [E0105]);
}

#[test]
fn arrays_text_and_ranges() {
    for (source, want) in [
        ("[1, a + 2,]", "(array 1 (+ a 2))"),
        ("[]", "(array)"),
        ("[[0; 2]; n][i][0]", "(index (index (repeat (repeat 0 2) n) i) 0)"),
        ("'a' as u32", "(as 'a' u32)"),
        (r#""a\n\"" == s"#, r#"(== "a\n\"" s)"#),
        (r#"puts(c"x")"#, r#"(call puts c"x")"#),
        ("&a[1..n + 1]", "(address (index a (.. 1 (+ n 1))))"),
        (
            "f(&a[..], &a[..2], &a[i..])",
            "(call f (address (index a (.. _ _))) (address (index a (.. _ 2))) (address (index a (.. i _))))",
        ),
        ("a..=b || c", "(..= a (or b c))"),
        ("p as *const [u8]", "(as p *const [u8])"),
        (r#"panic!("no")"#, r#"(panic "no")"#),
        (r#"panic!["no",]"#, r#"(panic "no")"#),
        (r#"a != b && !(c)"#, "(and (!= a b) (not c))"),
    ] {
        assert_eq!(expr(source), want, "{source}");
    }
    assert_eq!(
        tree("fn f(a: [i32; 3], b: *[u8], c: *const [[*char; 2]], d: (str, [(); 0])) { }"),
        "(fn f ((a [i32; 3]) (b *[u8]) (c *const [[*char; 2]]) (d (str [(); 0]))) (block))\n"
    );
    assert_eq!(tree("struct S([u8; 2 * 2]);"), "(struct S ([u8; (* 2 2)]))\n");
}

/// The `{` after a range in a condition starts the block.
#[test]
fn a_range_ends_before_a_block() {
    assert_eq!(expr("if a[i..] { }"), "(if (index a (.. i _)) (block))");
    assert_eq!(expr("while x.. { }"), "(while (.. x _) (block))");
}

#[test]
fn mistakes_in_arrays_and_macros_are_one_error() {
    let slice = "write `*const […]` or `*[…]` for a slice, or `[…; 3]` for an array with 3 values";
    let values = "only text without `{` and `}` works for now; showing values comes later";
    let text = "write the message, as in `panic!(\"no space left\")`";
    for (source, code, want) in [
        ("fn f(a: [i32]) { }", E0100, slice),
        ("fn f() { let a: [i32] = [1, 2]; }", E0100, slice),
        ("fn f() { [1 2]; }", E0100, ""),
        ("fn f() { [1; 2, 3]; }", E0100, ""),
        ("fn f() { [1; ]; }", E0100, ""),
        ("fn f(a: [i32; ]) { }", E0100, ""),
        ("fn f() { let a = [1, 2; }", E0102, ""),
        ("fn f() { a..=; }", E0100, ""),
        ("fn f() { panic!(); }", E0100, text),
        ("fn f() { panic!(x); }", E0100, text),
        ("fn f() { panic!(\"{}\", 1); }", E0100, values),
        ("fn f() { panic!(\"a\", 1); }", E0100, values),
        ("fn f() { panic!(\"a\" b); }", E0100, ""),
        ("fn f() { print!(\"{} § \", 1 2 ( ) ; ); }", E0204, "`panic!` is the only macro so far"),
        ("fn f() { let x = vec![1, 2, 3] + 1; }", E0204, "`panic!` is the only macro so far"),
        ("fn f() { a! { fn x() } }", E0204, "`panic!` is the only macro so far"),
    ] {
        let errors = parsed(source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!((errors[0].code, errors[0].help.as_deref().unwrap_or_default()), (code, want), "{source}");
    }
    assert_eq!(functions("fn f() { print!(1 } fn g() { }"), ["f", "g"]);
}

/// The length of an array can be in a signature, outside of any function body.
#[test]
fn a_length_that_is_nested_too_deeply_is_one_error() {
    let deep = format!("{}1{}", "(-".repeat(9_000), ")".repeat(9_000));
    for source in [
        format!("fn g() {{ 1; }} fn f(a: [i32; {deep}]) {{ x; }} fn h() {{ }}"),
        format!("fn g() {{ let a: [i32; {deep}] = 1; }} fn f() {{ }} fn h() {{ }}"),
        format!("fn g() {{ }} fn f(a: [i32; {}) {{ }} fn h() {{ }}", "(-".repeat(9_000)),
    ] {
        with_deep_stack(|| {
            let errors = parsed(&source).errors;
            assert_eq!(
                errors.len(),
                1,
                "{:?}",
                errors.iter().map(|error| &error.message).collect::<Vec<_>>()
            );
            assert_eq!(errors[0].code, E0105);
        });
    }
    assert_eq!(
        with_deep_stack(|| functions(&format!("fn f(a: [i32; {deep}]) {{ }} fn h() {{ }}"))),
        ["f", "h"]
    );
}

/// The tree of a pattern.
fn pattern(source: &str) -> String {
    let tree = tree(&format!("fn f() {{ let {source} = v; }}"));
    tree.trim_end().strip_prefix("(fn f () (block (let ").unwrap().strip_suffix(" v)))").unwrap().into()
}

#[test]
fn enums() {
    assert_eq!(
        tree("pub enum V { Null, Number(f64, *V), Pair { a: i32, b: i32, } } enum None { }"),
        "(pub enum V (Null) (Number (f64) (*V)) (Pair (a i32) (b i32)))\n(enum None)\n"
    );
}

#[test]
fn patterns() {
    for (source, want) in [
        ("_", "_"),
        ("x", "x"),
        ("mut x", "mut x"),
        ("(x)", "x"),
        ("()", "(tuple)"),
        ("(x,)", "(tuple x)"),
        ("(x, (_, y))", "(tuple x (tuple _ y))"),
        ("-1", "(neg 1)"),
        ("1.5f32", "1.5f32"),
        ("'a'..='z'", "(..= 'a' 'z')"),
        ("-5..=-1", "(..= (neg 5) (neg 1))"),
        ("true | false", "(| true false)"),
        ("| 1 | 2", "(| 1 2)"),
        ("| 1", "1"),
        ("(\"a\" | \"b\", _)", "(tuple (| \"a\" \"b\") _)"),
        ("&n", "(& n)"),
        ("&&mut n", "(& (& mut n))"),
        ("V::Null", "V::Null"),
        ("V::Number(x, _)", "(V::Number x _)"),
        ("V::Empty()", "(V::Empty)"),
        ("P { x, y: 0.0, mut z, .. }", "(struct P (x x) (y 0.0) (z mut z) ..)"),
        ("P { x: 1 | 2, }", "(struct P (x (| 1 2)))"),
        ("Self::Pair { .. }", "(struct Self::Pair ..)"),
        ("Self(x)", "(Self x)"),
    ] {
        assert_eq!(pattern(source), want, "{source}");
    }
}

#[test]
fn matches() {
    for (source, want) in [
        ("match v { }", "(match v)"),
        ("match v { V::Null => 1, _ => 2 }", "(match v (arm V::Null 1) (arm _ 2))"),
        (
            "match v { 1 => { } 2 => { }, x if x > 1 => f(), }",
            "(match v (arm 1 (block)) (arm 2 (block)) (arm x (if (> x 1)) (call f)))",
        ),
        (
            "match v { 1 => if a { } else { } _ => -1 }",
            "(match v (arm 1 (if a (block) (block))) (arm _ (neg 1)))",
        ),
        ("match a = 1 { _ => b = 2 }", "(match (= a 1) (arm _ (= b 2)))"),
        ("match (P { x: 1 }) { P { x } => x }", "(match (struct P (x 1)) (arm (struct P (x x)) x))"),
        ("match { 1 } + 2 { _ => 3 }", "(match (+ (block (tail 1)) 2) (arm _ 3))"),
        ("match { p }.x { _ => 3 }", "(match (field (block (tail p)) x) (arm _ 3))"),
        ("match { match v { _ => p } } { _ => 3 }", "(match (block (tail (match v (arm _ p)))) (arm _ 3))"),
        ("-match v { _ => P { x: 1 } }.x", "(neg (field (match v (arm _ (struct P (x 1)))) x))"),
        (
            "if let V::Number(n) = v { n } else { 0 }",
            "(if (let (V::Number n) v) (block (tail n)) (block (tail 0)))",
        ),
        ("if a { } else if let 1 | 2 = v { }", "(if a (block) (if (let (| 1 2) v) (block)))"),
        ("while let P { x, .. } = next(p) { }", "(while (let (struct P (x x) ..) (call next p)) (block))"),
        ("if let x = (a && b) { }", "(if (let x (and a b)) (block))"),
        ("if let x = a == b { }", "(if (let x (== a b)) (block))"),
    ] {
        assert_eq!(expr(source), want, "{source}");
    }
    let source = "fn f() { match v { } -1; while let 1 = v { } match v { _ => { } } }";
    let want =
        "(fn f () (block (match v) (neg 1) (while (let 1 v) (block)) (tail (match v (arm _ (block))))))\n";
    assert_eq!(tree(source), want);
    assert_eq!(tree("fn f() { let (a, _): T = t; }"), "(fn f () (block (let (tuple a _) (type T) t)))\n");
}

#[test]
fn mistakes_in_patterns_and_matches_are_one_error() {
    let name = "`match` is a keyword; use another name";
    let public = "a variant and its fields are as public as their enum";
    let range = "write `..=` and the last value, as in `0..=9`";
    let rest = "write `_` for each value that isn't needed";
    let chain = "put the second condition into an `if` inside, or write `(a && b)` for one value";
    for (source, want) in [
        ("enum V { A B }", ""),
        ("enum V { A, match }", name),
        ("enum V { pub A }", public),
        ("enum V { A { pub x: i32 } }", public),
        ("enum V { A(pub i32) }", public),
        ("enum V { pub }", public),
        ("enum V { A { pub }, B }", public),
        ("enum V { A(pub) }", public),
        ("enum V { A = 1 }", ""),
        ("enum V { A(i32 i32) }", ""),
        ("enum { A }", ""),
        ("fn f() { let (a, match) = t; a; }", name),
        ("fn f() { let (a, b); a; }", "only a single name can get its value later"),
        ("fn f() { let (a, b): (i32, i32); a; }", "only a single name can get its value later"),
        ("fn f() { let (a, .., b) = t; a + b; }", rest),
        ("fn f() { let V::A(..) = t; }", rest),
        ("fn f() { let 1..9 = t; }", range),
        ("fn f() { let 1.. = t; }", range),
        ("fn f() { let 1..=x + 1 = t; }", ""),
        ("fn f() { let MIN.. = t; }", range),
        ("fn f() { let MIN..=match = t; }", range),
        ("fn f() { let [a, b] = t; }", "arrays and slices can't be taken apart yet; use `a[0]`"),
        ("fn f() { let c\"a\" = t; }", "write `\"a\"`, and match a `str`"),
        ("fn f() { let P { x: } = t; }", ""),
        ("fn f() { let P { .., x } = t; }", "write the `..` at the end"),
        ("fn f() { let P { x y } = t; }", ""),
        ("fn f() { let V::A(x) = t else { return; }; }", "write a `match`, or `if let`, for other values"),
        ("fn f() { match v { 1 -> 2, 3 => 4 } }", "write `=>` between a pattern and its value"),
        ("fn f() { match v { 1: 2, 3 => 4 } }", "write `=>` between a pattern and its value"),
        ("fn f() { match v { 1 || 2 => 2, 3 => 4 } }", "write `|` between two patterns"),
        ("fn f() { match v { 1 => 2; 3 => 4 } }", "write `,` after the value of an arm"),
        ("fn f() { match v { 1 => 2 3 => 4 } }", ""),
        ("fn f() { match v { 1 => , 3 => 4 } }", ""),
        ("fn f() { match v { + => 1, 3 => 4 } }", ""),
        ("fn f() { match v { 1 2, 3 => 4 } }", ""),
        ("fn f() { match v { 1 if => 2, 3 => 4 } }", ""),
        ("fn f() { match { 1 => 2 } }", "write the value to match before the `{`"),
        ("fn f() { match { _ => 2, } }", "write the value to match before the `{`"),
        ("fn f() { match { _ => 2, } -1 }", "write the value to match before the `{`"),
        ("fn f() { match { _ => 2, } { } }", "write the value to match before the `{`"),
        ("fn f() { match { } }", "write the value to match before the `{`"),
        ("fn f() { if let 1 = v && a { } }", chain),
        ("fn f() { while let 1 = v || a { } }", chain),
        ("fn f() { if a && let 1 = v { } }", "put this `let` into an `if` inside"),
        ("fn f() { if let 1 == v { } }", ""),
    ] {
        let source = format!("{source} fn g() {{ }}");
        let errors = parsed(&source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code, E0100, "{source}");
        assert_eq!(errors[0].help.as_deref().unwrap_or_default(), want, "{source}");
        assert_eq!(functions(&source).last().unwrap(), "g", "{source}");
    }
    assert_eq!(codes("fn f() { match v { 1 => 2, } fn g() { }"), [E0102]);
    assert_eq!(codes("fn f() { match v { 1 => { 2 }, fn g() { }"), [E0102]);
}

/// The other arms are still checked, so only what is broken may be missing.
#[test]
fn a_broken_arm_does_not_hide_the_others() {
    for (source, want) in [
        ("match v { 1 -> a, 2 => b }", "(match v (arm 1 a) (arm 2 b))"),
        ("match v { 1 b, 2 => b }", "(match v (arm error error) (arm 2 b))"),
        ("match v { +, 2 => b }", "(match v (arm error error) (arm 2 b))"),
        ("match v { (1, +) => a, 2 => b }", "(match v (arm error a) (arm 2 b))"),
        ("match v { 1 => a; 2 => b }", "(match v (arm 1 a) (arm 2 b))"),
        ("match v { 1 => a b c, 2 => b }", "(match v (arm 1 a) (arm error error) (arm 2 b))"),
    ] {
        let tree = parsed(&format!("fn f() {{ {source}; 0 }}")).tree;
        assert_eq!(tree.trim_end(), format!("(fn f () (block {want} (tail 0)))"), "{source}");
    }
}

#[test]
fn deeply_nested_patterns_are_one_error() {
    let source = |open: &str, close: &str, count: usize| {
        format!("fn f() {{ let {}x{} = v; }} fn g() {{ }}", open.repeat(count), close.repeat(count))
    };
    for (open, close) in [("&", ""), ("(", ",)"), ("P { x: ", " }"), ("V::A(_ | ", ")")] {
        assert_eq!(codes(&source(open, close, 900)), [], "{open}");
        assert_eq!(codes(&source(open, close, 50_000)), [E0105], "{open}");
    }
    let source =
        format!("fn f() {{ {}1{} }} fn g() {{ }}", "match v { _ => ".repeat(50_000), " }".repeat(50_000));
    assert_eq!(codes(&source), [E0105]);
}

#[test]
fn constants_and_globals() {
    assert_eq!(
        tree("const N: usize = 2 + 2; pub static T: [u8; N] = [1; N]; static mut COUNT: i32 = 0;"),
        "(const N (type usize) (+ 2 2))\n\
         (pub static T (type [u8; N]) (repeat 1 N))\n\
         (static mut COUNT (type i32) 0)\n"
    );
    for (source, want) in [
        ("MIN..=MAX", "(..= MIN MAX)"),
        ("-1..=MAX", "(..= (neg 1) MAX)"),
        ("a::MIN..=b::c::MAX", "(..= a::MIN b::c::MAX)"),
        ("(MIN..=5 | MAX, _)", "(tuple (| (..= MIN 5) MAX) _)"),
    ] {
        assert_eq!(pattern(source), want, "{source}");
    }
}

#[test]
fn mistakes_in_constants_are_one_error() {
    let outside = "constants and global variables belong outside of functions";
    for (source, want) in [
        ("const N = 4;", "write its type, as in `const N: i32 = 4;`"),
        ("static N = 4;", "write its type, as in `static N: i32 = 4;`"),
        ("static mut N = 4;", "write its type, as in `static mut N: i32 = 4;`"),
        ("const N: i32;", "a constant needs a value, as in `const N: i32 = 4;`"),
        ("static mut N: i32;", "a global variable needs a value, as in `static mut N: i32 = 4;`"),
        ("const mut N: i32 = 4;", "a constant can't change; write `static mut` for a global variable"),
        ("const: i32 = 4;", ""),
        ("const N i32 = 4;", ""),
        ("const N: = 4;", ""),
        ("const N: i32 = ;", ""),
        ("const N: i32 = 4 + ;", ""),
        ("const N: [i32; 2] = [1 2];", ""),
        ("const N: i32 = 4 5;", ""),
        ("const match: i32 = 4;", "`match` is a keyword; use another name"),
        ("const fn f() -> i32 { 4 }", "functions can't run while the program is compiled; write `fn` alone"),
        ("let N: i32 = 4;", "write `const` for a constant, or `static mut` for a global variable"),
        ("fn f() -> i32 { const N: i32 = 4; N }", outside),
        ("fn f() { static mut N: i32 = 4; N = 5; }", outside),
        ("fn f() { let const = 4; }", "`const` is a keyword; use another name"),
        (
            "impl P { const N: i32 = 4; fn f() { } }",
            "constants and global variables belong outside of blocks",
        ),
        (
            "extern \"C\" { static N: i32; fn f(); }",
            "constants and global variables belong outside of blocks",
        ),
    ] {
        let source = format!("{source} fn g() {{ }}");
        let errors = parsed(&source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].code, E0100, "{source}");
        assert_eq!(errors[0].help.as_deref().unwrap_or_default(), want, "{source}");
        assert_eq!(functions(&source).last().unwrap(), "g", "{source}");
    }
    assert_eq!(codes("const N: i32 = 4\nfn f() { }"), [E0101]);
    assert_eq!(codes("const N: i32 = 4\nconst M: i32 = 5;"), [E0101]);
    assert_eq!(codes("fn f() { let a = 1;\nconst N: i32 = 4;\nfn g() { }"), [E0102]);
    assert_eq!(codes("fn f() { let a: *const = 1; g(*const); }"), [E0100, E0100], "part of a type");
}

/// A constant in a function is still known in the rest of the file, so that nothing complains about its name.
#[test]
fn a_constant_in_a_function_is_kept() {
    let tree = parsed("fn f() { const N: i32 = 4; N } fn g() { const N: i32 = 5; }").tree;
    assert_eq!(tree, "(fn f () (block (tail N)))\n(fn g () (block (tail error)))\n(const N (type i32) 4)\n");
    let source = "extern \"C\" { fn N(); } fn f() { const N: i32 = 4; }";
    assert!(!parsed(source).tree.contains("const"), "the function has the name already");
}

#[test]
fn a_constant_that_is_nested_too_deeply_is_one_error() {
    let deep = |open: &str, middle: &str, close: &str| {
        format!(
            "fn f() {{ 1; }} const N: i32 = {}{middle}{}; fn g() {{ }}",
            open.repeat(5_000),
            close.repeat(5_000)
        )
    };
    for source in [
        deep("(", "1", ")"),
        deep("-", "1", ""),
        deep("{ 1; ", "1", " }"),
        deep("", "1", " + 1"),
        deep("(", "", ""),
        deep("[1, ", "", ""),
    ] {
        assert_eq!(codes(&source), [E0105], "{:.60}", source);
        assert_eq!(with_deep_stack(|| functions(&source)), ["f", "g"], "{:.60}", source);
    }
}

#[test]
fn uses_name_what_they_bring_in() {
    for (source, want) in [
        ("use a;", "(use a)"),
        ("use a::b::c;", "(use a::b::c)"),
        ("pub use a::b as c;", "(pub use a::b as c)"),
        ("use a::{b, c::d as e, f::{g}};", "(use a::{b, c::d as e, f::{g}})"),
        ("use a::b::{};", "(use a::b::{})"),
        ("use a::{b,};", "(use a::{b})"),
    ] {
        assert_eq!(tree(source).trim_end(), want, "{source}");
    }
    assert_eq!(
        tree("fn f() { } use a; fn g() { } use b;").lines().count(),
        4,
        "anywhere between other items"
    );
}

#[test]
fn a_broken_use_is_one_error() {
    let top = "paths in `use` start at the top of the project, in every file";
    for (source, want) in [
        ("use a::*;", "name what is needed, as in `use a::{b, c};`"),
        ("use a::{b, *};", "name what is needed, as in `use a::{b, c};`"),
        ("use super::a::b;", top),
        ("use self::a;", top),
        ("use a::{self, b};", "bring in the module with a `use` of its own"),
        ("use a::match;", "`match` is a keyword; use another name"),
        ("use a as match;", "`match` is a keyword; use another name"),
        ("use a.b;", "write `::` between the names"),
        ("use a::b.c;", "write `::` between the names"),
        ("use \"a.crust\";", "write the name of the module, as in `use shapes;`"),
        ("use {a, b};", "write one `use` for each"),
        ("use ;", ""),
        ("use a::;", ""),
        ("use a::{b c};", ""),
    ] {
        for source in [format!("{source} fn f() {{ }}"), format!("{source}\nfn f() {{ }}")] {
            assert_eq!((codes(&source), help(&source)), (vec![E0100], want.into()), "{source}");
            assert_eq!(functions(&source), ["f"], "{source}");
        }
    }
    assert_eq!(codes("use a fn f() { }"), [E0101]);
    assert_eq!(codes("use a\nuse b;"), [E0101]);
    assert_eq!(codes("use a::{b, c; fn f() { }"), [E0102]);
    let deep = format!("use {}b{};", "a::{".repeat(100_000), "}".repeat(100_000));
    assert_eq!(codes(&deep), [E0105]);
}

#[test]
fn a_use_inside_a_function_is_explained() {
    let source = "fn f() { use a::b; b(); }";
    let outside = "`use` belongs outside of functions, and works in the whole file";
    assert_eq!((codes(source), help(source)), (vec![E0100], outside.into()));
    assert_eq!(parsed(source).tree, "(fn f () (block (call b)))\n(use error)\n");
    assert_eq!(codes("impl P { use a; fn f() { } }"), [E0100]);
    // The block is never closed, so the `use` is probably outside.
    assert_eq!(codes("fn f() {\nuse a::b;\nfn g() { }"), [E0102]);
}

#[test]
fn types_can_have_a_path() {
    assert_eq!(
        tree("fn f(a: b::C, d: *const e::f::G) { }"),
        "(fn f ((a b::C) (d *const e::f::G)) (block))\n"
    );
    assert_eq!(tree("impl a::B { }"), "(impl a::B)\n");
    assert_eq!(codes("fn f(a: b::) { } fn g() { }"), [E0100]);
    assert_eq!(codes("fn f(a: b.C) { } fn g() { }"), [E0100]);
    assert_eq!(codes("fn f() -> b::match { }"), [E0100]);
}

/// Otherwise every module that uses the item would report that it is private.
#[test]
fn an_item_with_a_mistake_after_its_pub_is_still_public() {
    for source in [
        "pub(crate) fn f() { }",
        "pub(in a::b) fn f() { }",
        "pub unsafe fn f() { }",
        "pub const fn f() { }",
        "pub fn fn f() { }",
        "pub pub fn f() { }",
        "pub extern \"C\" fn f() { }",
        "pub(crate) struct S { a: i32 }",
        "pub struct struct S { a: i32 }",
        "pub(crate) enum E { A }",
        "pub(crate) const N: i32 = 1;",
        "pub const const N: i32 = 1;",
        "pub(crate) static mut N: i32 = 1;",
        "pub(crate) use a::b;",
        "impl S { pub(crate) fn f() { } }",
        "impl S { pub const fn f() { } }",
        "impl S { pub unsafe fn f() { } }",
        "extern \"C\" { pub(crate) fn f(); }",
    ] {
        assert_eq!(codes(source), [E0100], "{source}");
        // An empty item can be left of what was skipped.
        let tree = parsed(source).tree;
        assert!(tree.contains("(pub ") || tree.contains(" pub "), "{source}: {tree}");
    }
    // The next item has nothing to do with it.
    for source in ["pub 5;\nfn f() { }", "pub\n5\nstruct S { a: i32 }"] {
        let tree = parsed(source).tree;
        assert!(!tree.contains("pub"), "{source}: {tree}");
    }
    assert_eq!(help("pub(crate) fn f() { }"), "write `pub` alone; every module can use the item then");
    assert_eq!(
        help("impl S { pub(super) fn f() { } }"),
        "write `pub` alone; every module can use the item then"
    );
}

#[test]
fn a_mistake_after_the_pub_of_a_field_is_one_error() {
    for source in [
        "struct S { pub pub a: i32, b: i32 }",
        "struct S { pub(crate) a: i32, b: i32 }",
        "struct S(pub pub i32, i32);",
        "struct S(pub(crate) i32, i32);",
    ] {
        assert_eq!(codes(source), [E0100], "{source}");
        let Item::Struct(item) = &parsed(source).file.items[0] else { panic!("{source}") };
        assert_eq!(
            item.fields.iter().map(|field| field.is_pub).collect::<Vec<_>>(),
            [true, false],
            "{source}"
        );
    }
    // This one has a tuple.
    assert_eq!(codes("struct S(pub (i32, i32), pub (i32), i32);"), []);
}
