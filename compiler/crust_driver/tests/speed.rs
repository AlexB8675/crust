//! Measures how fast the compiler finds errors in a large program:
//!
//! `cargo test --release -p crust_driver --test speed -- --ignored --nocapture`

mod common;

use std::fmt::Write;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use crust_codegen::Profile;
use crust_driver::{Project, Session, check};
use crust_syntax::with_deep_stack;

use common::{folder, text, write_files};

/// A correct program with this many lines, in groups of twenty that use the group before: a struct with a method, an
/// enum, and a function with arrays, `match` and calculations.
fn program(lines: usize) -> String {
    let mut source = String::from("fn work_0(count: i32, scale: f64) -> i32 { count }\n");
    for index in 1..lines / 20 {
        let previous = index - 1;
        write!(
            source,
            "struct Point_{index} {{ x: i32, y: i32, scale: f64, all: [i32; 4] }}
enum Shape_{index} {{ Empty, Circle(f64), Points {{ first: Point_{index}, count: i32 }} }}
impl Point_{index} {{
    fn sum(*const self, by: i32) -> i32 {{ self.x * by + self.y + self.all[(by & 3) as usize] }}
}}
fn work_{index}(count: i32, scale: f64) -> i32 {{
    let mut total = count * 3 + {index};
    let mut point = Point_{index} {{ x: count, y: total, scale, all: [1, 2, count, 4] }};
    let shape = if scale > 1.5 {{ Shape_{index}::Circle(scale) }} else {{ Shape_{index}::Points {{ first: point, count }} }};
    let mut i = 0;
    while i < 10 && total != 0 {{
        point.all[(i & 3) as usize] += work_{previous}(i, scale / 2.0) % 7; i += 1;
    }}
    match shape {{
        Shape_{index}::Circle(radius) if radius > 2.0 => total += radius as i32,
        Shape_{index}::Points {{ first, count: 1..=9 }} => total += first.sum(2),
        _ => total -= point.sum(i),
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
    let project = Project::single_file(file, &session.sources);
    let start = Instant::now();
    let checked = with_deep_stack(|| check(&mut session, &project, Profile::Debug));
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
    for _ in 0..12 {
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

/// A project with 100,000 lines in 200 files. Each module uses the one before it.
#[test]
#[ignore = "only a release build gives useful numbers"]
fn many_files() {
    let mut files = String::from("// src/main.crust\nuse m199::entry;\nfn main() -> i32 { entry(1, 2.0) }\n");
    for index in 0..200 {
        let (uses, call) = match index {
            0 => (String::new(), "0".into()),
            _ => (format!("use m{} as before;", index - 1), "before::entry(count, scale)".to_string()),
        };
        write!(
            files,
            "// src/m{index}.crust\n{uses}\n{}pub fn entry(count: i32, scale: f64) -> i32 {{ {call} + work_24(count, scale) }}\n",
            program(500)
        )
        .unwrap();
    }
    let large = write_files(&folder("speed_large"), &files);
    let small = write_files(&folder("speed_small"), &(program(100) + "fn main() { }"));
    // The whole command counts, with starting it and reading the files.
    let time = |project: &Path, threads: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
        command.arg("check").arg(project).env_remove("CRUST_THREADS");
        command.envs(threads.map(|threads| ("CRUST_THREADS", threads)));
        let start = Instant::now();
        let output = command.output().unwrap();
        let time = start.elapsed();
        assert!(output.status.success(), "{}", text(&output.stderr));
        time
    };
    let mut best = [Duration::MAX; 4];
    for _ in 0..12 {
        let times =
            [time(&large, Some("1")), time(&large, None), time(&small, Some("1")), time(&small, None)];
        best = std::array::from_fn(|index| best[index].min(times[index]));
    }
    let [one, many, small_one, small_many] = best;
    let ratio = one.as_secs_f64() / many.as_secs_f64();
    println!(
        "100,000 lines in 200 files: {one:?} with one thread, {many:?} with many, {ratio:.1} times as fast"
    );
    println!("100 lines: {small_one:?} with one thread, {small_many:?} with many");
    assert!(ratio > 2.0);
    assert!(small_many < small_one.mul_f64(1.2));
}

/// Programs with thousands of mistakes, which are searched for similar names and printed.
#[test]
#[ignore = "only a release build gives useful numbers"]
fn error_speed() {
    let lines = |line: fn(usize) -> String| (0..20_000).map(line).collect::<String>();
    let methods = lines(|index| format!("fn method_number_{index}(*const self) {{ }}\n"));
    let calls = lines(|index| format!("fn work_{index}(s: S) {{ s.method_numbr_{index}(); }}\n"));
    let fields = lines(|index| format!("field_number_{index}: i32, "));
    let lengths =
        lines(|index| format!("let a{index} = [0u8; {{ let s = S {{ field_numbr_1: 1 }}; 1 }}];\n"));
    let programs = [
        ("one missing function", lines(|index| format!("fn work_{index}() {{ missing_one(); }}\n"))),
        ("misspelled names", lines(|index| format!("fn work_{index}() {{ wrok_{index}(); }}\n"))),
        ("one long line", format!("fn f() {{ {} }}", lines(|index| format!("unknown_{index}; ")))),
        ("broken statements", lines(|index| format!("fn work_{index}() {{ let = ; ) }}\n"))),
        ("misspelled methods", format!("struct S {{ }} impl S {{ {methods} }}\n{calls}")),
        ("misspelled fields in lengths", format!("struct S {{ {fields} }}\nfn f() {{ {lengths} }}")),
    ];
    for (name, source) in programs {
        let mut session = Session::default();
        let file = session.sources.add("wrong.crust".into(), source);
        let project = Project::single_file(file, &session.sources);
        let start = Instant::now();
        with_deep_stack(|| check(&mut session, &project, Profile::Debug));
        let length = session.take_messages().len();
        let time = start.elapsed();
        println!("{name}: {time:?}, {length} bytes of errors");
        assert!(time < Duration::from_secs(1) && length < 200_000);
    }

    // All files together have one limit for the work on suggestions.
    let wrong: String =
        (0..1_000).map(|index| format!("fn work_{index}() {{ wrok_{index}(); }}\n")).collect();
    let files = (0..50).map(|index| format!("// src/m{index}.crust\n{wrong}"));
    let project =
        write_files(&folder("speed_wrong"), &files.chain(["// src/main.crust\n".into()]).collect::<String>());
    let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
    let start = Instant::now();
    let output = command.arg("check").arg(project).env("CRUST_THREADS", "1").output().unwrap();
    let time = start.elapsed();
    println!("misspelled names in 50 files: {time:?}");
    assert!(text(&output.stderr).contains("50000 errors") && time < Duration::from_secs(1));
}
