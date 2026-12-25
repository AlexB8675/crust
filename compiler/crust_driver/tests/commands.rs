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

/// The folder of a library with this source.
fn crust_library(test: &str, text: &str) -> PathBuf {
    let folder = folder(test);
    fs::create_dir(folder.join("src")).unwrap();
    fs::write(folder.join("crust.toml"), "name = \"library\"").unwrap();
    fs::write(folder.join("src/lib.crust"), text).unwrap();
    folder
}

#[test]
fn wrong_main() {
    let file = source("wrong_main", "a.crust", "fn main(a: i32) { }");
    assert_fails(&["build", path(&file)], 1, &["error[E0206]", "a.crust:1:4", "1 error"]);
    assert_fails(&["check", path(&file)], 1, &["error[E0206]", "a.crust:1:4", "1 error"]);
    fs::write(&file, "fn main() -> bool { true }").unwrap();
    assert_fails(&["check", path(&file)], 1, &["error[E0206]", "1 error"]);
    // Its type is the only mistake.
    fs::write(&file, "fn main() -> Bol { }").unwrap();
    assert_fails(&["check", path(&file)], 1, &["error[E0202]", "1 error"]);
    let library = crust_library("wrong_main_library", "pub fn main(a: i32) { }");
    assert_eq!(crust(["check", path(&library)]).status.code(), Some(0));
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
    for (option, profile) in [("--release", "release"), ("--dev", "dev"), ("--cpu=x86-64", "debug")] {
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
    assert_eq!(files, ["sum.exe", "sum.pdb"], "nothing else is left there");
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
fn a_program_only_replaces_programs() {
    let file = source("program_targets", "sum.crust", SUM);
    let beside = |name: &str| file.with_file_name(name);
    for name in ["notes.txt", "other.crust"] {
        fs::write(beside(name), "my notes").unwrap();
        let want = format!("{name}`, which is something else");
        assert_fails(&["build", path(&file), "-o", path(&beside(name))], 2, &["would replace `", &want]);
        assert_eq!(fs::read_to_string(beside(name)).unwrap(), "my notes");
    }
    // What some tools make first to get a free name.
    fs::write(beside("empty.tmp"), "").unwrap();
    for name in ["empty.tmp", "empty.tmp", "sum.bin", "sum.bin"] {
        let output = crust(["build", path(&file), "-o", path(&beside(name))]);
        assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    }
}

/// A build that is stopped can't remove its temporary files, so the next one does it.
#[test]
fn temporary_files_dont_stay() {
    let file = source("temporary_files", "sum.crust", SUM);
    let temporary = file.with_file_name("temporary");
    let builds = temporary.join("crust-builds");
    for name in ["1-0", "1-1", "2-0", "notes"] {
        fs::create_dir_all(builds.join(name).join("linked")).unwrap();
        fs::write(builds.join(name).join("program.obj"), "object").unwrap();
    }
    let start = |file: &std::path::Path| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
        command.args(["build", path(file)]).env("TMP", &temporary).env("TEMP", &temporary);
        command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap()
    };
    let names = || {
        let entries = fs::read_dir(&builds).unwrap().map(|entry| entry.unwrap().file_name());
        let mut names: Vec<_> = entries.map(|name| name.into_string().unwrap()).collect();
        names.sort();
        names
    };
    // Another build has this one, as long as the file is open. After a power failure, the file can still be there.
    let lock =
        std::os::windows::fs::OpenOptionsExt::share_mode(fs::File::options().write(true).create(true), 0)
            .open(builds.join("1-1.lock"))
            .unwrap();
    fs::write(builds.join("2-0.lock"), "").unwrap();
    assert_eq!(start(&file).wait().unwrap().code(), Some(0));
    assert_eq!(names(), ["1-1", "1-1.lock", "notes"]);
    drop(lock);

    // One that is stopped while it runs. It has enough to do.
    let many: String =
        (0..5_000).map(|i| format!("fn f{i}(a: i32) -> i32 {{ a * {i} + f{}(a) }}\n", i / 2)).collect();
    let long = file.with_file_name("long.crust");
    fs::write(&long, many + "fn main() -> i32 { f4999(1) }").unwrap();
    let mut build = start(&long);
    let its_folder = format!("{}-0", build.id());
    while !names().contains(&its_folder) && build.try_wait().unwrap().is_none() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    build.kill().unwrap();
    build.wait().unwrap();
    assert_eq!(names(), [&its_folder[..], "notes"]);
    assert_eq!(start(&file).wait().unwrap().code(), Some(0));
    assert_eq!(names(), ["notes"]);
}

/// These variables have options for the linker, which would change what is built.
#[test]
fn variables_of_the_linker() {
    let file = source("linker_variables", "sum.crust", SUM);
    let program = file.with_file_name("sum.exe");
    let build = |options: &[(&str, &str)]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
        command.args(["build", path(&file), "-o", path(&program)]).envs(options.iter().copied());
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{options:?}: {}", text(&output.stderr));
        fs::read(&program).unwrap()
    };
    let usual = build(&[]);
    let changed =
        build(&[("LINK", "/debug:none"), ("_LINK_", "/debug:none /pdbaltpath:C:/secret.pdb /stack:5000000")]);
    assert!(changed == usual);
}

