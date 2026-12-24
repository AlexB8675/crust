//! Constants, global variables, calculated lengths, and calculations that always fail.

use super::*;
use crate::{ConstValue, Step};
use crust_source::Id;

/// The value of the last constant in a program without errors.
fn value_of(source: &str) -> ConstValue {
    typed(source).consts.iter().last().unwrap().value.clone().unwrap()
}

/// The first value of the last global variable in a program without errors.
fn first_value_of(source: &str) -> ConstValue {
    typed(source).statics.iter().last().unwrap().value.clone().unwrap()
}

#[test]
fn constant_errors() {
    for (src, want) in [
        ("const N: usize = 2 + 2; const A: [i32; N] = [7; N]; fn f(a: *[u8; N * 2]) { }", vec![]),
        ("const A: usize = B; const B: usize = A;", vec![E0310]),
        ("const A: [u8; A.len()] = [0];", vec![E0310]),
        ("fn g() -> i32 { 1 } const A: i32 = g();", vec![E0310]),
        ("static mut X: i32 = 1; const A: i32 = X;", vec![E0310]),
        ("static mut X: i32 = 1; static P: *i32 = &X;", vec![]),
        ("static X: i32 = 1; fn f() { X = 2; }", vec![E0307]),
        ("const A: u8 = 255 + 1;", vec![E0319]),
        ("const A: i32 = 1;  fn f() { A = 2; }", vec![E0100]),
        ("fn f() { 1 << 40; }", vec![E0319]),
        ("fn f() { 1u64 << 40; }", vec![]),
        ("fn f() { 200u8 + 100; }", vec![E0319]),
        ("fn f() { 1 / 0; }", vec![E0319]),
        ("fn f() { let a = [1, 2]; a[2]; }", vec![E0319]),
        ("fn f() { (1 << 40) as u64; }", vec![E0319]),
        ("const MAX: i32 = 9; fn f(n: i32) -> bool { match n { MAX => true, _ => false } }", vec![]),
    ] {
        assert_eq!(codes(src), want, "{src}");
    }
    assert_eq!(help("fn f() { (1 << 40) as u64; }"), "write `1u64 << 40`");
    assert_eq!(help("fn f() { 1000000000 >> 40; }"), "write `1000000000i64 >> 40`");
    assert_eq!(help("const N: i32 = 40; fn f() { 1 << N; }"), "write `1i64 << N`");
    assert_eq!(help("const N: i32 = 100000; fn f() { 100000 * N; }"), "write `100000i64` on the left side");
}

#[test]
fn values_of_constants() {
    use ConstValue::*;
    for (value, want) in [
        ("i32 = 2 + 3 * 4", Int(14)),
        ("i8 = -128", Int(-128)),
        ("i32 = -7 / 2", Int(-3)),
        ("i32 = -7 % 2", Int(-1)),
        ("u8 = !1", Int(254)),
        ("i8 = !1", Int(-2)),
        ("i32 = -1 >> 1", Int(-1)),
        ("u8 = 200 << 1", Int(144)),
        ("i8 = 64 << 1", Int(-128)),
        ("u64 = 18446744073709551615 << 63", Int(1 << 63)),
        ("u8 = 6 & 3 | 8 ^ 1", Int(11)),
        ("u8 = 300 as i32 as u8", Int(44)),
        ("i8 = 200u8 as i8", Int(-56)),
        ("u64 = -1i8 as u64", Int(u64::MAX.into())),
        ("u8 = 300.5 as u8", Int(255)),
        ("u8 = -1.0 as u8", Int(0)),
        ("i32 = (0.0 / 0.0) as i32", Int(0)),
        ("i64 = 1e30 as i64", Int(i64::MAX.into())),
        ("i32 = true as i32 + 'a' as i32", Int(98)),
        ("char = 65u8 as char", Char('A')),
        ("f64 = 1.5 * 2.0", Float(3.0)),
        ("f64 = 7.5 % 2.0", Float(1.5)),
        ("f32 = 0.1 + 0.2", Float((0.1f32 + 0.2f32).into())),
        ("f64 = 0.1f32 as f64", Float(0.1f32.into())),
        ("f32 = 16777217 as f32", Float(16777216.0)),
        ("bool = 1 < 2 && !(2.0 == 3.0)", Bool(true)),
        ("bool = 0.0 / 0.0 == 0.0 / 0.0", Bool(false)),
        ("bool = 'a' < 'b' && \"a\" != \"b\" && (true ^ false)", Bool(true)),
        ("i32 = if 1 > 2 { 1 } else { 2 }", Int(2)),
        ("i32 = { { 3 } }", Int(3)),
        ("() = ()", Unit),
        ("() = if false { }", Unit),
        ("usize = \"häh\".len()", Int(4)),
        ("usize = [1, 2, 3].len()", Int(3)),
        ("i32 = [1, 2, 3][1]", Int(2)),
        ("i32 = [5; 100000000][999]", Int(5)),
        ("i32 = (1, (2, 3)).1.0", Int(2)),
        ("*const u8 = 4096 as *const u8", Int(4096)),
        ("usize = 4096 as *u8 as usize", Int(4096)),
    ] {
        assert_eq!(value_of(&format!("const A: {value};")), want, "{value}");
    }
}

