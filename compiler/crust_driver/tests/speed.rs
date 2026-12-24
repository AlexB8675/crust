//! Measures how fast the compiler finds errors in a large program:
//!
//! `cargo test --release -p crust_driver --test speed -- --ignored --nocapture`

use std::fmt::Write;
use std::time::{Duration, Instant};

use crust_codegen::Profile;
use crust_driver::{Session, check};
use crust_syntax::with_deep_stack;

/// A correct program with this many lines, in functions of ten lines that call each other.
fn program(lines: usize) -> String {
    let mut source = String::from("fn work_0(count: i32, scale: f64) -> i32 { count }\n");
    for index in 1..lines / 10 {
        let previous = index - 1;
        write!(
            source,
            "fn work_{index}(count: i32, scale: f64) -> i32 {{
    let mut total = count * 3 + {index};
    let limit: i32;
    if scale > 1.5 && total != 0 {{ limit = 10; }} else {{ limit = (scale * 2.0) as i32; }}
    let mut i = 0;
    while i < limit {{
        total += work_{previous}(i, scale / 2.0) % 7; i += 1;
    }}
    total
}}
"
        )
        .unwrap();
    }
    source
}

fn time_to_check(source: &str) -> Duration {
    let mut session = Session::default();
    let file = session.sources.add("large.crust".into(), source.into());
    let start = Instant::now();
    let checked = with_deep_stack(|| check(&mut session, file, Profile::Debug));
    let time = start.elapsed();
    assert!(checked.is_some(), "{}", session.take_messages());
    time
}

#[test]
#[ignore = "only a release build gives useful numbers"]
fn check_speed() {
    let sources = [program(50_000), program(100_000)];
    // Other programs can only make a run slower, so the best one counts. The sizes take turns, so that both
    // are slowed down alike.
    let mut best = [Duration::MAX; 2];
    for _ in 0..20 {
        for (best, source) in best.iter_mut().zip(&sources) {
            *best = time_to_check(source).min(*best);
        }
    }
    let [half, full] = best;
    let ratio = full.as_secs_f64() / half.as_secs_f64();
    println!("50,000 lines: {half:?}; 100,000 lines: {full:?}; {ratio:.2} times as long");
    assert!(full < Duration::from_secs(1));
    assert!(ratio < 2.3, "a stage is not linear");
}

/// Programs with thousands of mistakes, which are searched for similar names and printed.
#[test]
#[ignore = "only a release build gives useful numbers"]
fn error_speed() {
    let lines = |line: fn(usize) -> String| (0..20_000).map(line).collect::<String>();
    let programs = [
        ("one missing function", lines(|index| format!("fn work_{index}() {{ missing_one(); }}\n"))),
        ("misspelled names", lines(|index| format!("fn work_{index}() {{ wrok_{index}(); }}\n"))),
        ("one long line", format!("fn f() {{ {} }}", lines(|index| format!("unknown_{index}; ")))),
        ("broken statements", lines(|index| format!("fn work_{index}() {{ let = ; ) }}\n"))),
    ];
    for (name, source) in programs {
        let mut session = Session::default();
        let file = session.sources.add("wrong.crust".into(), source);
        let start = Instant::now();
        with_deep_stack(|| check(&mut session, file, Profile::Debug));
        let length = session.take_messages().len();
        let time = start.elapsed();
        println!("{name}: {time:?}, {length} bytes of errors");
        assert!(time < Duration::from_secs(1) && length < 200_000);
    }
}
