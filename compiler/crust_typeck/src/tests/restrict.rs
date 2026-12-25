//! Which parameters can be `restrict`, and calls that pass the same memory twice.

use super::*;

const ITEMS: &str = "
    struct V { x: i32, y: i32 }
    struct Z { }
    struct N { next: *N, v: V, at: *i32, all: [i32; 4], none: Z }
    struct Canvas { items: *[V], chosen: *V, name: str, count: usize }
    struct Part { owner: *Whole, n: i32 }
    struct Whole { parts: [(i32, Part); 2] }
    struct Empty { all: [i32; 0], at: *i32 }
    struct Holder { x: i32, all: [i32; 0], none: *[i32; 0] }
    enum Maybe { None, Some(*V) }
    static mut G: V = V { x: 1, y: 2 };
    static mut P: *V = &G;
    const ONE: usize = 1;
    extern \"C\" { fn c(restrict a: *i32, b: *i32); fn c_free(a: *i32, b: *i32); }
    fn swap(restrict a: *i32, b: *i32) { }
    fn swap_back(a: *i32, restrict b: *i32) { }
    fn free(a: *i32, b: *i32) { }
    fn three(restrict a: *V, n: i32, restrict b: *V) { }
    fn dot(restrict a: *const V, restrict b: *const V) { }
    fn add(restrict a: *V, b: *const V) { }
    fn add_back(a: *V, restrict b: *const V) { }
    fn read(restrict a: *const V, b: *V) { }
    fn values(restrict a: *[i32], b: *const [i32]) { }
    fn nothing(restrict a: *Z, restrict b: *Z) { }
    fn maybe(restrict a: Maybe, b: *V) { }
    fn change() -> i32 { P = &G; 1 }
    fn chain(restrict a: *N, restrict b: *N, restrict c: *N) { }
    fn sum(restrict to: *V, a: *const V, b: *const V) { }
    fn sum_free(to: *V, restrict a: *const V, restrict b: *const V) { }
    fn text(restrict c: *Canvas, name: str) { }
    impl Maybe {
        fn store(restrict self, to: *Maybe) { }
        fn both(restrict self, other: Maybe) { }
        fn both_free(self, other: Maybe) { }
    }
    impl V {
        fn absorb(restrict *self, other: *const V) { }
        fn absorb_free(*self, other: *const V) { }
        fn copy(self, restrict other: *V) { }
        fn new(restrict a: *V, b: *V) { }
    }
    impl N {
        fn grow(*self, restrict by: *const i32) { }
        fn grow_self(restrict *self, by: *const i32) { }
        fn grow_free(*self, by: *const i32) { }
        fn look(restrict *const self, restrict by: *const i32) { }
        fn look_and_change(restrict *const self, by: *i32) { }
        fn link(restrict *self, to: *N) { }
        fn flag(restrict *self, by: *const u8) { }
    }
    impl Canvas {
        fn grow(restrict *self, by: *const V) { }
        fn grow_by(*self, restrict by: *const V) { }
        fn fill(restrict *self, items: *[V]) { }
        fn fill_from(*self, restrict items: *[V]) { }
        fn count(restrict *self, n: *usize) { }
    }
    impl Empty {
        fn take(restrict *self, p: *i32) { }
    }
    impl Holder {
        fn take(restrict *self, items: *[i32]) { }
    }
    impl Part {
        fn tell(restrict *self, whole: *Whole) { }
        fn tell_free(*self, whole: *Whole) { }
    }";

/// The codes for a call in a function with a few variables.
fn call(call: &str) -> Vec<Code> {
    codes(&format!(
        "{ITEMS} fn f(p: *i32, q: *V, n: *N, s: *[i32], canvas: *Canvas, part: *Part, empty: *Empty, holder: *Holder, i: usize, j: usize) {{
            let mut x = 1; let mut v = V {{ x: 1, y: 2 }}; let mut a = [1, 2, 3]; let mut z = Z {{ }};
            let mut none: [i32; 0] = []; let to_none = &none;
            let mut two = [V {{ x: 1, y: 2 }}, V {{ x: 1, y: 2 }}]; let mut r = &v; let mut m = Maybe::Some(&v);
            {call};
        }}"
    ))
}