#[test]
fn values_with_parts() {
    use ConstValue::*;
    let types = "struct P { x: i32, y: i32 } enum E { No, Yes(i32, bool) } struct Unit;";
    let shown = |value: &str| format!("{:?}", value_of(&format!("{types} const A: {value};")));
    let list = |variant, fields: &[ConstValue]| format!("{:?}", Aggregate { variant, fields: fields.into() });
    assert_eq!(shown("P = P { y: 2, x: 1 }"), list(0, &[Int(1), Int(2)]));
    assert_eq!(shown("E = E::Yes(3, true)"), list(1, &[Int(3), Bool(true)]));
    assert_eq!(shown("E = E::No"), list(0, &[]));
    assert_eq!(shown("Unit = Unit"), list(0, &[]));
    assert_eq!(shown("(i32, str) = (1, \"\")").matches("Str").count(), 1);
    assert_eq!(shown("[u8; 2] = [1, 2]"), list(0, &[Int(1), Int(2)]));
    assert_eq!(shown("[u8; 9] = [1; 9]"), format!("{:?}", Repeat { value: Int(1).into(), len: 9 }));
    assert_eq!(shown("i32 = P { x: 1, y: 2 }.y"), "Int(2)");
}

#[test]
fn addresses_of_global_variables() {
    use ConstValue::*;
    // Without the types of the steps.
    fn shown(value: &ConstValue) -> String {
        match value {
            Address(address) => {
                let steps = address.path.iter().map(|step| match *step {
                    Step::Field(_, index) => index.into(),
                    Step::Values(_, count) => count,
                });
                format!("{}{:?}", address.of.index(), steps.collect::<Vec<u64>>())
            }
            Slice { start, len } => format!("{} for {len}", shown(start)),
            other => format!("{other:?}"),
        }
    }
    let given = "struct P { x: i32, y: [i32; 4] } static T: [P; 3] = [P { x: 0, y: [0; 4] }; 3];";
    for (value, want) in [
        ("*const [P; 3] = &T", "0[]"),
        ("*const P = &T[1]", "0[1]"),
        ("*const i32 = &T[1].y[2]", "0[1, 1, 2]"),
        ("*const u8 = &T[1].y as *const u8", "0[1, 1]"),
        ("*const [P] = &T", "0[] for 3"),
        ("*const [P] = &T[1..]", "0[1] for 2"),
        ("*const [P] = &T[3..]", "0[3] for 0"),
        ("*const [i32] = &T[0].y[1..3]", "0[0, 1, 1] for 2"),
        ("*const [i32] = &T[0].y as *const [i32]", "0[0, 1] for 4"),
    ] {
        assert_eq!(shown(&first_value_of(&format!("{given} static A: {value};"))), want, "{value}");
        assert_eq!(shown(&value_of(&format!("{given} const A: {value};"))), want, "{value}");
    }
    let parts = "static T: [i32; 4] = [0; 4]; const S: *const [i32] = &T[1..];";
    let part = format!("{parts} const A: *const [i32] = &S[1..2];");
    assert_eq!(shown(&value_of(&part)), "0[1, 1] for 1");
    let part = format!("{parts} const A: *const [i32] = &(&T[2] as *const i32)[1..2];");
    assert_eq!(shown(&value_of(&part)), "0[2, 1] for 1");
    assert_eq!(value_of(&format!("{parts} const A: usize = S.len() + T.len();")), Int(7));
    // Global variables can point to each other, and to themselves.
    let nodes = "struct N { next: *const N } static A: N = N { next: &B }; static B: N = N { next: &A };";
    let Aggregate { fields, .. } = first_value_of(nodes) else { panic!("not a struct") };
    assert_eq!(shown(&fields[0]), "0[]");
}

