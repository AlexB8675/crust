//! Merging copies of a value in LLVM's code.

use crate::llvm::Session;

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
