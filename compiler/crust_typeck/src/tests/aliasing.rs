//! Which parameters have an `alias`, and calls that pass the same memory twice.

use super::*;

const ITEMS: &str = "
    struct V { x: i32, y: i32 }
    struct Z { }
    struct N { next: *N, v: V, at: *i32, all: [i32; 4], none: Z }
    enum Maybe { None, Some(*V) }
    static mut G: V = V { x: 1, y: 2 };
    static mut P: *V = &G;
    const ONE: usize = 1;
    extern \"C\" { fn c(a: *i32, b: *i32); }
    fn swap(a: *i32, b: *i32) { }
    fn free(a: *i32, b: *alias i32) { }
    fn three(a: *V, n: i32, b: *V) { }
    fn dot(a: *const V, b: *const V) { }
    fn add(a: *V, b: *const V) { }
    fn values(a: *[i32], b: *const [i32]) { }
    fn nothing(a: *Z, b: *Z) { }
    fn maybe(a: Maybe, b: *V) { }
    fn change() -> i32 { P = &G; 1 }
    fn chain(a: *N, b: *N, c: *N) { }
    fn sum(to: *alias V, a: *const V, b: *const V) { }
    fn sum_later(to: *alias V, n: i32, a: *const V, b: *const V) { }
    fn sum_first(a: *const V, b: *const i32, to: *alias i32) { }
    fn read(from: *const alias V, a: *const V, b: *const V) { }
    impl Maybe {
        fn store(self, to: *Maybe) { }
        fn both(self, other: Maybe) { }
        fn both_alias(alias self, other: Maybe) { }
    }
    impl V {
        fn absorb(*self, other: *const V) { }
        fn absorb_alias(*alias self, other: *const V) { }
        fn copy(self, other: *V) { }
        fn new(a: *V, b: *V) { }
    }
    impl N {
        fn grow(*self, by: *const i32) { }
        fn grow_alias(*self, by: *const alias i32) { }
        fn link(*self, to: *N) { }
    }";

/// The codes for a call in a function with a few variables.
fn call(call: &str) -> Vec<Code> {
    codes(&format!(
        "{ITEMS} fn f(p: *i32, q: *V, n: *N, s: *[i32], i: usize, j: usize) {{
            let mut x = 1; let mut v = V {{ x: 1, y: 2 }}; let mut a = [1, 2, 3]; let mut z = Z {{ }};
            let mut two = [V {{ x: 1, y: 2 }}, V {{ x: 1, y: 2 }}]; let mut r = &v; let mut m = Maybe::Some(&v);
            {call};
        }}"
    ))
}

#[test]
fn the_same_memory_passed_twice() {
    for same in [
        "swap(&x, &x)",
        "swap(p, p)",
        "swap(p, &*p)",
        "swap(p, &p[0])",
        "swap(p, p as *i32)",
        "swap(&a[0], &a[0])",
        "swap(&a[1], &a[ONE])",
        "swap(&s[2], &s[2])",
        "swap(&n.v.x, &(*n).v.x)",
        "swap(n.at, n.at)",
        "three(&v, 1, &v)",
        "three(q, x + 1, q)",
        "three(&two[1], 1, &two[1])",
        "three(&G, 1, &G)",
        "three(P, 1, P)",
        "three(&G, change(), &G)",
        "three(&v, change(), &v)",
        "add(&v, &v)",
        "add(q, q)",
        "values(&a, &a)",
        "values(&a, &a[..])",
        "values(s, s)",
        "values(s, &s[..])",
        "values(&n.all, &n.all)",
        "v.absorb(&v)",
        "q.absorb(q)",
        "r.absorb(r)",
        "V::absorb(q, q)",
        "V::new(q, q)",
        "n.v.absorb(&n.v)",
        "n.link(n)",
        // One is a part of the other.
        "n.grow(&n.v.x)",
        "n.grow(&n.all[1])",
        "n.grow(&n.all[1] as *const i32)",
        "m.both(m)",
        // Changed through a third argument.
        "sum(&v, &v, &v)",
        "sum(q, q, q)",
        "sum(P, P, P)",
        "sum_later(&v, change(), &v, &v)",
        "sum_first(&v, &v.x, &v.x)",
        "sum_first(q, &q.x, &q.x)",
    ] {
        assert_eq!(call(same), [E0317], "{same}");
    }
}

#[test]
fn a_pointer_that_is_loaded_through_another_argument() {
    for loaded in [
        "n.grow(n.at)",
        "n.grow(&n.next.v.x)",
        "n.link(n.next)",
        "n.link(&n.next[1])",
        "n.next.grow(n.next.at)",
        "m.store(&m)",
    ] {
        assert_eq!(call(loaded), [W0002], "{loaded}");
    }
}

#[test]
fn calls_that_follow_the_aliasing_rule_or_may_do_so() {
    for fine in [
        "swap(&v.x, &v.y)",
        "swap(&a[0], &a[1])",
        "swap(&a[i], &a[j])",
        "swap(&a[i], &a[i])",
        "swap(p, &p[1])",
        "swap(&two[0].x, &two[1].x)",
        "swap(p, &q.x)",
        "swap(p, n.at)",
        "swap(&n.v.x, n.at)",
        "values(&a[..1], &a[1..])",
        "dot(&v, &v)",
        "dot(q, q)",
        "free(&x, &x)",
        "free(p, p)",
        "c(&x, &x)",
        "v.absorb_alias(&v)",
        "v.copy(&v)",
        "m.both_alias(m)",
        "n.grow_alias(n.at)",
        "n.grow_alias(&n.v.x)",
        "nothing(&z, &z)",
        "sum(&v, &two[0], &two[0])",
        "sum(&v, &v, &two[0])",
        "sum(&v, q, q)",
        "sum_first(&v, &v.x, &v.y)",
        "sum_first(q, &q.x, &x)",
        "sum_first(&v, &v.x, n.at)",
        "read(&v, &v, &v)",
        "maybe(Maybe::None, q)",
        "maybe(Maybe::Some(q), &v)",
        // The second `P` can be another one.
        "three(P, change(), P)",
        "three(r, { r = q; 1 }, r)",
        "sum_later(P, change(), P, P)",
    ] {
        assert_eq!(call(fine), [], "{fine}");
    }
}