#[test]
fn everything_is_known_whatever_the_order() {
    for source in [
        "const A: usize = B + 1; const B: usize = C * 2; const C: usize = 3; const D: [u8; A] = [0; B + 1];",
        "const N: usize = P { a: [0; M] }.a.len(); struct P { a: [u8; M] } const M: usize = 3; const A: [u8; 3] = [0; N];",
        "const A: usize = T.len(); static T: [i32; N] = [A as i32; N]; const N: usize = 2; fn f(a: [i32; A]) -> [i32; 2] { a }",
        "struct Node { next: *Node, data: [u8; N] } const N: usize = 4; const A: *const Node = &ROOT; static mut ROOT: Node = Node { next: &ROOT, data: [0; N] };",
        "const A: usize = [0; [0; 3].len()].len(); fn f(a: [i32; A]) -> [i32; 3] { a }",
        "enum E { One([u8; LEN]), Two(*E) } const LEN: usize = 2; const A: E = E::One([1, 2]);",
    ] {
        assert_eq!(codes(source), [], "{source}");
    }
}

#[test]
fn circles() {
    for source in [
        "const A: usize = A;",
        "const A: usize = B; const B: usize = C; const C: usize = A + B;",
        "const A: usize = B; const B: usize = B;",
        "struct P { a: [u8; N] } const N: usize = P { a: [] }.a.len();",
        "static T: [i32; T.len()] = [1];",
        "static T: [i32; N] = [1]; const N: usize = T.len();",
        "fn f() { let a = [0; A]; } const A: usize = [0; A].len();",
        // Those that use one have no errors of their own.
        "const A: usize = A; const B: usize = A + 1; const C: [u8; B] = [1, 2, 3]; fn f() { C[7]; 1 / B; }",
    ] {
        assert_eq!(codes(source), [E0310], "{source}");
    }
    assert_eq!(codes("const A: i32 = A; const B: i32 = B;"), [E0310, E0310]);
    // Only the size of the struct is impossible here.
    assert_eq!(codes("struct P { p: P, a: [u8; N] } const N: usize = 2;"), [E0312]);
}

#[test]
fn a_circle_shows_each_step() {
    let steps = |source: &str| {
        let error = error(source);
        let labels = [&error.primary].into_iter().chain(&error.secondary).map(|label| label.text.clone());
        (error.message.clone(), labels.collect::<Vec<_>>())
    };
    let (message, labels) = steps("const A: usize = B; const B: usize = A;");
    assert_eq!(message, "the value of `A` needs itself");
    assert_eq!(labels, ["`A` needs `B`", "`B` needs `A`"]);
    let (message, labels) = steps("static T: [i32; N] = [1]; const N: usize = T.len();");
    assert_eq!(message, "the value of `N` needs itself");
    assert_eq!(labels, ["`N` needs the type of `T`", "the type of `T` needs `N`"]);
    let (message, labels) = steps("static T: [i32; T.len()] = [1];");
    assert_eq!((message.as_str(), labels), ("the type of `T` needs itself", vec!["used here".to_string()]));
    let (message, labels) = steps("struct P { a: [u8; N] } const N: usize = P { a: [] }.a.len();");
    assert_eq!(message, "the value of `N` needs itself");
    assert_eq!(labels, ["`N` needs `P`", "`P` needs `N`"]);
}

#[test]
fn very_long_chains() {
    let count = 20_000;
    let mut chain = String::from("const A0: usize = 1;");
    let mut types = String::from("struct S0 { a: [u8; A1] }");
    for index in 1..count {
        chain += &format!("const A{index}: usize = A{} + 1;", index - 1);
        types += &format!("struct S{index} {{ a: S{} }}", index - 1);
    }
    assert_eq!(codes(&chain), []);
    let backwards: Vec<_> = chain.split_inclusive(';').rev().collect();
    assert_eq!(codes(&backwards.concat()), []);
    assert_eq!(codes(&format!("{types} {chain}")), []);
    let circle = chain.replacen("= 1;", &format!("= A{};", count - 1), 1);
    let errors = checked(&circle).errors;
    assert_eq!(errors.len(), 1);
    assert!(errors[0].secondary.len() < 10);
}

