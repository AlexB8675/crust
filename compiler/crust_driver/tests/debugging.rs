//! Looks at built programs as debuggers do: with the tools of LLVM, and with Visual Studio.
//!
//! `lldb` needs a `python3.dll`, which it gets from the Python that `python` starts. With the variable `CRUST_SKIP_LLDB`
//! set, its test is left out.

mod common;

use std::ffi::OsStr;
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{crust, folder, text};

/// The project in `tests/projects/debugging`.
fn project() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/projects/debugging")).unwrap()
}

/// Builds a program, which must work.
fn build(source: &Path, program: &Path, release: bool) {
    let args = [OsStr::new("build"), source.as_os_str(), OsStr::new("-o"), program.as_os_str()];
    let output = crust(args.into_iter().chain(release.then_some(OsStr::new("--release"))));
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

/// One of LLVM's programs, which are where `crust_codegen/build.rs` finds its library.
fn llvm(tool: &str) -> Command {
    match std::env::var_os("CRUST_LLVM_DIR") {
        Some(folder) => Command::new(Path::new(&folder).join("bin").join(tool)),
        None => Command::new(tool),
    }
}

/// The line in a file of the project that has this text, counted from 1.
fn line_of(file: &str, part: &str) -> usize {
    let source = fs::read_to_string(project().join("src").join(file)).unwrap();
    1 + source.lines().position(|line| line.contains(part)).unwrap_or_else(|| panic!("no `{part}` in {file}"))
}

#[track_caller]
fn assert_contains(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "`{part}` is missing in:\n{text}");
    }
}

