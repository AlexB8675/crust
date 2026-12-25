//! What LLVM learns about `restrict`.

use super::*;

const CANVAS: &str = "
    extern \"C\" { fn canvas() -> *Canvas; }
    struct Circle { x: f64, y: f64, r: f64, id: i64 }
    struct Canvas { items: *[Circle], selected: *Circle }";

/// The IR of a function `f`, with these parameters and this body, that is called once.
fn code(items: &str, params: &str, body: &str, args: &str, profile: Profile) -> String {
    let source =
        format!("{CANVAS} {items} fn f({params}) {{ {body} }} fn main() {{ let c = canvas(); f({args}); }}");
    ir(&source, profile)
}

/// The parameters of a function, as LLVM sees them.
fn head(ir: &str, name: &str) -> String {
    let start = format!("{name}(");
    let is_head = |line: &&str| line.starts_with("de") && line.contains(&start);
    let line = ir.lines().find(is_head).unwrap_or_else(|| panic!("no {name} in {ir}"));
    line[line.find(&start).unwrap() + start.len()..line.rfind(')').unwrap()].into()
}

#[test]
fn restrict_is_noalias() {
    let items = "enum Maybe { None, Some(*i64) } enum Text { None, Some(str) }";
    for (ty, arg, want) in [
        ("*i64", "0 as *i64", "ptr noalias noundef nonnull %0"),
        ("*const i64", "0 as *i64", "ptr noalias noundef nonnull %0"),
        ("str", "\"a\"", "ptr noalias noundef nonnull %0, i64 noundef %1"),
        ("*[i64]", "&c.items[0].id as *[i64; 1] as *[i64]", "ptr noalias noundef nonnull %0, i64 noundef %1"),
        ("Maybe", "Maybe::None", "ptr noalias noundef %0"),
        ("Text", "Text::None", "ptr noalias noundef %0, i64 %1"),
    ] {
        let head =
            |restrict: &str| head(&code(items, &format!("{restrict} p: {ty}"), "", arg, Debug), "@crust.f");
        assert_eq!(head("restrict"), want, "{ty}");
        assert_eq!(head(""), want.replace("noalias ", ""), "{ty}");
    }
    let two = code("", "a: *i64, n: i64, restrict b: *i64", "*a = *b;", "0 as *i64, 1, 1 as *i64", Debug);
    assert_eq!(
        head(&two, "@crust.f"),
        "ptr noundef nonnull %0, i64 noundef %1, ptr noalias noundef nonnull %2"
    );
}

#[test]
fn methods_and_large_results() {
    // The memory for the result comes first.
    let source = format!(
        "{CANVAS} impl Canvas {{ fn first(restrict *self) -> Circle {{ self.items[0] }} }}
        fn main() {{ canvas().first(); }}"
    );
    let head = head(&ir(&source, Debug), "@\"crust.Canvas::first\"");
    assert_contains(&head, &["sret([32 x i8])", "%0, ptr noalias noundef nonnull %1"]);
}

/// LLVM can use one pointer in place of another one if it knows that they are equal, or that they were made from equal
/// numbers. See `Summary::escapes`.
#[test]
fn pointers_that_llvm_can_confuse_are_not_noalias() {
    let items = "fn number(p: *i64) -> usize { p as usize }
        fn equal(p: *i64, q: *i64) -> bool { p == q }
        fn first(p: *i64, q: *i64) -> i64 { *p }
        static mut NUMBER: i64 = 0; static mut HOLD: *i64 = &NUMBER;";
    for (body, noalias) in [
        ("*a = *b;", 2),
        ("*a = first(a, b);", 2),
        ("let at = [a, b]; *at[0] = 1;", 2),
        ("let end = a + 5; let mut p = a; while p != end { *p = *b; p = p + 1; }", 2),
        ("*a = a as usize as i64;", 1),
        ("*a = number(b) as i64;", 1),
        ("HOLD = a;", 1),
        ("let mut at = a; **(&at) = 1;", 1),
        ("if a == &NUMBER { *a = 1; }", 1),
        ("if equal(&NUMBER, b) { *a = 1; }", 1),
        ("*a = (b - a) as i64;", 0),
        ("if a == b { *a = 1; }", 0),
        ("if a < b { *a = 1; }", 0),
        ("if equal(a, b) { *a = 1; }", 0),
    ] {
        let args = "&c.items[0].id, &c.items[1].id";
        let text = code(items, "restrict a: *i64, restrict b: *i64", body, args, Debug);
        assert_eq!(head(&text, "@crust.f").matches("ptr noalias").count(), noalias, "{body}: {text}");
    }
}