#[test]
fn what_is_not_a_constant() {
    let given = "struct P { x: i32 } impl P { fn new() -> P { P { x: 1 } } fn len(self) -> usize { 1 } }
        fn g() -> i32 { 1 } static X: i32 = 1; static T: [i32; 3] = [1; 3]; static Q: *const i32 = &X;
        const S: *const [i32] = &T; const ORIGIN: P = P { x: 1 };";
    for value in [
        "i32 = g()",
        "P = P::new()",
        "usize = ORIGIN.len()",
        "i32 = { let x = 1; x }",
        "() = { while true { } }",
        "i32 = match 1 { _ => 2 }",
        "i32 = panic!(\"\")",
        "i32 = return",
        "i32 = X",
        "i32 = T[1]",
        "i32 = *Q",
        "i32 = *&X",
        "i32 = S[0]",
        "*const i32 = &S[0]",
        "i32 = (&ORIGIN).x",
        "*const i32 = &1",
        "*const [i32] = &[1, 2]",
        "*const i32 = &ORIGIN.x",
        "usize = &X as *const i32 as usize",
        "bool = &X == &X",
        "*const i32 = &T[0] + 1",
        "*const i32 = T.as_ptr()",
        "str = &\"abc\"[1..]",
    ] {
        assert_eq!(codes(&format!("{given} const A: {value};")), [E0310], "{value}");
        assert_eq!(codes(&format!("{given} static A: {value};")), [E0310], "{value}");
    }
    assert_eq!(codes(&format!("{given} fn f() {{ let a = [0; g() as usize]; }}")), [E0310]);
    // Everything else has the errors that it would have in a function.
    for (value, want) in [
        ("i32 = true", E0300),
        ("i32 = x", E0200),
        ("i32 = 1 + 1.5", E0300),
        ("u8 = 256", E0308),
        ("i32 = ORIGIN.y", E0311),
        ("[i32; 2] = [1]", E0300),
        ("[i32; true] = [1]", E0300),
        ("[i32; 1u8] = [1]", E0300),
        ("[i32; -1] = [1]", E0305),
        ("*i32 = &X", E0300),
    ] {
        assert_eq!(codes(&format!("{given} const A: {value};")), [want], "{value}");
    }
}

#[test]
fn parts_of_global_texts_and_slices_are_not_constants() {
    let given = "static T: str = \"hi\"; static A: [i32; 2] = [1, 2]; static S: *const [i32] = &A[..]; struct H { s: *const [i32], t: str } static H1: H = H { s: &A, t: \"\" };";
    for (value, name) in [
        ("str = &T[0..1]", "T"),
        ("str = &T[0..]", "T"),
        ("str = &T[..]", "T"),
        ("str = &H1.t[1..]", "H1"),
        ("*const [i32] = &S[0..]", "S"),
        ("*const [i32] = &S[0..1]", "S"),
        ("*const [i32] = &S[..]", "S"),
        ("*const [i32] = &H1.s[..1]", "H1"),
    ] {
        for keyword in ["const", "static"] {
            let found = error(&format!("{given} {keyword} P: {value};"));
            let want = format!("the value of `{name}` isn't known while the program is compiled");
            assert_eq!((found.code, found.message), (E0310, want), "{keyword} P: {value}");
        }
    }
    for text in ["const P: str = &\"abc\"[1..];", "const T: str = \"abc\"; const P: str = &T[1..];"] {
        assert_eq!(
            error(text).message,
            "parts of texts aren't known while the program is compiled",
            "{text}"
        );
    }
}

