//! What the tests of the `crust` command share. Each file of tests uses only a part of it.

#![allow(dead_code)]

pub mod data;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

pub use crust_codegen::Profile;

pub const PROFILES: [Profile; 3] = [Profile::Debug, Profile::Dev, Profile::Release];

/// The option of `crust` that chooses a profile. Debug builds need none.
pub fn option(profile: Profile) -> Option<&'static OsStr> {
    match profile {
        Profile::Debug => None,
        Profile::Dev => Some("--dev".as_ref()),
        Profile::Release => Some("--release".as_ref()),
    }
}

/// Runs `crust` and waits for it.
pub fn crust<A: AsRef<OsStr>>(args: impl IntoIterator<Item = A>) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crust")).args(args).output().expect("`crust` starts")
}

/// Builds a program with debug information and starts it, which must do the same as `crust run`. If it can't be built,
/// this returns what the compiler says.
pub fn build_and_start(source: &Path, program: &Path, profile: Profile) -> Output {
    let args = ["build".as_ref(), source.as_os_str(), "-o".as_ref(), program.as_os_str()];
    let built = crust(args.into_iter().chain(option(profile)));
    if built.status.success() { Command::new(program).output().expect("the program starts") } else { built }
}

/// Where the tests write their files. `cargo test` and `cargo test --release` can run at the same time.
pub fn output_folder() -> PathBuf {
    let folder = if cfg!(debug_assertions) { "debug" } else { "release" };
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder)
}

/// An empty folder for one test.
pub fn folder(name: &str) -> PathBuf {
    let folder = output_folder().join(name);
    if folder.exists() {
        fs::remove_dir_all(&folder).unwrap();
    }
    fs::create_dir_all(&folder).unwrap();
    folder
}

/// The sources in one of the folders in `tests/`, in order.
pub fn sources(folder: &str) -> Vec<PathBuf> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests").join(folder);
    let files = fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path());
    let mut sources: Vec<_> = files.filter(|path| path.extension() == Some(OsStr::new("crust"))).collect();
    sources.sort();
    assert!(!sources.is_empty());
    sources
}

/// Writes the files that a text consists of to a new folder. Each starts after a line with its path, such as
/// `// src/shapes.crust` or `// crust.toml`. Without such lines, the text is a single file. If there is only the
/// `crust.toml` missing, it is added.
///
/// Returns what `crust` needs to build them: the folder or the file.
pub fn write_files(folder: &Path, text: &str) -> PathBuf {
    let is_start = |line: &str| {
        line.starts_with("// ") && [".crust", "crust.toml"].iter().any(|end| line.trim_end().ends_with(end))
    };
    let mut files: Vec<(&str, String)> = Vec::new();
    for line in text.split_inclusive('\n') {
        match files.last_mut() {
            _ if is_start(line) => files.push((line[3..].trim_end(), String::new())),
            Some((_, text)) => *text += line,
            None => files.push(("", line.into())),
        }
    }
    let is_single = matches!(files[..], [("", _)]);
    if files.iter().any(|(path, _)| path.starts_with("src/"))
        && !files.iter().any(|(path, _)| *path == "crust.toml")
    {
        files.push(("crust.toml", "name = \"example\"\n".into()));
    }
    for (path, text) in files {
        let path = folder.join(if is_single { "example.crust" } else { path });
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    if is_single { folder.join("example.crust") } else { folder.into() }
}

/// Makes a link to a folder. Unlike other links, a junction needs no special rights.
pub fn junction(from: &Path, to: &Path) {
    let [from, to] = [from, to].map(|path| path.to_str().unwrap().replace('/', "\\"));
    let made = Command::new("cmd").args(["/c", "mklink", "/J", &from, &to]).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap().replace("\r\n", "\n")
}

/// The SplitMix64 generator: the same seed always gives the same numbers.
pub struct Random(pub u64);

impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    pub fn pick<'a>(&mut self, choices: &[&'a str]) -> &'a str {
        choices[self.below(choices.len())]
    }
}

