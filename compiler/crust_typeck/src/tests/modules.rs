//! Members and types in programs with several modules.

use super::*;

/// `a` has a struct with public and private members, `a/inner` is below it, and `b` is somewhere else.
fn errors(main: &str, inner: &str, b: &str) -> Vec<Diagnostic> {
    const A: &str = "
        pub struct S { pub open: i32, hidden: i32 }
        pub struct Pair(pub i32, i32);
        pub enum E { One(i32), Two }
        impl S {
            pub fn new() -> S { S { open: 1, hidden: 2 } }
            fn secret() -> i32 { 1 }
            pub fn get(*const self) -> i32 { self.hidden + self.steal() + S::secret() }
            fn steal(*const self) -> i32 { self.hidden }
        }
        pub fn pair() -> Pair { Pair(1, 2) }
        fn inside(s: S, p: Pair) -> i32 { s.hidden + p.1 }";
    let (.., out) = check_files(&[("", main), ("a", A), ("a/inner", inner), ("b", b)]);
    out.into_sorted()
}

/// The body of a function that has a value `s` of the type `S`, a pointer `p` to it, and a `Pair`.
fn body(code: &str) -> String {
    format!("use a::{{S, Pair}}; fn f(s: S, p: *S, pair: Pair) {{ {code} }}")
}

#[test]
fn private_members_work_in_their_module_and_below() {
    let cases = [
        ("s.open;", None),
        ("s.get(); S::new();", None),
        ("pair.0;", None),
        ("s.hidden;", Some("field `hidden`")),
        ("p.hidden = 3;", Some("field `hidden`")),
        ("let address = &p.hidden;", Some("field `hidden`")),
        ("s.steal();", Some("method `steal`")),
        ("p.steal();", Some("method `steal`")),
        ("S::secret();", Some("function `secret`")),
        ("S::steal(p);", Some("method `steal`")),
        ("pair.1;", Some("field `1`")),
    ];
    for (code, private) in cases {
        let code = body(code);
        assert!(errors("", &code, "").is_empty(), "below: {code}");
        for errors in [errors(&code, "", ""), errors("", "", &code)] {
            let messages: Vec<_> = errors.iter().map(|error| (error.code, error.message.clone())).collect();
            let wanted = private.map(|what| (E0207, format!("the {what} is private")));
            assert_eq!(messages, Vec::from_iter(wanted), "{code}");
        }
    }
}

#[test]
fn a_private_member_is_reported_once_in_a_function() {
    let code = body("p.hidden = s.hidden + s.hidden; let n: bool = p.hidden; s.steal() + s.steal();");
    let codes: Vec<_> = errors("", "", &code).iter().map(|error| error.code).collect();
    // Its type is known nevertheless.
    assert_eq!(codes, [E0207, E0300, E0207]);
}

#[test]
fn help_does_not_name_private_members() {
    for (code, help) in [
        ("s.opn;", Some("did you mean `open`?")),
        ("s.hiden;", None),
        ("s.stea();", None),
        ("S::secrt();", None),
        // What would be told about public ones: that it is a field, or a method.
        ("s.hidden();", None),
        ("s.steal;", None),
        ("S::hidden();", None),
        ("s.open();", Some("it is a field: write it without parentheses")),
    ] {
        let errors = errors("", "", &body(code));
        assert_eq!(errors.len(), 1, "{code}: {errors:?}");
        assert_eq!((errors[0].code, errors[0].help.as_deref()), (E0311, help), "{code}");
    }
    let errors = errors("", &body("s.hiden;"), "");
    assert_eq!(errors[0].help.as_deref(), Some("did you mean `hidden`?"));
}

#[test]
fn messages_show_the_module_of_a_type() {
    let errors = errors(
        "use a::{S, E}; fn f(s: S, e: E, l: Local) { let a: i32 = s; let b: *const [E] = 1; let c: bool = l; } struct Local;",
        "",
        "",
    );
    let messages: Vec<_> = errors.iter().map(|error| error.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "expected `i32`, found `a::S`",
            "expected `*const [a::E]`, found a whole number",
            "expected `bool`, found `Local`"
        ]
    );
}

#[test]
fn missing_patterns_have_the_module_of_the_enum() {
    let errors = errors("use a::E; fn f(e: E) { match e { E::Two => { } } }", "", "");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].message.contains("a::E::One(_)"), "{errors:?}");
}

#[test]
fn types_with_the_same_name_are_different() {
    let errors = errors("use a::S; use b::S as T; fn f(s: S) { let t: T = s; }", "", "pub struct S { }");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].message, "expected `b::S`, found `a::S`");
}