#[test]
fn a_type_error_is_not_calculated_with() {
    for source in [
        "const BIG: u64 = 18446744073709551615; fn f() { 1i32 + BIG; }",
        "const NEG: i32 = -1; fn f() { let a = [1, 2]; &a[1..NEG]; }",
        "const NEG: i32 = -1; fn f() { let a = [1, 2]; a[NEG]; }",
        "struct P { x: u64 } const P1: P = P { x: 18446744073709551615 }; fn f() { 1i32 + P1.x; }",
        "const ZERO: u64 = 0; fn f() { 1i32 / ZERO; }",
    ] {
        assert_eq!(codes(source), [E0300], "{source}");
    }
}

#[test]
fn a_constant_with_very_many_parts_is_not_a_pattern() {
    // Each struct contains the last one twice, and nothing takes up any memory.
    let mut source = String::from("struct S0 { a: () } const C0: S0 = S0 { a: () };");
    for index in 1..60 {
        let last = index - 1;
        source += &format!(
            "struct S{index}(S{last}, S{last}); const C{index}: S{index} = S{index}(C{last}, C{last});"
        );
    }
    let found = error(&format!("{source} fn f(s: S59) -> i32 {{ match s {{ C59 => 1, _ => 2 }} }}"));
    assert_eq!(found.code, E0305);
    assert_eq!(codes(&format!("{source} fn f(s: S8) -> i32 {{ match s {{ C8 => 1 }} }}")), []);
}

#[test]
fn a_branch_that_is_not_taken_can_be_anything() {
    let given = "const N: i32 = 0; static X: i32 = 1;";
    assert_eq!(
        value_of(&format!("{given} const A: i32 = if N == 0 {{ 0 }} else {{ 10 / N }};")),
        ConstValue::Int(0)
    );
    assert_eq!(value_of(&format!("{given} const A: bool = N != 0 && 10 / N > 1;")), ConstValue::Bool(false));
    assert_eq!(codes(&format!("{given} fn f() -> i32 {{ if N == 0 {{ 0 }} else {{ 10 / N }} }}")), []);
    assert_eq!(codes(&format!("{given} fn f() -> bool {{ N != 0 && 10 / N > 1 }}")), []);
    assert_eq!(codes(&format!("{given} fn f() {{ while N > 0 {{ 10 / N; }} }}")), []);
    // It still needs the right type.
    assert_eq!(codes(&format!("{given} const A: i32 = if N == 0 {{ 0 }} else {{ true }};")), [E0300]);
}

#[test]
fn calculations_that_always_fail() {
    let given = "const N: usize = 3; const S: *const [i32] = &T; static mut T: [i32; 3] = [1; 3];";
    for source in [
        "2147483647 + 1",
        "-2147483648 - 1",
        "100000 * 100000",
        "18446744073709551615u64 * 18446744073709551615",
        "-(-128i8)",
        "-128i8 / -1",
        "-128i8 % -1",
        "x / 0",
        "x % 0",
        "x << 32",
        "x >> 32",
        "x << -1",
        "x = 1 / 0",
        "x /= 0",
        "x <<= 32",
        "1 + 1 / 0 + 1",
        "a[N]",
        "a[N] = 1",
        "&a[N]",
        "p[4 - 1]",
        "p.len(); p[N]",
        "S[N]",
        "T[N]",
        "&a[..4]",
        "&a[4..]",
        "&a[4..y as usize]",
        "&a[2..1]",
        "&T[N + 1..]",
        "&p[..4]",
        "[1, 2][2]",
        "g(1 / 0)",
        "if x > 0 { 1 / 0; }",
        "match x { 0 => 1 / 0, _ => 2 }",
        "return 1 / 0",
        "(1 / 0, 2).1",
        "x + (1 / 0) * 0",
    ] {
        let source = format!(
            "{given} fn g(x: i32) {{ }} fn f(a: [i32; 3], p: *[i32; 3], y: i32) -> i32 {{ let mut a = a; let mut x = y; {source}; x }}"
        );
        assert_eq!(codes(&source), [E0319], "{source}");
    }
    for source in [
        "x << 31",
        "x << 31u64",
        "x / 1",
        "0 / x",
        "1.0 / 0.0",
        "a[2]",
        "&a[3..]",
        "&a[..3]",
        "&a[3..3]",
        "S[2]",
        "(&x)[5]",
        "1 << 31",
        "-128i8",
        "-2147483648",
        "2147483647 + 0",
    ] {
        let source = format!("{given} fn f(a: [i32; 3], x: i32) {{ {source}; }}");
        assert_eq!(codes(&source), [], "{source}");
    }
}