#[test]
fn the_pdb_describes_the_program() {
    let program = folder("debugging_pdb").join("debugging.exe");
    build(&project(), &program, false);
    let dump = |what: &str| {
        let output = llvm("llvm-pdbutil").args(["dump", what]).arg(program.with_extension("pdb")).output();
        text(&output.expect("`llvm-pdbutil` starts").stdout)
    };
    let (symbols, types, lines) = (dump("-symbols"), dump("-types"), dump("-l"));
    assert_contains(
        &symbols,
        &["S_GPROC32 [size = 44] `main`", "`shapes::Circle::area`", "`CALLS`", "`LIMITS`"],
    );
    assert_contains(&types, &["`shapes::Circle`", "`const_slice<shapes::Circle>`", "`shapes::Shape::Round`"]);
    // The larger field comes first in memory.
    let field = |name: &str| {
        let line = types.lines().find(|line| line.contains(&format!("LF_MEMBER [name = `{name}`")));
        line.unwrap_or_else(|| panic!("no field {name}")).split("offset = ").nth(1).unwrap().to_string()
    };
    assert!(field("radius").starts_with('0') && field("id").starts_with('8'), "{}", field("id"));
    // Visual Studio opens these files.
    let path = |file: &str| {
        project().join("src").join(file).to_str().unwrap().trim_start_matches(r"\\?\").to_string()
    };
    assert_contains(&lines, &[&path("main.crust"), &path("shapes.crust")]);
    // Nobody should learn from a program where it was built.
    let bytes = fs::read(&program).unwrap();
    let has = |part: &str| bytes.windows(part.len()).any(|bytes| bytes == part.as_bytes());
    assert!(has("debugging.pdb") && has("src/main.crust:"));
    assert!(!has(r"\debugging.pdb") && !has(r"src\main.crust"));
}

/// Stops a program at some lines of its sources, runs the commands at each stop, and returns what `lldb` prints.
fn lldb(program: &Path, stops: &[(&str, usize)], commands: &[&str]) -> String {
    let python = Command::new("python").args(["-c", "import sys; print(sys.base_prefix)"]).output();
    let python = python.map(|output| text(&output.stdout).trim().to_string()).unwrap_or_default();
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = std::env::join_paths(std::env::split_paths(&path).chain([python.into()])).unwrap();
    let mut lldb = llvm("lldb");
    lldb.arg("--batch").env("PATH", path);
    for (file, line) in stops {
        lldb.args(["-o", &format!("breakpoint set -f {file} -l {line}")]);
    }
    lldb.args(["-o", "run"]);
    for index in 0..stops.len() {
        lldb.args(commands.iter().flat_map(|command| ["-o", command]));
        lldb.args(["-o", if index + 1 < stops.len() { "continue" } else { "kill" }]);
    }
    let output = lldb.arg(program).output().expect("`lldb` starts");
    let shown = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(shown.contains("stop reason = breakpoint"), "`lldb` didn't stop:\n{shown}\n{errors}");
    shown
}

#[test]
fn lldb_stops_and_shows_variables() {
    if std::env::var_os("CRUST_SKIP_LLDB").is_some() {
        return;
    }
    let folder = folder("debugging_lldb");
    let program = |release| {
        let program = folder.join(if release { "release.exe" } else { "debug.exe" });
        build(&project(), &program, release);
        program
    };
    let debug = || {
        let inner = ("shapes.crust", line_of("shapes.crust", "size * steps"));
        let shown = lldb(&program(false), &[inner], &["frame variable", "frame variable size", "bt"]);
        assert_contains(
            &shown,
            &[
                "(const shapes::Circle *) self = 0x",
                "(double) size = 1.5\n(shapes::Circle) copy = (radius = 1.5, id = 2)\n(int) steps = 3\n",
                "(double) size = 2.25\n(double) steps = 3\n",
                // The inner one of two variables with the same name.
                "(lldb) frame variable size\n(double) size = 2.25\n",
                "shapes::Circle::area(self=0x",
                &format!(") at shapes.crust:{}\n", inner.1),
                &format!("main at main.crust:{}\n", line_of("main.crust", ".area();")),
            ],
        );
    };
    let release = || {
        let deep = ("main.crust", line_of("main.crust", "let before"));
        let shown = lldb(&program(true), &[deep], &["frame variable", "bt"]);
        let main = format!("main at main.crust:{}\n", line_of("main.crust", "fibonacci(10)"));
        assert_contains(&shown, &["(int) n = ", &format!(") at main.crust:{}\n", deep.1), &main]);
    };
    std::thread::scope(|scope| [scope.spawn(debug), scope.spawn(release)].map(|test| test.join().unwrap()));
}

/// Takes about 20 seconds. Only the Visual Studio that it starts is closed again.
#[test]
#[ignore = "needs Visual Studio"]
fn visual_studio_shows_values() {
    let program = folder("debugging_studio").join("debugging.exe");
    build(&project(), &program, false);
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/visual_studio.ps1");
    let sources = project().join("src");
    let sources = sources.to_str().unwrap().trim_start_matches(r"\\?\");
    let stops =
        [("shapes.crust", "size * steps"), ("main.crust", "count + LIMITS"), ("main.crust", "let result")];
    let stops = stops.map(|(file, part)| format!(r"{sources}\{file}:{}", line_of(file, part))).join(",");
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .arg("-Exe")
        .arg(&program)
        .args(["-Stops", &stops])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    assert!(output.status.success(), "{shown}\n{}", String::from_utf8_lossy(&output.stderr));
    let stops: Vec<&str> = shown.split("stop ").collect();
    // Stepping into the program leads to `main`.
    assert!(stops[1].starts_with("main"), "{shown}");
    assert_contains(
        stops[2],
        &["shapes::Circle::area", "size: double = 2.25", "steps: int = 3\n", "self.id = 2\n"],
    );
    assert_contains(
        stops[3],
        &[
            "show",
            "values: const_slice<Value> = 4 elements\n",
            "values.[0] = Null\n",
            "values.[1] = Number(4.25",
            "values.[2] = Text(\"héllo\")\n",
            "values.[3] = Pair { first: 7, second: Green",
            "name: str = \"name\"\n",
            "shape: shapes::Shape = Round({id=3 radius=2.5",
            "small._0 = -5",
            "color: Color = Blue",
            "U'é'\n",
        ],
    );
    assert_contains(
        stops[4],
        &[
            "list: const_slice<shapes::Circle> = 3 elements\n",
            "found: Found = Some(0x",
            "nothing: Found = None\n",
        ],
    );
}

/// The files of a program: itself and its `.pdb`.
fn files(program: &Path) -> [Vec<u8>; 2] {
    [program.into(), program.with_extension("pdb")].map(|path| fs::read(path).unwrap())
}

#[test]
fn builds_are_repeatable() {
    // The second project is a copy in another folder.
    let folder = folder("debugging_repeatable");
    let copy = folder.join("a copy");
    fs::create_dir_all(copy.join("src")).unwrap();
    for file in ["crust.toml", "src/main.crust", "src/shapes.crust"] {
        fs::copy(project().join(file), copy.join(file)).unwrap();
    }
    for release in [false, true] {
        let [first, second] = ["first", "second"].map(|name| folder.join(name).join("debugging.exe"));
        build(&project(), &first, release);
        let built = files(&first);
        // Long enough for a time in the files to change.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        build(&project(), &first, release);
        build(&copy, &second, release);
        assert!(built[0] == files(&first)[0], "two builds in the same folder differ");
        assert!(built[0] == files(&second)[0], "the folder changes the program");
    }
}

/// Builds a program that runs until it is stopped, changes its source, and builds it again while `use_it` keeps
/// something busy. The old program and its `.pdb` must still be there. Returns the message.
fn build_again<T>(test: &str, use_it: impl FnOnce(&Path) -> T) -> String {
    let folder = folder(test);
    let (source, program) = (folder.join("endless.crust"), folder.join("endless.exe"));
    fs::write(&source, "fn main() { while true { } }").unwrap();
    build(&source, &program, false);
    let old = files(&program);
    fs::write(&source, "fn main() -> i32 { let changed = 5; changed }").unwrap();
    let busy = use_it(&program);
    let output =
        crust(["build".as_ref(), source.as_os_str()].into_iter().chain(["-o".as_ref(), program.as_os_str()]));
    assert_eq!(output.status.code(), Some(2));
    assert!(old == files(&program), "the old files must stay");
    let left = fs::read_dir(&folder).unwrap().count();
    assert_eq!(left, 3, "nothing else is left there");
    drop(busy);
    text(&output.stderr)
}

#[test]
fn a_running_program() {
    /// Ends it even if the test fails.
    struct Running(std::process::Child);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
        }
    }
    let message = build_again("debugging_running", |program| Running(Command::new(program).spawn().unwrap()));
    assert_contains(&message, &["endless.exe`, it may still be running"]);
}

#[test]
fn a_pdb_in_use() {
    let message = build_again("debugging_in_use", |program| {
        // Others may only read it, as with most debuggers.
        const SHARE_READ: u32 = 1;
        fs::OpenOptions::new().read(true).share_mode(SHARE_READ).open(program.with_extension("pdb")).unwrap()
    });
    assert_contains(&message, &["endless.pdb`, a debugger may still be using it"]);
}
