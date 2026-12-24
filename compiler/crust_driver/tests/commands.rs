//! Runs the `crust` command the way people do.

mod common;

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use common::{crust, folder, side_by_side, text};

const SUM: &str = include_str!("../../../tests/run/sum.crust");

/// A folder with one source file in it.
fn source(test: &str, name: &str, content: &str) -> PathBuf {
    let path = folder(test).join(name);
    fs::write(&path, content).unwrap();
    path
}

fn path(path: &std::path::Path) -> &str {
    path.to_str().unwrap()
}

/// Runs `crust`, and checks its exit code and what it prints to the error stream.
#[track_caller]
fn assert_fails(args: &[&str], code: i32, parts: &[&str]) {
    let output = crust(args);
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{args:?}: {stderr}");
    for part in parts {
        assert!(stderr.contains(part), "`{part}` is missing in:\n{stderr}");
    }
}

#[test]
fn no_main() {
    let file = source("no_main", "empty.crust", "");
    assert_eq!(crust(["check", path(&file)]).status.code(), Some(0));
    assert_fails(
        &["build", path(&file)],
        1,
        &["error[E0205]: this program has no `main` function", "1 error"],
    );
    assert_fails(&["check", path(&file), "--dump=llvm-ir"], 1, &["E0205"]);
    fs::write(&file, "impl P { fn main() { } } struct P;").unwrap();
    assert_fails(&["run", path(&file)], 1, &["E0205"]);
    assert!(!file.with_file_name("build").exists());
}

#[test]
fn wrong_main() {
    let file = source("wrong_main", "a.crust", "fn main(a: i32) { }");
    assert_fails(&["build", path(&file)], 1, &["error[E0206]", "a.crust:1:4"]);
    fs::write(&file, "fn main() -> bool { true }").unwrap();
    assert_fails(&["build", path(&file)], 1, &["error[E0206]"]);
    assert_eq!(crust(["check", path(&file)]).status.code(), Some(0));
}

#[test]
fn errors_are_printed_in_order() {
    let file = source("errors", "a.crust", "fn main() {\n    let a = b;\n    let c: i32 = true;\n}\n");
    let stderr = text(&crust(["check", path(&file)]).stderr);
    let (first, second) = (stderr.find("E0200").unwrap(), stderr.find("E0300").unwrap());
    assert!(first < second && stderr.ends_with("\n2 errors\n"), "{stderr}");
}

#[test]
fn output_goes_beside_the_source() {
    let file = source("beside", "a.b.crust", SUM);
    for (option, profile) in [("--release", "release"), ("--cpu=x86-64", "debug")] {
        let output = crust(["build", path(&file), option]);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
        let exe = file.with_file_name("build").join(profile).join("a.b.exe");
        assert!(text(&output.stderr).contains("a.b.exe"));
        assert_eq!(Command::new(exe).output().unwrap().status.code(), Some(42));
    }
}

#[test]
fn path_with_spaces_and_accents() {
    let file = folder("spaces").join("my prögram").join("a b.crust");
    fs::create_dir(file.parent().unwrap()).unwrap();
    fs::write(&file, SUM).unwrap();
    let output = crust(["run", path(&file)]);
    assert_eq!(
        (output.status.code(), text(&output.stdout)),
        (Some(42), "O".into()),
        "{}",
        text(&output.stderr)
    );
}

#[test]
fn a_file_in_the_current_folder() {
    let file = source("current", "sum.crust", SUM);
    let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
    let output = command.current_dir(file.parent().unwrap()).args(["run", "sum.crust"]).output().unwrap();
    assert_eq!(output.status.code(), Some(42), "{}", text(&output.stderr));
}

#[test]
fn output_in_use() {
    let file = source("in_use", "endless.crust", "fn main() { while true { } }");
    assert_eq!(crust(["build", path(&file)]).status.code(), Some(0));
    let mut running = Command::new(file.with_file_name("build").join("debug/endless.exe")).spawn().unwrap();
    let second = crust(["build", path(&file)]);
    running.kill().unwrap();
    running.wait().unwrap();
    let stderr = text(&second.stderr);
    assert_eq!(second.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("endless.exe") && stderr.contains("may still be running"), "{stderr}");
}

#[test]
fn files_that_cannot_be_used() {
    assert_fails(&["check", "nope.crust"], 2, &["can't read `nope.crust`"]);
    let file = source("unusable", "a.crust", SUM);
    assert_fails(&["check", path(file.parent().unwrap())], 2, &["there is no `crust.toml` in"]);
    // The source must survive a mistake like this.
    assert_fails(&["build", path(&file), "-o", path(&file)], 2, &["would replace the source file"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), SUM);
    fs::write(&file, b"fn main() { }\n// \xff\n").unwrap();
    assert_fails(&["check", path(&file)], 2, &["a.crust", "line 2", "UTF-8"]);
}

#[test]
fn missing_c_function() {
    let file = source(
        "missing_c",
        "a.crust",
        "extern \"C\" { fn no_such_function(); }\nfn main() { no_such_function(); }",
    );
    assert_fails(
        &["build", path(&file)],
        1,
        &["error[E0212]", "`no_such_function`", "a.crust:1:17", "1 error"],
    );
}