#[test]
fn messages_of_calculations_that_always_fail() {
    for (source, message, want) in [
        ("1 << 40", "this shifts by 40, but `i32` only has 32 bits", "write `1i64 << 40`"),
        ("1 << 63", "this shifts by 63, but `i32` only has 32 bits", "write `1u64 << 63`"),
        ("1 << 64", "this shifts by 64, but `i32` only has 32 bits", ""),
        ("1i32 << 40", "this shifts by 40, but `i32` only has 32 bits", ""),
        ("(1 << N) as i64", "this shifts by 40, but `i32` only has 32 bits", "write `1i64 << N`"),
        (
            "(1 << N + 1) as i64",
            "this shifts by 41, but `i32` only has 32 bits",
            "write `1i64` on the left side",
        ),
        ("(1 << 40) as u8", "this shifts by 40, but `i32` only has 32 bits", "write `1i64 << 40`"),
        ("100000 * 100000", "`100000 * 100000` doesn't fit in `i32`", "write `100000i64 * 100000`"),
        ("(100000 * 100000) as u64", "`100000 * 100000` doesn't fit in `i32`", "write `100000u64 * 100000`"),
        ("200u8 + 100", "`200 + 100` doesn't fit in `u8`", ""),
        ("-(-128i8)", "`-(-128)` doesn't fit in `i8`", ""),
        ("-128i8 / -1", "`-128 / -1` doesn't fit in `i8`", ""),
        ("1 / 0", "this divides by zero", ""),
        ("[1, 2][N]", "index 40 is out of bounds for length 2", ""),
        ("&[1, 2][3..]", "range start 3 is out of bounds for length 2", ""),
        ("&[1, 2][..3]", "range end 3 is out of bounds for length 2", ""),
        ("&[1, 2][2..1]", "range start 2 is after its end 1", ""),
    ] {
        let source = format!("const N: i32 = 40; fn f() {{ {source}; }}").replace("][N]", "][N as usize]");
        let error = error(&source);
        assert_eq!(
            (error.message.as_str(), error.help.as_deref().unwrap_or("")),
            (message, want),
            "{source}"
        );
    }
}

#[test]
fn global_variables_in_functions() {
    let given = "struct P { x: i32 } impl P { fn grow(*self) { self.x += 1; } }
        static A: P = P { x: 1 }; static mut B: P = P { x: 1 }; const C: P = P { x: 1 };
        static mut T: [i32; 3] = [1; 3]; static U: [i32; 3] = [1; 3];";
    for (body, want) in [
        (
            "B.x = 2; B = P { x: 3 }; B.x += 1; B.grow(); T[1] = 2; let p: *P = &B; let s: *[i32] = &T;",
            vec![],
        ),
        ("A.x + B.x + C.x + T[0] + U[0];", vec![]),
        ("C.grow(); let c = C; c.x;", vec![]),
        ("A.x = 2;", vec![E0307]),
        ("A.x += 2;", vec![E0307]),
        ("A.grow();", vec![E0307]),
        ("U[1] = 2;", vec![E0307]),
        ("C.x = 2;", vec![E0100]),
        ("let p: *P = &A;", vec![E0300]),
        ("let s: *[i32] = &U;", vec![E0300]),
        ("let s: *[i32] = &U[1..];", vec![E0300]),
        ("let p = &C;", vec![E0316]),
        ("let p: *const i32 = &A.x; let q = &T[1];", vec![]),
    ] {
        assert_eq!(codes(&format!("{given} fn f() {{ {body} }}")), want, "{body}");
    }
    assert_eq!(help(&format!("{given} fn f() {{ A.x = 2; }}")), "write `static mut A`");
    assert_eq!(help(&format!("{given} fn f() {{ let p: *P = &A; }}")), "write `static mut A`");
    assert_eq!(codes(&format!("{given} fn f() -> *P {{ &B }} fn g() -> *const [i32] {{ &U[1..] }}")), []);
}

