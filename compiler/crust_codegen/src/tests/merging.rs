//! Merging copies of a value in LLVM's code.

use super::*;

/// Merges, and returns how many phis are gone and what is left.
fn merge(ir: &str) -> (usize, String) {
    let session = Session::from_ir(ir);
    session.verify().unwrap();
    let count = session.merge_copies();
    session.verify().unwrap();
    (count, session.ir())
}

/// A loop with these phis. `%next` and `%other` are different numbers in each round, and both ways back lead to `%loop`.
fn loop_with(phis: &str, after: &str) -> String {
    format!(
        "define void @f(i32 %n, ptr %out) {{
start:
  br label %loop
loop:
{phis}
  %count = phi i32 [ 0, %start ], [ %next, %loop ], [ %next, %again ]
  %next = add i32 %count, 1
  %other = mul i32 %count, 3
  %done = icmp eq i32 %next, %n
  br i1 %done, label %loop, label %again
again:
  %stop = icmp eq i32 %other, %n
  br i1 %stop, label %end, label %loop
end:
{after}
  ret void
}}"
    )
}

#[test]
fn llvm_code_with_two_copies_keeps_one() {
    let (count, ir) = merge(&loop_with(
        "  %a = phi i32 [ 7, %start ], [ %next, %loop ], [ %other, %again ]
  %b = phi i32 [ 7, %start ], [ %next, %loop ], [ %other, %again ]",
        "  %sum = add i32 %a, %b
  store i32 %sum, ptr %out",
    ));
    assert_eq!((count, ir.matches(" = phi ").count()), (1, 2), "{ir}");
    assert!(ir.contains("%sum = add i32 %a, %a"), "{ir}");
}

/// Each pair has one difference, and nothing else changes in the text.
#[test]
fn llvm_code_with_different_values_stays() {
    let pairs = [
        (
            "the start",
            "i32 [ 7, %start ], [ %next, %loop ], [ %other, %again ]",
            "i32 [ 8, %start ], [ %next, %loop ], [ %other, %again ]",
        ),
        (
            "one way back",
            "i32 [ 7, %start ], [ %next, %loop ], [ %other, %again ]",
            "i32 [ 7, %start ], [ %next, %loop ], [ %next, %again ]",
        ),
        (
            "the ways swapped",
            "i32 [ 7, %start ], [ %next, %loop ], [ %other, %again ]",
            "i32 [ 7, %start ], [ %other, %loop ], [ %next, %again ]",
        ),
        (
            "the type",
            "i32 [ 0, %start ], [ 0, %loop ], [ 0, %again ]",
            "i64 [ 0, %start ], [ 0, %loop ], [ 0, %again ]",
        ),
        (
            "the flags",
            "float [ 0.0, %start ], [ 1.0, %loop ], [ 2.0, %again ]",
            "nnan float [ 0.0, %start ], [ 1.0, %loop ], [ 2.0, %again ]",
        ),
        (
            "the flags of vectors",
            "<2 x float> [ zeroinitializer, %start ], [ zeroinitializer, %loop ], [ zeroinitializer, %again ]",
            "nsz <2 x float> [ zeroinitializer, %start ], [ zeroinitializer, %loop ], [ zeroinitializer, %again ]",
        ),
    ];
    for (difference, a, b) in pairs {
        let ir = loop_with(&format!("  %a = phi {a}\n  %b = phi {b}"), "");
        let before = Session::from_ir(&ir).ir();
        assert_eq!(merge(&ir), (0, before), "{difference}");
        let (count, _) = merge(&loop_with(&format!("  %a = phi {a}\n  %b = phi {a}\n  %c = phi {b}"), ""));
        assert_eq!(count, 1, "{difference}");
    }
}

/// Phis read others that come later in the text: each other, and those of an inner loop.
#[test]
fn phis_that_come_later() {
    let (count, ir) = merge(&loop_with(
        "  %a = phi i32 [ 7, %start ], [ %b, %loop ], [ %other, %again ]
  %b = phi i32 [ 7, %start ], [ %a, %loop ], [ %other, %again ]",
        "",
    ));
    assert_eq!(count, 1, "{ir}");

    let (count, ir) = merge(
        "define i32 @f(i1 %x, i1 %y, i32 %value) {
start:
  br label %outer
outer:
  %a = phi i32 [ 0, %start ], [ %c, %outer.end ]
  %b = phi i32 [ 0, %start ], [ %d, %outer.end ]
  br label %inner
inner:
  %c = phi i32 [ %a, %outer ], [ %c, %inner ], [ %value, %inner.again ]
  %d = phi i32 [ %b, %outer ], [ %d, %inner ], [ %value, %inner.again ]
  br i1 %x, label %inner, label %inner.again
inner.again:
  br i1 %y, label %inner, label %outer.end
outer.end:
  br i1 %x, label %outer, label %end
end:
  %result = sub i32 %c, %d
  ret i32 %result
}",
    );
    assert_eq!(count, 2, "{ir}");
    assert!(ir.contains("%result = sub i32 %c, %c"), "{ir}");
}