#[test]
fn a_pattern_can_leave_out_private_fields() {
    for (code, help) in [
        ("let S { open } = s;", "write `..` at the end for the fields that can't be used here"),
        ("let S { } = s;", "write `..` at the end for the fields that can't be used here"),
        ("let t = S { open: 1 };", "call a function of its module that does this"),
        ("let Pair(a, b) = pair;", "use the fields one by one, as in `a.0`"),
    ] {
        let errors = errors("", "", &body(code));
        assert_eq!(errors.len(), 1, "{code}: {errors:?}");
        assert_eq!((errors[0].code, errors[0].help.as_deref()), (E0207, Some(help)), "{code}");
    }
    assert!(errors("", "", &body("let S { open, .. } = s;")).is_empty());
}

#[test]
fn help_uses_the_names_that_a_module_has() {
    let help = |uses: &str, code: &str| {
        let b = format!("{uses} fn f(e: *const g::Alias, s: *const g::Other) {{ {code} }}");
        let g = "pub use a::E as Alias; pub use a::S as Other;";
        let a = "pub struct S { } impl S { pub fn new() -> S { S { } } } pub enum E { One(i32), Two }
            pub fn e() -> E { E::Two } pub fn s() -> S { S { } }";
        let (.., out) = check_files(&[("", ""), ("a", a), ("g", g), ("b", &b)]);
        let mut errors = out.into_sorted();
        assert_eq!(errors.len(), 1, "{code}: {errors:?}");
        errors.remove(0).help.unwrap_or_default()
    };
    for (uses, code, want) in [
        ("use g; use a::E as F;", "match *e { Two => { } }", "write `F::Two`"),
        ("use g;", "match *e { Two => { } }", "add `use a::E;`, and write `E::Two`"),
        ("use g; use a::E as F;", "F::Tow;", "did you mean `F::Two`?"),
        ("use g; use a::S as T;", "s.new();", "it has no `self`: call it with `T::new()`"),
        ("use g;", "s.new();", "it has no `self`: add `use a::S;`, and write `S::new()`"),
    ] {
        assert_eq!(help(uses, code), want, "{uses} {code}");
    }
}

#[test]
fn nothing_is_missing_that_could_not_be_read() {
    let good = "impl S { pub fn make() -> S { S { } } pub fn go(self) { } }";
    let main = "use a::S; fn f() { let x: S = S::make(); x.go(); }";
    let codes = |main: &str, inner: &str| {
        let (.., out) = check_files(&[("", main), ("a", &format!("pub struct S {{ }} {inner}"))]);
        out.into_sorted().iter().map(|error| error.code).collect::<Vec<_>>()
    };
    assert_eq!(codes(main, good), []);
    for (from, to) in [("impl S", "impll S"), ("impl S", "impl"), ("pub fn make", "pub fnn make")] {
        let broken = good.replace(from, to);
        assert_eq!(codes(main, &broken), [E0100], "{broken}");
        assert_eq!(
            codes(&(main.replace("use a::S;", "") + " struct S { } " + &broken), ""),
            [E0100],
            "{broken}"
        );
    }
    // Other names are still checked.
    let more = main.replace("x.go()", "x.gone()");
    assert_eq!(codes(&more, &good.replace("impl S", "impll S")), [E0311, E0100]);
    assert_eq!(codes("fn f() { g(); h(); } fnn g() { }", ""), [E0200, E0100]);
}

#[test]
fn a_c_function_has_the_same_types_everywhere() {
    let codes = |first: &str, second: &str| {
        let block = |function: &str| format!("extern \"C\" {{ {function} }}");
        let (.., out) = check_files(&[("", &block(first)), ("a", &block(second))]);
        out.into_sorted().iter().map(|error| error.code).collect::<Vec<_>>()
    };
    for (first, second) in [
        ("fn puts(text: *const u8) -> i32;", "fn puts(line: *const i8) -> i32;"),
        ("fn free(p: *u8);", "fn free(restrict p: *const (i32, bool));"),
        ("fn abs(n: i32) -> i32;", "fn labs(n: i32) -> i32;"),
    ] {
        assert_eq!(codes(first, second), [], "{first} {second}");
    }
    for (first, second) in [
        ("fn rand();", "fn rand() -> bool;"),
        ("fn srand();", "fn srand(n: bool);"),
        ("fn abs(n: u8);", "fn abs(n: bool);"),
        ("fn abs(n: i32) -> i32;", "fn abs(n: u32) -> i32;"),
        ("fn f(n: u64);", "fn f(n: *u8);"),
    ] {
        assert_eq!(codes(first, second), [E0322], "{first} {second}");
        assert_eq!(codes(second, first), [E0322], "{second} {first}");
    }
}

#[test]
fn a_type_can_have_thousands_of_methods() {
    let methods: String = (0..3_000).map(|index| format!("fn method_number_{index}(self) {{ }}\n")).collect();
    let source = format!("struct S {{ }} impl S {{ {methods} }} fn f(s: S) {{ s.method_numbr_1(); }}");
    let (.., out) = check_files(&[("", &source)]);
    let errors = out.into_sorted();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].help.as_deref(), Some("did you mean `method_number_1`?"));
}