#[test]
fn a_program_can_be_built_many_times_at_once() {
    let file = source("at_once", "sum.crust", SUM);
    let results = side_by_side(8, |_| crust(["build", path(&file)]));
    for result in results {
        assert_eq!(result.status.code(), Some(0), "{}", text(&result.stderr));
    }
    let folder = file.with_file_name("build").join("debug");
    let files: Vec<_> = fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(files, ["sum.exe"], "nothing else is left there");
    assert_eq!(Command::new(folder.join("sum.exe")).status().unwrap().code(), Some(42));
}

#[test]
fn where_a_program_can_go() {
    let file = source("targets", "sum.crust", SUM);
    let folder = file.parent().unwrap();
    // Windows has a limit of 260 letters for the paths of most programs, and the linker is one of them.
    let long = folder.join("a".repeat(150)).join("b".repeat(150)).join("sum.exe");
    assert_eq!(crust(["build", path(&file), "-o", path(&long)]).status.code(), Some(0));
    assert!(fs::metadata(&long).unwrap().len() > 1_000);
    fs::create_dir_all(folder.join("build/debug/sum.exe")).unwrap();
    assert_fails(&["build", path(&file)], 2, &["sum.exe` is a folder"]);
}

#[test]
fn builds_are_repeatable() {
    let file = source("repeatable", "sum.crust", SUM);
    let build = || {
        assert_eq!(crust(["build", path(&file)]).status.code(), Some(0));
        fs::read(file.with_file_name("build").join("debug/sum.exe")).unwrap()
    };
    let first = build();
    // Long enough for a time in the file to change.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert!(first == build(), "two builds of the same program differ");
}

#[test]
fn dumps() {
    let file = source("dumps", "sum.crust", SUM);
    for (dump, part) in [
        ("ast", "(fn sum_to"),
        ("hir", "fn sum_to"),
        ("mir", "overflows(_2 + _3)"),
        ("mir-graph", "digraph"),
        ("llvm-ir", "define i32 @main()"),
    ] {
        for command in ["check", "build"] {
            let output = crust([command, path(&file), &format!("--dump={dump}")]);
            assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
            assert!(text(&output.stdout).contains(part), "{}", text(&output.stdout));
        }
    }
    let release = crust(["check", path(&file), "--release", "--dump=mir"]);
    assert!(!text(&release.stdout).contains("overflows"));
    assert!(!file.with_file_name("build").exists());

    // The first stages can show a program with errors.
    fs::write(&file, "fn main() { a }").unwrap();
    let broken = crust(["check", path(&file), "--dump=ast"]);
    assert!(text(&broken.stdout).contains("(fn main"));
    assert_fails(&["check", path(&file), "--dump=hir"], 1, &["E0200"]);
}

#[test]
fn explain() {
    let output = crust(["explain", "e0300"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(text(&output.stdout).starts_with("# E0300: "));
    assert_fails(&["explain", "E9999"], 2, &["there is no error `E9999`"]);
}

#[test]
fn wrong_usage() {
    assert_fails(&[], 2, &["Usage: crust"]);
    assert_fails(&["bake"], 2, &["unknown command `bake`"]);
    assert_fails(&["build", "a.crust", "--fast"], 2, &["unknown option `--fast`"]);
    let file = source("usage", "a.crust", "fn main() { }");
    assert_fails(&["build", path(&file), "--cpu", "pentagon"], 2, &["unknown processor `pentagon`"]);
    let help = crust(["--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(text(&help.stdout).contains("Usage: crust"));
}

#[test]
fn run_starts_the_program_it_built() {
    let file = source("bare_name", "a.crust", SUM);
    // Windows has a program with this name, which must not be the one that runs.
    let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
    command.current_dir(file.parent().unwrap()).args(["run", "a.crust", "-o", "whoami.exe"]);
    assert_eq!(command.output().unwrap().status.code(), Some(42));
}

#[test]
fn only_the_first_errors_are_printed() {
    let content =
        format!("fn main() {{ {} }}", (0..3_000).map(|i| format!("unknown_{i}; ")).collect::<String>());
    let file = source("many", "a.crust", &content);
    let stderr = text(&crust(["check", path(&file)]).stderr);
    assert_eq!(stderr.matches("error[E0200]").count(), 100);
    assert!(stderr.ends_with("\n3000 errors, of which the first 100 are shown\n"), "{}", stderr.len());
    assert!(stderr.len() < 100_000);
}

/// C functions that the compiler uses itself may be declared in any way.
#[test]
fn declarations_of_functions_the_compiler_uses() {
    let declarations = "extern \"C\" { fn exit() -> bool; fn _write(a: bool, b: f64); }";
    let file =
        source("own_names", "a.crust", &format!("{declarations} fn main() -> i32 {{ let a = 0; 1 / a }}"));
    for build in ["--release", "--cpu=x86-64"] {
        assert_fails(&["run", path(&file), build], 101, &["division by zero"]);
    }
}