#[test]
fn constants_as_patterns() {
    let given = "struct P { x: i32, y: (bool, char) } enum E { No, Yes(i32) }
        const P1: P = P { x: 1, y: (true, 'a') }; const E1: E = E::Yes(2); const E2: E = E::No; const T: str = \"a\";
        const F: f64 = 1.5; const LOW: u8 = 10; const HIGH: u8 = 255; const C: char = 'x'; const YES: bool = true;
        const LIST: [i32; 2] = [1, 2]; const NAN: f64 = 0.0 / 0.0; const TWO: (i32, [u8; 1]) = (1, [2]);
        static X: i32 = 1; const AT: *const i32 = &X; const BROKEN: i32 = 1 / 0; const U: () = ();";
    for (ty, arms, want) in [
        ("P", "P1 => 1, P { y: (_, 'a'), x: _ } => 2, _ => 3", vec![]),
        ("P", "P1 => 1", vec![E0313]),
        ("E", "E1 => 1, E2 => 2, E::Yes(_) => 3", vec![]),
        ("E", "E1 => 1, E2 => 2", vec![E0313]),
        ("E", "E::Yes(LOW) => 1, _ => 2", vec![E0300]),
        ("str", "T => 1, \"a\" => 2, _ => 3", vec![W0001]),
        ("f64", "F => 1, 1.5 => 2, _ => 3", vec![W0001]),
        ("u8", "0..LOW => 1, LOW..=HIGH => 2", vec![E0100]),
        ("u8", "0..=9 => 1, LOW..=HIGH => 2", vec![]),
        ("u8", "LOW..=HIGH => 2", vec![E0313]),
        ("char", "'a'..=C => 1, _ => 2", vec![]),
        ("bool", "YES => 1, false => 2", vec![]),
        ("()", "U => 1", vec![]),
        ("f64", "F..=2.5 => 1, _ => 2", vec![E0300]),
        ("[i32; 2]", "LIST => 1, _ => 2", vec![E0305]),
        ("(i32, [u8; 1])", "TWO => 1, _ => 2", vec![E0305]),
        ("f64", "NAN => 1, _ => 2", vec![E0305]),
        ("i32", "BROKEN => 1, _ => 2", vec![]),
        ("*const i32", "AT => 1, _ => 2", vec![E0305]),
        ("*const P", "P1 => 1, _ => 2", vec![]),
        ("i64", "LOW => 1, _ => 2", vec![E0300]),
    ] {
        let source = format!("{given} fn f(v: {ty}) -> i32 {{ match v {{ {arms} }} }}");
        let mut found = codes(&source);
        found.retain(|code| *code != E0319);
        assert_eq!(found, want, "{ty}: {arms}");
    }
    let error = error("const MAX: i32 = 9; fn f() { let MAX = 5; }");
    assert_eq!((error.code, error.help.as_deref()), (E0313, Some("use another name for a new variable")));
}

#[test]
fn a_mistake_in_a_constant_is_one_error() {
    for (source, code) in [
        ("const A: i32 = 1 / 0; const B: i32 = A + 1; fn f() -> i32 { 1 / A + B }", E0319),
        ("const N: usize = true; fn f(a: [i32; N]) { let b: [i32; N] = [0; N]; a[7] = b[1]; f(b); }", E0300),
        ("const A: Foo = 1; fn f() { A.x; let a: bool = A; }", E0202),
        ("static A: i32 = x; fn f() -> i32 { A + 1 }", E0200),
        ("fn f(a: [i32; true]) { a.foo; a[0] == \"\"; } fn g() { f(1); }", E0300),
        ("const A: [i32; 2] = [1 / 0, 2]; const B: i32 = A[1];", E0319),
        ("const A: i32 = { 1 / 0; 0 }; const B: i32 = 1 / A;", E0319),
        ("const A: usize = [1 / 0, 2].len(); fn f() -> i32 { [1, 2][A] }", E0319),
    ] {
        assert_eq!(codes(source), [code], "{source}");
    }
}

#[test]
fn constants_that_are_too_large() {
    assert_eq!(codes("const A: [[u8; 65536]; 32768] = [[0; 65536]; 32768];"), [E0312]);
    assert_eq!(codes("static A: [u8; 3000000000] = [0; 3000000000];"), [E0312]);
    assert_eq!(codes("const A: usize = [0u8; 3000000000].len();"), [E0312]);
    assert_eq!(codes("const N: usize = 1 << 40; fn f(a: *[u8; N]) { }"), [E0312]);
}