#[test]
fn overlap_is_one_error() {
    assert_eq!(call("swap(&nothing_like_this, &nothing_like_this)"), [E0200]);
    assert_eq!(call("swap(&x)"), [E0301]);
    assert_eq!(call("{ let w = 1; swap(&w, &w); }"), [E0300, E0300], "they can't be changed at all");
    assert_eq!(call("q.absorb(q, q)"), [E0301]);
    assert_eq!(call("chain(n, n.next, n.next)"), [W0002, E0317], "the certain one counts");
    let two = "fn f(a: *i32, b: *i32, c: *i32) { f(a, a, a); }";
    assert_eq!(codes(two), [E0317, E0317]);
}

#[test]
fn the_help_shows_where_alias_belongs() {
    for (source, want) in [
        ("fn f(a: *i32, b: *i32) { f(a, a); }", "if this is meant, write `b: *alias i32`"),
        ("fn f(a: *[u8], b: *const [u8]) { f(a, a); }", "if this is meant, write `b: *const alias [u8]`"),
        (
            "struct S { p: *S } impl S { fn f(*self, o: *const S) { self.f(self.p); } }",
            "if it can, write `o: *const alias S`",
        ),
        (
            "enum M { None, Some(*i32) } impl M { fn f(o: *M, m: M) { } fn g(self, o: *M) { let mut m = self; m.g(&m); } }",
            "if it can, write `alias self`",
        ),
    ] {
        assert_eq!(help(source), want, "{source}");
    }
}

/// Which parameters of the last function overlap others, whether they say so or because of their type.
fn alias(items: &str, params: &str) -> Vec<bool> {
    typed(&format!("{items} fn f({params}) {{ }}")).signatures.iter().last().unwrap().alias.clone()
}

#[test]
fn signatures_say_which_parameters_have_an_alias() {
    let maybe = "enum Maybe { None, Some(*i32) } enum Text { None, Some(str) }";
    assert_eq!(
        alias("", "a: *i32, b: *alias i32, c: *const alias [i32], n: i32, d: alias str, e: str"),
        [false, true, true, false, true, false]
    );
    assert_eq!(alias(maybe, "a: Maybe, b: alias Maybe, c: Text, d: alias Text"), [false, true, false, true]);
    let signatures = typed(
        "struct S { x: i32 } impl S { fn f(*alias self) { } fn g(*const alias self) { } fn h(*self) { } }",
    )
    .signatures;
    assert_eq!(
        signatures.iter().map(|signature| signature.alias[0]).collect::<Vec<_>>(),
        [true, true, false]
    );
    let signatures = typed("extern \"C\" { fn f(a: *u8, b: i32, c: *const alias u8); }").signatures;
    assert_eq!(signatures.iter().next().unwrap().alias, [true, false, true], "C promises nothing");
}

#[test]
fn an_alias_struct_marks_every_pointer_to_it() {
    let items =
        "alias struct Node { next: *Node } struct Tree { root: Node, n: i32 } struct Holder { first: *Node }
        enum Slot { Empty, Full(Node) } enum Maybe { None, Some(*Node) } enum Plain { None, Some(*Holder) }
        struct Deep { t: (i32, [Slot; 2]) }";
    for ty in [
        "*Node",
        "*const Node",
        "*[Node]",
        "*Tree",
        "*(i32, Node)",
        "*[Node; 3]",
        "*[[Node; 3]]",
        "*Slot",
        "*Deep",
        "Maybe",
    ] {
        assert_eq!(alias(items, &format!("a: {ty}")), [true], "{ty}");
    }
    for ty in ["*Holder", "**Node", "*[*Node]", "*Maybe", "Plain", "*Plain", "Node", "Tree", "*i32"] {
        assert_eq!(alias(items, &format!("a: {ty}")), [false], "{ty}");
    }
    assert_eq!(codes(&format!("{items} fn f(a: *Node, b: *Node) {{ f(a, a); f(a, a.next); }}")), []);
}

#[test]
fn alias_needs_a_pointer() {
    let items = "struct W(*i32); enum Maybe { None, Some(*i32) } enum E { A(*i32), B(i32) }";
    for ty in ["i32", "bool", "()", "(*i32, i32)", "[*i32; 2]", "W", "E"] {
        assert_eq!(codes(&format!("{items} fn f(a: alias {ty}) {{ }}")), [E0106], "{ty}");
    }
    assert_eq!(codes(&format!("{items} fn f(a: alias Missing) {{ }}")), [E0202]);
    assert_eq!(
        help("fn f(a: alias i32) { }"),
        "only pointers, slices, text, and enums that are a pointer or null can have it"
    );
    let by_value = "struct S { x: i32 } impl S { fn f(alias self) { } }";
    assert_eq!(codes(by_value), [E0106]);
    assert_eq!(help(by_value), "write `*alias self` to get a pointer to the value");
}
