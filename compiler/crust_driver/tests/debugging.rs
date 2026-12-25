//! Looks at built programs as debuggers do: with the tools of LLVM, and with Visual Studio.
//!
//! `lldb` needs a `python3.dll`, which it gets from the Python that `python` starts. With the variable `CRUST_SKIP_LLDB`
//! set, its test is left out.

mod common;

use std::ffi::OsStr;
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output};

use common::{PROFILES, Profile, crust, folder, option, side_by_side, text};

/// The project in `tests/projects/debugging`.
fn project() -> PathBuf {
    fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/projects/debugging")).unwrap()
}

/// Builds a program, which must work.
fn build(source: &Path, program: &Path, profile: Profile) {
    let output = build_there(source, program, profile);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
}

/// Runs `crust build` with a source file or project and the place of the program.
fn build_there(source: &Path, program: &Path, profile: Profile) -> Output {
    let args = [OsStr::new("build"), source.as_os_str(), OsStr::new("-o"), program.as_os_str()];
    crust(args.into_iter().chain(option(profile)))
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
    build(&project(), &program, Profile::Debug);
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
    // The larger field comes first in memory. The C library has a struct with an `id` too, and the linker writes the
    // types in another order each time, so only the fields of `Circle` count.
    let circle =
        types.split(" | LF_").find(|entry| entry.contains("[name = `radius`")).expect("a list of fields");
    let has_field = |name: &str, offset: u32| {
        let mut lines = circle.lines().filter(|line| line.contains(&format!("[name = `{name}`")));
        lines.any(|line| line.contains(&format!("offset = {offset},")))
    };
    assert!(has_field("radius", 0) && has_field("id", 8), "{circle}");
    // Visual Studio opens these files.
    let path = |file: &str| {
        project().join("src").join(file).to_str().unwrap().trim_start_matches(r"\\?\").to_string()
    };
    assert_contains(&lines, &[&path("main.crust"), &path("shapes.crust")]);
    // Nobody should learn from a program where it was built.
    let bytes = fs::read(&program).unwrap();
    let has = |part: &str| bytes.windows(part.len()).any(|bytes| bytes == part.as_bytes());
    assert!(has("debugging.pdb") && has("src/main.crust:"));
    // The display rules for Visual Studio.
    assert_contains(&dump("-named-streams"), &["program.natvis"]);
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
    let program = |profile: Profile| {
        let program = folder.join(profile.name()).with_extension("exe");
        build(&project(), &program, profile);
        program
    };
    let debug = || {
        let inner = ("shapes.crust", line_of("shapes.crust", "size * steps"));
        let shown =
            lldb(&program(Profile::Debug), &[inner], &["frame variable", "frame variable size", "bt"]);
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
        let shown = lldb(&program(Profile::Release), &[deep], &["frame variable", "bt"]);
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
    build(&project(), &program, Profile::Debug);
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
            "values.[3] = Pair { operator: 7, second: Green",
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
    for profile in PROFILES {
        let [first, second] = ["first", "second"].map(|name| folder.join(name).join("debugging.exe"));
        build(&project(), &first, profile);
        let built = files(&first);
        // Long enough for a time in the files to change.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        build(&project(), &first, profile);
        build(&copy, &second, profile);
        assert!(built[0] == files(&first)[0], "two builds in the same folder differ");
        assert!(built[0] == files(&second)[0], "the folder changes the program");
    }
}

/// Programs that ask Windows for the real path of a file get one that starts with `\\?\`, which debuggers can't read.
#[test]
fn a_real_path_of_a_file() {
    let (_, source, program) = endless("debugging_real_path");
    let real = fs::canonicalize(&source).unwrap();
    assert!(real.to_str().unwrap().starts_with(r"\\?\"));
    build(&real, &program, Profile::Debug);
    let output =
        llvm("llvm-pdbutil").args(["dump", "-files", "-l"]).arg(program.with_extension("pdb")).output();
    let files = text(&output.unwrap().stdout);
    assert_contains(&files, &["endless.crust"]);
    assert!(!files.contains("?"), "{files}");
}

/// What nothing uses isn't in the program. With debug information, the linker must be told to leave it out.
#[test]
fn programs_are_small() {
    let (_, source, program) = endless("debugging_small");
    for profile in PROFILES {
        build(&source, &program, profile);
        let size = files(&program)[0].len();
        assert!(size < 200_000, "{size}");
    }
}

/// Whether a program says which `.pdb` it has. If not, debuggers don't look for one.
fn names_a_pdb(program: &Path) -> bool {
    fs::read(program).unwrap().windows(4).any(|bytes| bytes == b"RSDS")
}

/// Runs `crust run` with a source file and, if one is given, the place of the program.
fn run_there(source: &Path, options: &[&OsStr]) -> Output {
    crust([OsStr::new("run"), source.as_os_str()].into_iter().chain(options.iter().copied()))
}

/// Nobody debugs a program that `crust run` starts, and debug information takes long.
#[test]
fn run_leaves_debug_information_out() {
    let folder = folder("debugging_run");
    let source = folder.join("a.crust");
    for profile in PROFILES {
        fs::write(&source, ENDLESS).unwrap();
        let built = folder.join("build").join(profile.name()).join("a.exe");
        build(&source, &built, profile);
        let before = files(&built);
        // Somebody may be debugging the other one meanwhile.
        let running = Running::start(&built);
        fs::write(&source, CHANGED).unwrap();
        let output = run_there(&source, option(profile).as_slice());
        assert_eq!(output.status.code(), Some(5), "{}", text(&output.stderr));
        assert!(files(&built) == before && names_a_pdb(&built));
        let place = folder.join("build/run").join(profile.name());
        assert_eq!(names(&place), ["a.exe"]);
        assert!(!names_a_pdb(&place.join("a.exe")));
        drop(running);
    }
}

/// With `-o`, the program can take the place of one that has a `.pdb`.
#[test]
fn run_never_changes_a_pdb() {
    let (folder, source, program) = endless("debugging_run_output");
    let run = |program: &Path| {
        let output = run_there(&source, &["-o".as_ref(), program.as_os_str()]);
        (output.status.code(), text(&output.stderr))
    };
    let old = files(&program);
    fs::write(&source, CHANGED).unwrap();
    let running = Running::start(&program);
    let (code, message) = run(&program);
    assert_eq!(code, Some(2));
    assert_contains(&message, &["endless.exe`, it may still be running"]);
    assert!(files(&program) == old);
    drop(running);

    // A debugger that still has the `.pdb` open isn't in the way.
    let busy = in_debugger(&program.with_extension("pdb"));
    assert_eq!(run(&program), (Some(5), String::new()));
    drop(busy);
    assert!(!names_a_pdb(&program) && files(&program)[1] == old[1]);
    fs::write(folder.join("notes.pdb"), "my notes").unwrap();
    assert_eq!(run(&folder.join("notes.exe")), (Some(5), String::new()));
    assert_eq!(fs::read(folder.join("notes.pdb")).unwrap(), b"my notes");
    fs::remove_file(folder.join("notes.pdb")).unwrap();
    fs::remove_file(folder.join("notes.exe")).unwrap();

    // After a build that was stopped, the old `.pdb` gets its place back.
    build(&source, &program, Profile::Debug);
    let info = program.with_extension("pdb");
    let built = files(&program);
    fs::rename(&info, folder.join("endless.pdb.crust-old")).unwrap();
    fs::write(&info, &built[1][..5000]).unwrap();
    fs::write(folder.join("endless.exe.crust-new"), "new").unwrap();
    assert_eq!(run(&program), (Some(5), String::new()));
    assert!(files(&program)[1] == built[1]);
    assert_eq!(names(&folder), ["endless.crust", "endless.exe", "endless.pdb"]);
    build(&source, &program, Profile::Debug);
    assert!(belong_together(&program));
}

/// Whether the `.pdb` was made for this program. Both have the same random number, behind these letters in the program.
fn belong_together(program: &Path) -> bool {
    let [program, info] = files(program);
    let at = program.windows(4).position(|bytes| bytes == b"RSDS").expect("it has a `.pdb`") + 4;
    info.windows(16).any(|bytes| bytes == &program[at..at + 16])
}

/// What is in a folder.
fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name());
    let mut names: Vec<String> = entries.map(|name| name.into_string().unwrap()).collect();
    names.sort();
    names
}

/// A program that runs. It is ended even if the test fails.
struct Running(Child);

impl Running {
    fn start(program: &Path) -> Self {
        Self(Command::new(program).spawn().unwrap())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

const ENDLESS: &str = "fn main() { while true { } }";
const CHANGED: &str = "fn main() -> i32 { let changed = 5; changed }";

/// Opens a file as most debuggers do: others may only read it.
fn in_debugger(path: &Path) -> fs::File {
    const SHARE_READ: u32 = 1;
    fs::OpenOptions::new().read(true).share_mode(SHARE_READ).open(path).unwrap()
}

/// Then no other build is the reason.
#[test]
fn a_place_that_cant_be_locked() {
    let (folder, source, program) = endless("debugging_no_lock");
    fs::create_dir(folder.join("endless.pdb.crust-lock")).unwrap();
    let output = build_there(&source, &program, Profile::Debug);
    assert_eq!(output.status.code(), Some(2));
    let message = text(&output.stderr);
    assert!(message.contains("can't replace") && !message.contains("another build"), "{message}");
}

/// A build that was stopped when it had replaced both files, before it removed the old `.pdb`.
#[test]
fn after_a_build_that_was_almost_done() {
    let (folder, source, program) = endless("debugging_almost_done");
    let old = files(&program);
    fs::write(folder.join("endless.pdb.crust-old"), "from another program").unwrap();
    // The next one fails, and must not take that file for the right one.
    let busy = in_debugger(&program.with_extension("pdb"));
    let output = build_there(&source, &program, Profile::Debug);
    assert_eq!(output.status.code(), Some(2));
    let message = text(&output.stderr);
    assert!(!message.contains("doesn't fit"), "{message}");
    assert_eq!(names(&folder), ["endless.crust", "endless.exe", "endless.pdb"]);
    drop(busy);
    let running = Running::start(&program);
    assert_eq!(build_there(&source, &program, Profile::Debug).status.code(), Some(2));
    assert!(files(&program) == old);
    drop(running);
}

/// Makes a folder with `endless.crust`, `endless.exe` and its `.pdb`.
fn endless(test: &str) -> (PathBuf, PathBuf, PathBuf) {
    let folder = folder(test);
    let (source, program) = (folder.join("endless.crust"), folder.join("endless.exe"));
    fs::write(&source, ENDLESS).unwrap();
    build(&source, &program, Profile::Debug);
    (folder, source, program)
}

/// Changes the source of a program and builds it again while `use_it` keeps something busy. The old program and its
/// `.pdb` must still be there. Returns the message.
fn build_again<T>(test: &str, use_it: impl FnOnce(&Path) -> T) -> String {
    let (folder, source, program) = endless(test);
    let old = files(&program);
    fs::write(&source, CHANGED).unwrap();
    let busy = use_it(&program);
    let output = build_there(&source, &program, Profile::Debug);
    assert_eq!(output.status.code(), Some(2));
    assert!(old == files(&program), "the old files must stay");
    assert_eq!(names(&folder), ["endless.crust", "endless.exe", "endless.pdb"]);
    drop(busy);
    text(&output.stderr)
}

#[test]
fn a_running_program() {
    let message = build_again("debugging_running", Running::start);
    assert_contains(&message, &["endless.exe`, it may still be running"]);
}

#[test]
fn a_running_program_without_a_pdb() {
    let (folder, source, program) = endless("debugging_no_pdb");
    fs::remove_file(program.with_extension("pdb")).unwrap();
    let running = Running::start(&program);
    assert_eq!(build_there(&source, &program, Profile::Debug).status.code(), Some(2));
    assert_eq!(names(&folder), ["endless.crust", "endless.exe"]);
    drop(running);
}

#[test]
fn different_programs_in_one_place_at_once() {
    let (folder, source, program) = endless("debugging_at_once");
    let changed = folder.join("changed.crust");
    fs::write(&changed, CHANGED).unwrap();
    let build_many = |code| {
        let results = side_by_side(8, |index| {
            build_there(if index % 2 == 0 { &source } else { &changed }, &program, PROFILES[index % 3])
        });
        for result in results {
            assert_eq!(result.status.code(), Some(code), "{}", text(&result.stderr));
        }
        assert!(belong_together(&program));
        assert_eq!(names(&folder), ["changed.crust", "endless.crust", "endless.exe", "endless.pdb"]);
    };
    (0..4).for_each(|_| build_many(0));
    // None of them may take the `.pdb` of a program that runs.
    build(&source, &program, Profile::Debug);
    let (old, running) = (files(&program), Running::start(&program));
    (0..4).for_each(|_| build_many(2));
    assert!(files(&program) == old);
    drop(running);
}

/// A build that was stopped while it replaced the files leaves some behind.
#[test]
fn after_a_build_that_was_stopped() {
    let (folder, source, program) = endless("debugging_stopped");
    let info = program.with_extension("pdb");
    let old = files(&program);
    for is_running in [true, false] {
        // The new `.pdb` was in its place already, the new program wasn't.
        fs::rename(&info, folder.join("endless.pdb.crust-old")).unwrap();
        fs::write(&info, &old[1][..5000]).unwrap();
        fs::write(folder.join("endless.exe.crust-new"), "new").unwrap();
        let running = is_running.then(|| Running::start(&program));
        let output = build_there(&source, &program, Profile::Debug);
        assert_eq!(output.status.code(), Some(if is_running { 2 } else { 0 }), "{}", text(&output.stderr));
        assert!(files(&program)[0] == old[0] && belong_together(&program));
        assert_eq!(names(&folder), ["endless.crust", "endless.exe", "endless.pdb"]);
        drop(running);
    }
}

#[test]
fn a_pdb_in_use() {
    let message = build_again("debugging_in_use", |program| in_debugger(&program.with_extension("pdb")));
    assert_contains(&message, &["endless.pdb`, a debugger may still be using it"]);
}