/// A program where a few words and symbols are exchanged for others from the same program. It often has no syntax
/// errors, but everything else can be wrong with it.
pub fn mixed_up(random: &mut Random, text: &str) -> String {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut pieces: Vec<&str> = Vec::new();
    let mut start = 0;
    for (at, c) in text.char_indices().skip(1) {
        let before = text[..at].chars().next_back().unwrap();
        if !(is_name(before) && is_name(c)) {
            pieces.push(&text[start..at]);
            start = at;
        }
    }
    pieces.push(&text[start..]);
    let places: Vec<_> = (0..pieces.len()).filter(|at| !pieces[*at].trim().is_empty()).collect();
    for _ in 0..1 + random.below(3) {
        let [to, from] = [0, 1].map(|_| places[random.below(places.len())]);
        // A name takes the place of a name, and a symbol that of a symbol.
        if pieces[to].starts_with(is_name) == pieces[from].starts_with(is_name) {
            pieces[to] = pieces[from];
        }
    }
    pieces.concat()
}

/// Runs `work` for each number below `count`, several at a time.
pub fn side_by_side<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(8));
    let mut results: Vec<(usize, T)> = std::thread::scope(|scope| {
        let run = || {
            std::iter::from_fn(|| Some(next.fetch_add(1, Ordering::Relaxed)).filter(|index| *index < count))
                .map(|index| (index, work(index)))
                .collect::<Vec<_>>()
        };
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(run)).collect();
        running.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
    });
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

/// Builds a program. Each profile gets its own copy of the source, so that all can be built at the same time.
pub fn build(folder: &Path, name: &str, source: &str, profile: Profile) -> PathBuf {
    let file = |extension| folder.join(format!("{name}-{}.{extension}", profile.name()));
    let (path, exe) = (file("crust"), file("exe"));
    fs::write(&path, source).unwrap();
    let args = ["build".as_ref(), path.as_os_str(), "-o".as_ref(), exe.as_os_str()];
    let built = crust(args.into_iter().chain(option(profile)));
    // If LLVM crashes, there is no message.
    assert!(built.status.success(), "{}, {}: {}", path.display(), built.status, text(&built.stderr));
    exe
}

/// Compiles the same program in both languages and runs it, in Crust once for each profile.
/// Neither text has a `main` or the function `put`, which prints a character: they start with `run`.
/// Returns how the results differ.
pub fn compare_with_rust(
    folder: &Path,
    name: &str,
    in_crust: &str,
    in_rust: &str,
    profiles: &[Profile],
) -> Vec<String> {
    let declaration = "extern \"C\" { fn putchar(c: i32) -> i32; }";
    let in_crust =
        format!("{declaration}\nfn put(c: i32) {{ putchar(c); }}\n{in_crust}fn main() {{ run(); }}\n");
    let in_rust = format!(
        "{declaration}\nfn put(c: i32) {{ unsafe {{ putchar(c); }} }}\n{in_rust}#[allow(unused_unsafe)]\n\
         fn main() {{ unsafe {{ run(); }} }}\n"
    );
    // Calculations that overflow end a program with checks, and wrap in one without.
    let wanted = |has_checks: bool| {
        let checks = if has_checks { "overflow-checks=on" } else { "overflow-checks=off" };
        let (path, exe) =
            (folder.join(format!("{name}.rs")), folder.join(format!("{name}-rust-{has_checks}.exe")));
        fs::write(&path, &in_rust).unwrap();
        let mut rustc = Command::new("rustc");
        rustc.args(["--edition=2021", "--cap-lints=allow", "-C", checks, "-o"]).args([&exe, &path]);
        let built = rustc.output().expect("`rustc` starts");
        assert!(built.status.success(), "{name}, Rust: {}", text(&built.stderr));
        Command::new(&exe).output().unwrap()
    };
    let compare = |profile: Profile, wanted: &Output| {
        let exe = build(folder, name, &in_crust, profile);
        let found = Command::new(&exe).output().unwrap();
        if found.status.code() == wanted.status.code() && found.stdout == wanted.stdout {
            return None;
        }
        let (wanted_out, found_out) = (text(&wanted.stdout), text(&found.stdout));
        let line = wanted_out.lines().zip(found_out.lines()).position(|(a, b)| a != b);
        Some(format!(
            "{name}, {profile:?}: Rust {:?}, Crust {:?}, first different line {line:?}\n{}{}",
            wanted.status.code(),
            found.status.code(),
            text(&wanted.stderr),
            text(&found.stderr),
        ))
    };
    let mut problems = Vec::new();
    for has_checks in [true, false] {
        let same: Vec<_> = profiles.iter().filter(|profile| profile.has_checks() == has_checks).collect();
        if !same.is_empty() {
            let wanted = wanted(has_checks);
            problems.extend(same.into_iter().filter_map(|profile| compare(*profile, &wanted)));
        }
    }
    problems
}