/// Three variables that take turns are only copies if all three start the same. Those of two groups are mixed here.
#[test]
fn three_that_take_turns() {
    let text = |last_start: &str| {
        loop_with(
            &format!(
                "  %a = phi i32 [ 1, %start ], [ %b, %loop ], [ %b, %again ]
  %x = phi i32 [ 2, %start ], [ %y, %loop ], [ %y, %again ]
  %b = phi i32 [ 1, %start ], [ %c, %loop ], [ %c, %again ]
  %y = phi i32 [ 2, %start ], [ %x, %loop ], [ %x, %again ]
  %c = phi i32 [ {last_start}, %start ], [ %a, %loop ], [ %a, %again ]"
            ),
            "  %sum = add i32 %b, %c
  %sum.2 = add i32 %sum, %y
  store i32 %sum.2, ptr %out",
        )
    };
    let (count, ir) = merge(&text("1"));
    assert_eq!(count, 3, "{ir}");
    assert!(ir.contains("%sum = add i32 %a, %a") && ir.contains("%sum.2 = add i32 %sum, %x"), "{ir}");
    let (count, ir) = merge(&text("3"));
    assert_eq!(count, 1, "{ir}");
}

/// LLVM has no flags for structs and arrays with floats in them.
#[test]
fn values_with_floats_in_them() {
    let phi = |name: &str, ty: &str| {
        format!("  %{name} = phi {ty} [ zeroinitializer, %start ], [ poison, %loop ], [ undef, %again ]\n")
    };
    let phis = ["{ float, double }", "[2 x float]", "<2 x float>", "<vscale x 2 x float>"];
    let two = |(number, ty): (usize, &&str)| phi(&format!("a{number}"), ty) + &phi(&format!("b{number}"), ty);
    let (count, ir) = merge(&loop_with(&phis.iter().enumerate().map(two).collect::<String>(), ""));
    assert_eq!(count, phis.len(), "{ir}");
}

#[test]
fn one_block_twice() {
    let (count, ir) = merge(
        "define i32 @f(i32 %x) {
start:
  switch i32 %x, label %other [ i32 1, label %end i32 2, label %end ]
other:
  br label %end
end:
  %a = phi i32 [ 5, %start ], [ 5, %start ], [ 6, %other ]
  %b = phi i32 [ 6, %other ], [ 5, %start ], [ 5, %start ]
  %result = add i32 %a, %b
  ret i32 %result
}",
    );
    assert_eq!(count, 1, "{ir}");
}

/// `undef` can be a different number at each use, so one number for both is allowed. `poison` is worse than `undef`, so
/// it must not take its place.
#[test]
fn undefined_inputs() {
    let phis = |a: &str, b: &str| {
        loop_with(
            &format!(
                "  %a = phi i32 [ {a}, %start ], [ %next, %loop ], [ %other, %again ]
  %b = phi i32 [ {b}, %start ], [ %next, %loop ], [ %other, %again ]"
            ),
            "",
        )
    };
    assert_eq!(merge(&phis("undef", "undef")).0, 1);
    assert_eq!(merge(&phis("poison", "poison")).0, 1);
    assert_eq!(merge(&phis("undef", "poison")).0, 0);
    assert_eq!(merge(&phis("undef", "0")).0, 0);

    // Each `freeze` chooses a number of its own.
    let phis = |other: &str| {
        format!(
            "define i32 @f(i1 %again) {{
start:
  br label %loop
loop:
  %a = phi i32 [ undef, %start ], [ %one, %loop ]
  %b = phi i32 [ undef, %start ], [ {other}, %loop ]
  %one = freeze i32 %a
  %two = freeze i32 %b
  br i1 %again, label %loop, label %end
end:
  %result = sub i32 %one, %two
  ret i32 %result
}}"
        )
    };
    assert_eq!(merge(&phis("%one")).0, 1);
    assert_eq!(merge(&phis("%two")).0, 0);
}

