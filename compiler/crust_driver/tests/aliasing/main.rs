//! Compares what random programs with many overlapping pointers compute with what an interpreter makes of them.
//!
//! The interpreter knows the rule about `restrict`. At first, most pointer parameters have one. Whenever a program would
//! break its promise, it loses this `restrict`, and starts again. So every program follows the rule, but only just: all
//! parameters promise as much as they can, and an optimization that goes too far shows up as a wrong result.
//!
//! Mistakes that were planted in the compiler show what this finds: `noalias` for every pointer, for those in memory or for
//! those that are compared, LLVM's own notes about `noalias`, and its pass `argpromotion`. It doesn't find a comparison with
//! a pointer that is only perhaps the same parameter, which is in `tests/run/comparing_pointers.crust`. All memory is a few
//! `i32` and pointers, so this says nothing about long loops, other types or libraries.
//!
//! A failure leaves the program in the test folder. `CRUST_SEEDS=200` tests more programs than usual.

#[path = "../common/mod.rs"]
mod common;
mod machine;
mod program;
mod writer;

use std::fmt::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use common::{PROFILES, Random, build, folder, side_by_side, text};
use machine::{Machine, Stop};
use program::{GIVEN, Test};
use writer::Writer;

/// How many programs are in one file.
const TESTS: usize = 100;

/// A test that keeps all promises, and what it prints. There are many programs that can't be used.
fn valid_test(random: &mut Random) -> (Test, String) {
    loop {
        let mut test = Writer::test(random.next());
        loop {
            match Machine::run(&test) {
                Ok(output) => return (test, output),
                Err(Stop::Overlap(function, param)) => test.functions[function].restrict[param] = false,
                Err(Stop::Invalid) => break,
            }
        }
    }
}

/// Runs one file of tests in every kind of build. Returns the tests with wrong results.
fn wrong_results(folder: &Path, seed: u64) -> Vec<String> {
    let mut random = Random(seed);
    let (mut source, mut calls, mut wanted) = (String::from(GIVEN), String::new(), String::new());
    for index in 0..TESTS {
        let (test, output) = valid_test(&mut random);
        test.write(index, &mut source);
        writeln!(calls, "    test{index}();").unwrap();
        wanted += &output;
    }
    // The end of the input is -1.
    writeln!(source, "fn main() {{\n    Z = (getchar() + 1) as usize;\n{calls}}}").unwrap();
    let mut wrong = Vec::new();
    for profile in PROFILES {
        let exe = build(folder, &seed.to_string(), &source, profile);
        let ran = Command::new(&exe).stdin(Stdio::null()).output().unwrap();
        let found = text(&ran.stdout);
        let different =
            wanted.lines().zip(found.lines()).enumerate().filter(|(_, (wanted, found))| wanted != found);
        wrong.extend(different.map(|(index, _)| format!("seed {seed}, {profile:?}: test{index}")));
        if !ran.status.success() || wanted.lines().count() != found.lines().count() {
            wrong.push(format!("seed {seed}, {profile:?}: {:?} {}", ran.status.code(), text(&ran.stderr)));
        }
    }
    wrong
}

#[test]
fn programs_with_overlapping_pointers_are_right() {
    let folder = folder("aliasing");
    let files = std::env::var("CRUST_SEEDS").map_or(10, |count| count.parse().unwrap());
    let wrong = side_by_side(files, |seed| wrong_results(&folder, seed as u64)).concat();
    assert!(wrong.is_empty(), "{} wrong results:\n{}", wrong.len(), wrong.join("\n"));
}