/// Their code isn't known, so nothing is known about what they do with the pointer.
#[test]
fn c_functions_get_no_noalias() {
    let source = "extern \"C\" { fn c(restrict p: *i32, restrict q: *const i32); }
        fn main() { let mut a = [1, 2]; c(&a[0], &a[1]); }";
    let text = ir(source, Release);
    assert_eq!(head(&text, "@c"), "ptr, ptr", "{text}");
}

#[test]
fn ignore_restrict_removes_everything() {
    let source = format!(
        "{CANVAS} fn f(restrict a: *i64, b: *i64) {{ *a = *b; }}
        fn main() {{ let c = canvas(); f(&c.items[0].id, &c.items[1].id); }}"
    );
    let compiled = compile(&source, Release);
    let ir = |ignore_restrict| before_llvm(&compiled, &Options { ignore_restrict, ..options(Release) });
    assert_contains(&ir(false), &["ptr noalias", "noinline"]);
    assert!(!ir(true).contains("noalias") && !ir(true).contains("noinline"), "{}", ir(true));
}

const LIST: &str = "
    extern \"C\" { fn list() -> *List; fn item() -> *f64; }
    struct List { items: *[f64], total: f64 }";

#[test]
fn restrict_makes_loops_fast() {
    // What is written can change neither the pointer and the length in the list, nor `by`.
    let code = |restrict: &str| {
        let source = format!(
            "{LIST} impl List {{ fn grow({restrict} *self, {restrict} by: *const f64) {{
                let mut i = 0; while i < self.items.len() {{ self.items[i] += *by; i += 1; }}
            }} }}
            fn main() {{ list().grow(item()); }}"
        );
        ir(&source, Release)
    };
    let (with, without) = (code("restrict"), code(""));
    assert_contains(&with, &["<4 x double>"]);
    assert!(!without.contains("<4 x double>"), "{without}");
    // The length is only read before the loop.
    let (length, loops) = (with.matches("load i64").count(), with.find("br i1").unwrap());
    assert!(length == 1 && with.find("load i64").unwrap() < loops, "{with}");
}

const MATRIX: &str = "
    extern \"C\" { fn matrix() -> *Mat; fn more() -> bool; }
    struct Mat { m: [[f32; 4]; 4] }
    impl Mat {
        fn mul(restrict out: *Mat, a: *const Mat, b: *const Mat) {
            let mut i = 0;
            while i < 4 {
                let mut j = 0;
                while j < 4 {
                    out.m[i][j] = a.m[i][0] * b.m[0][j] + a.m[i][1] * b.m[1][j]
                        + a.m[i][2] * b.m[2][j] + a.m[i][3] * b.m[3][j];
                    j += 1;
                }
                i += 1;
            }
        }
    }";

/// LLVM forgets a `restrict` when it copies a function into its caller, so it has to use it before that.
#[test]
fn what_restrict_gives_survives_inlining() {
    let source =
        format!("{MATRIX} fn main() {{ while more() {{ Mat::mul(matrix(), matrix(), matrix()); }} }}");
    for profile in [Dev, Release] {
        let text = ir(&source, profile);
        assert!(!text.contains("Mat::mul"), "{text}");
        assert!(text.contains("fmul <4 x float>") || text.contains("fmul <8 x float>"), "{text}");
        assert!(!text.contains("fmul float"), "{text}");
        assert!(!text.contains("noinline"), "{text}");
    }
}