#[test]
fn debug_information_follows() {
    let (count, ir) = merge(
        r#"define i32 @f(i32 %n) !dbg !4 {
start:
  br label %loop
loop:
  %a = phi i32 [ 0, %start ], [ %next, %loop ]
  %b = phi i32 [ 0, %start ], [ %next, %loop ]
    #dbg_value(i32 %b, !7, !DIExpression(), !8)
  %next = add i32 %a, 1, !dbg !8
  %more = icmp slt i32 %next, %n, !dbg !8
  br i1 %more, label %loop, label %end, !dbg !8
end:
  ret i32 %b, !dbg !8
}
!llvm.dbg.cu = !{!0}
!llvm.module.flags = !{!2}
!0 = distinct !DICompileUnit(language: DW_LANG_C, file: !1, emissionKind: FullDebug)
!1 = !DIFile(filename: "a.crust", directory: ".")
!2 = !{i32 2, !"Debug Info Version", i32 3}
!3 = !DISubroutineType(types: !6)
!4 = distinct !DISubprogram(name: "f", file: !1, line: 1, type: !3, unit: !0, spFlags: DISPFlagDefinition)
!5 = !DIBasicType(name: "i32", size: 32, encoding: DW_ATE_signed)
!6 = !{!5, !5}
!7 = !DILocalVariable(name: "copy", scope: !4, file: !1, line: 2, type: !5)
!8 = !DILocation(line: 2, scope: !4)"#,
    );
    assert_eq!(count, 1, "{ir}");
    assert!(ir.contains("#dbg_value(i32 %a, "), "{ir}");
}

#[test]
fn blocks_that_are_never_reached() {
    let (count, ir) = merge(
        "declare i32 @g()
define i32 @f() {
start:
  ret i32 0
lost:
  %a = phi i32 [ %a, %lost ]
  %b = phi i32 [ %b, %lost ]
  br label %lost
}",
    );
    assert_eq!(count, 1, "{ir}");
}

/// An `alloca` is a variable in memory. A caller that keeps one in a register has a second copy of what the called
/// function keeps in one.
#[test]
fn loops_with_two_copies_vectorize() {
    let start = "extern \"C\" { fn buffer() -> *Buffer; } struct Buffer { items: *[i32], used: usize }";
    // Inlining first is enough here.
    let largest = "fn change(b: *const Buffer, best: *i32) {
        let mut i = 0;
        while i < b.used { if b.items[i] > *best { *best = b.items[i]; } i += 1; }
    }";
    // This call waits for the end of the first round, so the second merging has to find the copies.
    let grow = "fn change(restrict b: *Buffer, restrict best: *i32) {
        let mut i = 0;
        while i < b.used {
            let x = (b.items[i] & 1023) + 1;
            b.items[i] = x;
            if x > *best { *best = x; }
            i += 1;
        }
    }";
    // The program itself has a copy.
    let count = "fn change(b: *const Buffer, found: *i32) {
        let (items, used) = (b.items, b.used);
        let mut kept = *found;
        let mut i = 0;
        while i < used { if items[i] > 7 { kept += 1; *found = kept; } i += 1; }
    }";
    // The other two have a check in each round of a dev build.
    for (function, profile) in [(largest, Dev), (largest, Release), (grow, Release), (count, Release)] {
        let main = "fn main() -> i32 { let mut value = 0; change(buffer(), &value); value }";
        let text = ir(&format!("{start} {function} {main}"), profile);
        assert!(text.contains("<8 x i32>"), "{function}, {profile:?}: {text}");
    }
}

/// A function looks much smaller to LLVM if it knows that a part of it never runs. So it has to know the values of the
/// caller's variables before it decides what to inline.
#[test]
fn known_arguments_count_before_inlining() {
    let calls = "*best = heavy(*best); ".repeat(10);
    let source = format!(
        "extern \"C\" {{ fn buffer() -> *Buffer; fn heavy(x: i32) -> i32; }}
        struct Buffer {{ items: *[i32], used: usize }}
        fn change(b: *const Buffer, best: *i32, is_slow: bool) {{
            if is_slow {{ {calls} }}
            let mut i = 0;
            while i < b.used {{ if b.items[i] > *best {{ *best = b.items[i]; }} i += 1; }}
        }}
        fn main() -> i32 {{
            let is_slow = false;
            let (mut first, mut second) = (0, 0);
            change(buffer(), &first, is_slow);
            change(buffer(), &second, is_slow);
            first + second
        }}"
    );
    for profile in [Dev, Release] {
        let text = ir(&source, profile);
        assert!(text.contains("<8 x i32>") && !text.contains("@heavy("), "{profile:?}: {text}");
    }
}

