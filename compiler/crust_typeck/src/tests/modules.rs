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