/// The IR of a program before LLVM optimizes it.
fn before_llvm(compiled: &Compiled, options: &Options) -> String {
    let session = Session::new(options).unwrap();
    write_program(&session, &compiled.input(), options);
    session.verify().unwrap();
    session.ir()
}

/// Whether each call of `g` in the function `f` waits for the first round.
fn waiting(params: &str, body: &str, profile: Profile) -> Vec<bool> {
    let source = format!(
        "struct P {{ x: i32, y: i32, at: *i32 }}
        fn g(restrict to: *i32, n: i32, from: *const i32) {{ *to = *from + n; }}
        fn two(restrict to: *i32, restrict from: *const i32) {{ *to = *from; }}
        fn free(to: *i32, from: *i32) {{ *to = *from; }}
        fn compared(restrict to: *i32, from: *i32) {{ if to != from {{ *to = *from; }} }}
        fn f({params}) {{ {body} }}
        extern \"C\" {{ fn p() -> *P; fn q() -> *i32; }}
        fn main() {{ f(p(), q(), q()); }}"
    );
    let text = before_llvm(&compile(&source, profile), &options(profile));
    let f = function(&text, "f");
    // The attributes of a call have a number, and are listed at the end of the text.
    let noinline = text.lines().find(|line| line.ends_with("= { noinline }"));
    let mark = noinline.map(|line| format!(" {}", line.split(' ').nth(1).unwrap()));
    let calls = f.lines().filter(|line| line.contains("call void @crust."));
    calls.map(|line| mark.as_ref().is_some_and(|mark| line.trim_end().ends_with(mark.as_str()))).collect()
}

#[test]
fn calls_wait_if_the_caller_does_not_promise_the_same() {
    let restrict = "restrict p: *P, restrict q: *i32, r: *i32";
    for (params, body, waits) in [
        // The caller promises nothing, or nothing about this pointer.
        ("p: *P, q: *i32, r: *i32", "g(q, 1, r);", true),
        (restrict, "g(r, 1, q);", true),
        (restrict, "g(p.at, 1, q);", true),
        (restrict, "let mut x = 1; g(&x, 1, q);", true),
        (restrict, "g(if *r == 1 { q } else { &p.x }, 1, r);", true),
        // The caller doesn't say that these two are different.
        (restrict, "g(&p.x, 1, &p.y);", true),
        (restrict, "two(q, r);", true),
        // LLVM doesn't know about the caller's `restrict`.
        ("p: *P, restrict q: *i32, r: *i32", "if q != r { g(q, 1, r); }", true),
        // The caller promises the same.
        (restrict, "g(q, 1, r);", false),
        (restrict, "g(q + 1, *q, &p.x);", false),
        (restrict, "g(&p.x, p.y, q);", false),
        (restrict, "two(&p.x, q);", false),
        // There is no `restrict` that LLVM knows about.
        (restrict, "free(q, r);", false),
        (restrict, "compared(q, r);", false),
    ] {
        assert_eq!(waiting(params, body, Release), [waits], "{body}");
        assert_eq!(waiting(params, body, Dev), [waits], "{body}");
        // Nothing is inlined there.
        assert_eq!(waiting(params, body, Debug), [false], "{body}");
    }
}

#[test]
fn very_many_restrict_parameters() {
    let names: Vec<_> = (0..1100).map(|index| format!("p{index}")).collect();
    let params: Vec<_> = names.iter().map(|name| format!("restrict {name}: *i32")).collect();
    let source = format!(
        "{CANVAS} fn f({params}) {{ if p3 == p4 {{ f({args}); }} }}
        fn main() {{ f({numbers}); }}",
        params = params.join(", "),
        args = names.join(", "),
        numbers = (1..=1100).map(|n| format!("{n} as *i32")).collect::<Vec<_>>().join(", "),
    );
    let text = ir(&source, Debug);
    assert_eq!(head(&text, "@crust.f").matches("noalias").count(), 1098);
}