/// The memory for a large result is `noalias` only until the call is inlined. Before that, LLVM has to find out that
/// nothing else changes in the loops of `times`.
#[test]
fn large_results_are_inlined_later() {
    let text = ir(
        "struct Matrix { m: [f64; 16] }
        fn times(a: *const Matrix, b: *const Matrix) -> Matrix {
            let mut out = Matrix { m: [0.0; 16] };
            let mut r = 0;
            while r < 4 {
                let mut c = 0;
                while c < 4 {
                    let mut k = 0;
                    while k < 4 { out.m[r * 4 + c] += a.m[r * 4 + k] * b.m[k * 4 + c]; k += 1; }
                    c += 1;
                }
                r += 1;
            }
            out
        }
        extern \"C\" { fn matrices() -> *Matrix; }
        fn main() {
            let m = matrices();
            let mut i = 0;
            while i < 1000 { m[2] = times(&m[0], &m[1]); m[0].m[i & 15] = m[2].m[3]; i += 1; }
        }",
        Release,
    );
    let main = function(&text, "main");
    let is_read = |line: &&str| line.contains(" = load ") && line.contains("double");
    let reads = main.lines().filter(is_read).count();
    assert!((1..=20).contains(&reads), "{reads} reads in {text}");
}

/// A call with both reasons to wait has to wait for the later step.
#[test]
fn restrict_with_a_large_result() {
    let text = ir(
        "struct Four { v: [i32; 4] }
        struct Large { v: [i32; 64] }
        fn added(restrict a: *Four, restrict b: *const Four) -> Large {
            a.v[0] += b.v[0]; a.v[1] += b.v[1]; a.v[2] += b.v[2]; a.v[3] += b.v[3];
            Large { v: [0; 64] }
        }
        extern \"C\" { fn four() -> *Four; fn take(l: *Large); }
        fn main() { let mut l = added(four(), four()); take(&l); }",
        Release,
    );
    assert!(function(&text, "main").contains("add <4 x i32>"), "{text}");
}

/// Both functions call themselves, so LLVM can't inline them completely, and both are copied into `main`.
#[test]
fn no_call_stays_marked() {
    let source = "struct Large { v: [i32; 64] }
        fn large(n: i32) -> Large {
            if n == 0 { return Large { v: [1; 64] }; }
            let mut l = large(n / 2);
            l.v[(n & 63) as usize] += large(n / 3).v[2];
            l
        }
        fn added(restrict p: *i32, n: i32) -> i32 {
            if n == 0 { return *p; }
            *p += added(number(), n / 2);
            added(number(), n / 3) + *p
        }
        fn both(n: i32) -> i32 { large(n).v[3] + added(number(), n) }
        extern \"C\" { fn number() -> *i32; }
        fn main() -> i32 { both(*number()) + both(*number()) }";
    let marks = |text: &str| {
        let has =
            |mark: &str| text.lines().any(|line| line.starts_with("attributes ") && line.ends_with(mark));
        [has("= { noinline \"crust-first-step\" }"), has("= { noinline }")]
    };
    let before = |profile| before_llvm(&compile(source, profile), &options(profile));
    assert_eq!(marks(&before(Debug)), [false, false]);
    for profile in [Dev, Release] {
        assert_eq!(marks(&before(profile)), [true, true]);
        let text = ir(source, profile);
        assert_contains(&text, &["call fastcc void @crust.large(", "call fastcc i32 @crust.added("]);
        // The function that ends a program with a message is never inlined.
        let is_mark = |line: &str| line.contains("noinline") && !line.contains("cold noinline noreturn");
        assert!(!text.contains("crust-first-step") && !text.lines().any(is_mark), "{text}");
    }
}

/// `tests/run/copies.crust` shows that only copies are merged. This needs some that are.
#[test]
fn the_program_with_copies_has_some() {
    let source = include_str!("../../../../tests/run/copies.crust");
    for profile in [Dev, Release] {
        let session = Session::new(&options(profile)).unwrap();
        write_program(&session, &compile(source, profile).input(), &options(profile));
        let count = session.inline_and_merge().unwrap();
        assert!(count >= 10, "{count} copies, {profile:?}");
    }
}