#[test]
fn the_same_memory_passed_twice() {
    for same in [
        "swap(&x, &x)",
        "swap_back(&x, &x)",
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
        "add_back(q, q)",
        // `*const` is no exemption.
        "read(&v, &v)",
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
        "m.both(m)",
        // One is a part of the other.
        "n.grow(&n.v.x)",
        "n.grow(&n.all[1])",
        "n.grow(&n.all[1] as *const i32)",
        "n.grow_self(&n.v.x)",
        "n.look_and_change(&n.v.x)",
        // C has the same rule for its `restrict`.
        "c(&x, &x)",
    ] {
        assert_eq!(call(same), [E0317], "{same}");
    }
    // Each of the last two overlaps with the first one.
    for two in ["sum(&v, &v, &v)", "sum(q, q, q)", "sum(P, P, P)", "sum_free(q, q, q)"] {
        assert_eq!(call(two), [E0317, E0317], "{two}");
    }
}

#[test]
fn a_pointer_that_is_loaded_through_another_argument() {
    for loaded in [
        // It has the `restrict` itself.
        "n.grow(n.at)",
        "n.grow(&n.next.v.x)",
        "n.next.grow(n.next.at)",
        "canvas.grow_by(canvas.chosen)",
        "canvas.fill_from(canvas.items)",
        // The other one has it, and such a value inside.
        "n.grow_self(n.at)",
        "n.look_and_change(n.at)",
        "n.link(n.next)",
        "n.link(&n.next[1])",
        "m.store(&m)",
        // Or it is itself inside of such a value.
        "part.tell(part.owner)",
    ] {
        assert_eq!(call(loaded), [W0002], "{loaded}");
    }
}