#[test]
fn where_debug_information_can_go() {
    let file = source("pdb_targets", "sum.crust", SUM);
    let beside = |name: &str| file.with_file_name(name);
    // It would be the same file as the program.
    for name in ["sum.pdb", "sum.PDB"] {
        assert_fails(&["build", path(&file), "-o", path(&beside(name))], 2, &[name, "debug information"]);
        assert!(!beside(name).exists());
    }
    fs::create_dir(beside("folder.pdb")).unwrap();
    assert_fails(
        &["build", path(&file), "-o", path(&beside("folder.exe"))],
        2,
        &["can't write the debug information", "folder.pdb` is a folder"],
    );
    assert!(beside("folder.pdb").is_dir() && !beside("folder.exe").exists());
    // Dots and spaces at the end don't count for Windows.
    for name in ["dots.pdb.", "dots.pdb. ."] {
        assert_fails(
            &["build", path(&file), "-o", path(&beside(name))],
            2,
            &["dots.pdb`", "debug information"],
        );
    }
    assert_eq!(crust(["build", path(&file), "-o", path(&beside("dots. "))]).status.code(), Some(0));
    assert!(beside("dots.exe").exists() && beside("dots.pdb").exists());
    // Something else with that ending.
    fs::write(beside("notes.pdb"), "my notes").unwrap();
    assert_fails(
        &["build", path(&file), "-o", path(&beside("notes.exe"))],
        2,
        &["the debug information would replace `", "notes.pdb`, which is something else"],
    );
    assert_eq!(fs::read_to_string(beside("notes.pdb")).unwrap(), "my notes");
    // A source file can have any name.
    fs::write(beside("source.pdb"), SUM).unwrap();
    assert_fails(
        &["build", path(&beside("source.pdb")), "-o", path(&beside("source.exe"))],
        2,
        &["source.pdb` would replace the source file"],
    );
    assert_eq!(fs::read_to_string(beside("source.pdb")).unwrap(), SUM);
}

#[test]
fn dumps() {
    let file = source("dumps", "sum.crust", SUM);
    for (dump, part) in [
        ("ast", "(fn sum_to"),
        ("hir", "fn sum_to"),
        ("mir", "overflows(_2 + _3)"),
        ("mir-graph", "digraph"),
        ("llvm-ir", "define noundef i32 @main()"),
    ] {
        for command in ["check", "build"] {
            let output = crust([command, path(&file), &format!("--dump={dump}")]);
            assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
            assert!(text(&output.stdout).contains(part), "{}", text(&output.stdout));
        }
    }
    for (option, has_checks) in [("--dev", true), ("--release", false)] {
        let mir = crust(["check", path(&file), option, "--dump=mir"]);
        assert_eq!(text(&mir.stdout).contains("overflows"), has_checks);
    }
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
    let file = source("own_names", "a.crust", &format!("{declarations} fn main() {{ panic!(\"no\"); }}"));
    for build in ["--release", "--dev", "--cpu=x86-64"] {
        assert_fails(&["run", path(&file), build], 101, &["a.crust:1:", ": no"]);
    }
}