#[test]
fn calls_that_keep_the_promise_or_may_do_so() {
    for fine in [
        "swap(&v.x, &v.y)",
        // There is no memory in these.
        "values(&none, &none)",
        "values(&none[..], &none[..])",
        "values(&none, &none[..])",
        "values(to_none, to_none)",
        "values(&*to_none, &to_none[..])",
        "values(&empty.all, &empty.all)",
        "values(holder.none, holder.none)",
        "holder.take(&holder.all)",
        "holder.take(&holder.all[..])",
        "holder.take(holder.none)",
        "empty.take(empty.at)",
        "swap(&a[0], &a[1])",
        "swap(&a[i], &a[j])",
        "swap(&a[i], &a[i])",
        "swap(p, &p[1])",
        "swap(&two[0].x, &two[1].x)",
        "swap(p, &q.x)",
        "swap(p, n.at)",
        "swap(&n.v.x, n.at)",
        "values(&a[..1], &a[1..])",
        // Nobody changes it.
        "dot(&v, &v)",
        "dot(q, q)",
        "n.look(&n.v.x)",
        "n.look(n.at)",
        // Nobody asked for it.
        "free(&x, &x)",
        "free(p, p)",
        "c_free(&x, &x)",
        "v.absorb_free(&v)",
        "m.both_free(m)",
        "n.grow_free(n.at)",
        "n.grow_free(&n.v.x)",
        "part.tell_free(part.owner)",
        // The `restrict` is on something else, or both others are only read.
        "v.copy(&v)",
        "sum(&v, &two[0], &two[0])",
        "sum(&v, q, q)",
        "sum_free(&v, q, q)",
        "nothing(&z, &z)",
        "maybe(Maybe::None, q)",
        "maybe(Maybe::Some(q), &v)",
        // The object has no such value inside, only pointers to some.
        "canvas.grow(canvas.chosen)",
        "canvas.fill(canvas.items)",
        "text(canvas, canvas.name)",
        "n.flag(n.at as *u8)",
        // The second `P` can be another one.
        "three(P, change(), P)",
        "three(r, { r = q; 1 }, r)",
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
    let two = "fn f(restrict a: *i32, restrict b: *i32, restrict c: *i32) { f(a, a, a); }";
    assert_eq!(codes(two), [E0317, E0317]);
}

#[test]
fn types_that_contain_themselves_are_no_problem() {
    // This is an error of its own.
    let source = "struct A { a: A, p: *B } struct B { b: A } fn f(restrict a: *A, b: *B) { f(a, a.p); }";
    assert!(!codes(source).is_empty());
    // A deep type, and many calls.
    let mut source = String::from("struct S0 { n: i64, p: *i32 }");
    (1..3000).for_each(|n| source += &format!("struct S{n} {{ s: S{} }}", n - 1));
    let calls = "g(s, s.p); ".repeat(3000);
    source += &format!(
        "struct T {{ s: S2999, p: *i32 }} fn g(restrict s: *T, p: *i32) {{ }} fn f(s: *T) {{ {calls} }}"
    );
    assert_eq!(codes(&source), []);
}

#[test]
fn the_help_says_which_restrict_is_wrong() {
    for (source, want) in [
        ("fn f(restrict a: *i32, b: *i32) { f(a, a); }", "if this is meant, leave out the `restrict` of `a`"),
        ("fn f(a: *i32, restrict b: *i32) { f(a, a); }", "if this is meant, leave out the `restrict` of `b`"),
        (
            "fn f(restrict a: *[u8], restrict b: *const [u8]) { f(a, a); }",
            "if this is meant, leave out the `restrict` of `a` and `b`",
        ),
        (
            "struct S { p: *S } impl S { fn f(restrict *self, o: *const S) { self.f(self.p); } }",
            "if it can, leave out the `restrict` of `self`",
        ),
        (
            "struct S { p: *S } impl S { fn f(*self, restrict o: *const S) { self.f(self.p); } }",
            "if it can, leave out the `restrict` of `o`",
        ),
        (
            "struct S { p: *S } impl S { fn f(restrict *self, restrict o: *const S) { self.f(self.p); } }",
            "if it can, leave out the `restrict` of `self` and `o`",
        ),
        // Only the one of `o` promises something about this memory.
        (
            "struct S { p: *i64 } impl S { fn f(restrict *self, restrict o: *const i64) { self.f(self.p); } }",
            "if it can, leave out the `restrict` of `o`",
        ),
    ] {
        assert_eq!(help(source), want, "{source}");
    }
}

/// Which parameters of the last function are `restrict`.
fn restrict(items: &str, params: &str) -> Vec<bool> {
    typed(&format!("{items} fn f({params}) {{ }}")).signatures.iter().last().unwrap().restrict.clone()
}

#[test]
fn signatures_say_which_parameters_are_restrict() {
    let maybe = "enum Maybe { None, Some(*i32) } enum Text { None, Some(str) }";
    assert_eq!(
        restrict("", "a: *i32, restrict b: *i32, restrict c: *const [i32], n: i32, restrict d: str, e: str"),
        [false, true, true, false, true, false]
    );
    assert_eq!(
        restrict(maybe, "a: Maybe, restrict b: Maybe, c: Text, restrict d: Text"),
        [false, true, false, true]
    );
    let signatures = typed(
        "struct S { x: i32 } impl S { fn f(restrict *self) { } fn g(restrict *const self) { } fn h(*self) { } }
        extern \"C\" { fn c(restrict a: *u8, b: i32, c: *const u8); }",
    )
    .signatures;
    let all: Vec<_> = signatures.iter().map(|signature| signature.restrict.clone()).collect();
    assert_eq!(all, [vec![true], vec![true], vec![false], vec![true, false, false]]);
}

#[test]
fn restrict_needs_a_pointer() {
    let items = "struct W(*i32); enum Maybe { None, Some(*i32) } enum E { A(*i32), B(i32) }";
    for ty in ["i32", "bool", "()", "(*i32, i32)", "[*i32; 2]", "W", "E"] {
        assert_eq!(codes(&format!("{items} fn f(restrict a: {ty}) {{ }}")), [E0106], "{ty}");
        assert_eq!(codes(&format!("{items} extern \"C\" {{ fn f(restrict a: {ty}); }}"))[0], E0106, "{ty}");
    }
    assert_eq!(codes(&format!("{items} fn f(restrict a: Missing) {{ }}")), [E0202]);
    assert_eq!(
        help("fn f(restrict a: i32) { }"),
        "only pointers, slices, text, and enums that are a pointer or null can have it"
    );
    let by_value = "struct S { x: i32 } impl S { fn f(restrict self) { } }";
    assert_eq!(codes(by_value), [E0106]);
    assert_eq!(help(by_value), "write `restrict *self` to get a pointer to the value");
}
