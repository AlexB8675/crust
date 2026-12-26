//! Feeds the compiler thousands of strange programs. It may report errors, but it must never crash.
//!
//! Every program comes from a number, the seed. A failure prints both.

mod common;

use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crust_driver::{BuildError, BuildRequest, Dump, Project, Session, dump, open};
use crust_syntax::with_deep_stack;

use common::{PROFILES, Profile, Random, data, folder, mixed_up, side_by_side, sources};

const TOKENS: &[&str] = &[
    "fn", "pub", "extern", "\"C\"", "let", "mut", "if", "else", "while", "break", "continue", "return",
    "true", "false", "as", "i32", "u8", "f64", "bool", "main", "a", "b", "0", "1", "300", "1.5", "2u8", "0x",
    "(", ")", "{", "}", "[", "]", ",", ";", ":", "->", "=", "+=", "<<=", "+", "-", "*", "/", "%", "&", "|",
    "^", "!", "~", "<<", ">>", "==", "!=", "<", "<=", "&&", "||", "\"", "/*", "*/", "//", "$", "ö", "\n",
    ".", "#", "struct", "enum", "impl", "match", "static", "const", "restrict", "self", "Self", "*self",
    "*const", "let", "::", "=>", "..", "..=", "_", "'a'", "'", "str", "&a", "*a", "[a]", "a[1..]", "[0; 2]",
    "usize",
];

fn random_text(random: &mut Random) -> String {
    let length = random.below(200);
    let bytes: Vec<u8> = (0..length).map(|_| random.next() as u8).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn random_tokens(random: &mut Random) -> String {
    let length = random.below(100);
    (0..length).map(|_| random.pick(TOKENS).to_string() + random.pick(&["", " ", " "])).collect()
}

/// A correct program with a few pieces removed, added or cut off.
fn broken_sample(random: &mut Random, samples: &[String]) -> String {
    let mut text = samples[random.below(samples.len())].clone();
    for _ in 0..=random.below(5) {
        let from = text.floor_char_boundary(random.below(text.len() + 1));
        let to = text.floor_char_boundary(from + random.below(12)).max(from);
        match random.below(8) {
            0 => text.truncate(from),
            1..=3 => text.replace_range(from..to, ""),
            4 => {
                let copy = text[from..to].to_string();
                text.insert_str(from, &copy);
            }
            _ => text.insert_str(from, random.pick(TOKENS)),
        }
    }
    text
}

/// Writes programs that are nearly always correct, so that they reach the later stages.
struct Writer<'a> {
    random: &'a mut Random,
    int: &'static str,
}

impl Writer<'_> {
    fn program(random: &mut Random) -> String {
        let ints = ["i32", "i8", "u8", "i64", "u32", "u64", "i16", "usize"];
        let int = ints[random.below(ints.len())];
        let mut writer = Writer { random, int };
        let (value, body, last) = (writer.int(3), writer.statements(3), writer.int(3));
        format!(
            "fn f(n: {int}, q: bool) -> {int} {{
                let mut a = n; let mut b = n; let mut p = q; let late = n; let mut x = 2.5;
                {value}
            }}
            fn main() -> i32 {{
                let mut a: {int} = 1; let mut b: {int} = 2; let mut p = true; let n: {int} = 3; let q = false;
                let late: {int}; let mut x = 1.5;
                {body} ({last}) as i32
            }}"
        )
    }

    fn int(&mut self, depth: usize) -> String {
        let int = self.int;
        if depth == 0 {
            return self.random.pick(&["a", "b", "n", "0", "1", "7", "100", "late"]).into();
        }
        let next = depth - 1;
        match self.random.below(10) {
            0..=3 => {
                let op = self.random.pick(&["+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>"]);
                format!("({} {op} {})", self.int(next), self.int(next))
            }
            4 => format!("if {} {{ {} }} else {{ {} }}", self.bool(next), self.int(next), self.int(next)),
            5 => format!("{{ {} {} }}", self.statements(next), self.int(next)),
            6 => format!("f({}, {})", self.int(next), self.bool(next)),
            7 => format!(
                "(({}) as {} as {int})",
                self.int(next),
                self.random.pick(&["u8", "i64", "f32", "f64"])
            ),
            8 => format!("!{}", self.int(0)),
            _ => self.int(0),
        }
    }

    fn bool(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.random.pick(&["p", "q", "true", "false", "x < 2.0"]).into();
        }
        let next = depth - 1;
        match self.random.below(6) {
            0 | 1 => {
                let op = self.random.pick(&["<", "<=", "==", "!=", ">", ">="]);
                format!("({} {op} {})", self.int(next), self.int(next))
            }
            2 => format!("({} && {})", self.bool(next), self.bool(next)),
            3 => format!("({} || {})", self.bool(next), self.bool(next)),
            4 => format!("!({})", self.bool(next)),
            _ => format!("({{ {} {} }})", self.statements(next), self.bool(next)),
        }
    }

    fn statements(&mut self, depth: usize) -> String {
        let count = self.random.below(4);
        (0..count).map(|_| self.statement(depth) + " ").collect()
    }

    fn statement(&mut self, depth: usize) -> String {
        let next = depth.saturating_sub(1);
        match self.random.below(if depth == 0 { 5 } else { 9 }) {
            0 => format!("a = {};", self.int(next)),
            1 => {
                let op = self.random.pick(&["+=", "-=", "*=", "/=", "%=", "<<=", ">>=", "^="]);
                format!("b {op} {};", self.int(next))
            }
            2 => format!("p = {};", self.bool(next)),
            3 => format!("x = x * 0.5 + ({}) as f64;", self.int(0)),
            4 => format!("let {} = {};", self.random.pick(&["n", "mut a", "c"]), self.int(next)),
            5 => format!("while {} {{ {} }}", self.bool(next), self.loop_body(next)),
            6 => format!("if {} {{ {} }}", self.bool(next), self.statements(next)),
            7 => format!("{};", self.int(next)),
            _ => format!("if {} {{ late = 1; }} else {{ late = 2; }}", self.bool(next)),
        }
    }

    fn loop_body(&mut self, depth: usize) -> String {
        let end =
            self.random.pick(&["", "break;", "continue;", "if p { break; }", "if q { continue; } a = 1;"]);
        self.statements(depth) + end
    }
}

/// Runs every stage on a program. Returns whether it has no errors.
fn compile(source: &str, profile: Profile) -> bool {
    let mut session = Session::default();
    let file = session.sources.add("random.crust".into(), source.into());
    let project = Project::single_file(file, &session.sources);
    compile_project(session, &project, profile).unwrap()
}

/// The same for a project. The error is a problem outside of the program.
fn compile_project(mut session: Session, project: &Project, profile: Profile) -> Result<bool, String> {
    let request = BuildRequest {
        profile,
        cpu: "x86-64-v3".into(),
        ignore_restrict: false,
        debug_info: true,
        output: None,
    };
    let result = dump(&mut session, project, &request, Dump::LlvmIr);
    let has_errors = session.diagnostics.has_errors();
    let messages = session.take_messages();
    match result {
        Ok(_) => assert!(!has_errors, "{messages}"),
        Err(BuildError::Program) => assert!(has_errors, "it failed without an error"),
        Err(BuildError::Tool(problem)) => return Err(problem),
    }
    Ok(!has_errors)
}

/// Compiles `count` programs on all processors, and returns how many of them have no errors.
fn compile_many(count: u64, profile: Profile, generate: impl Fn(&mut Random, u64) -> String + Sync) -> usize {
    count_many(count, |seed| {
        let source = generate(&mut Random(seed), seed);
        let result = catch_unwind(AssertUnwindSafe(|| compile(&source, profile)));
        result.unwrap_or_else(|_| panic!("seed {seed} crashed the compiler:\n{source}"))
    })
}

/// For how many of the numbers below `count` the test is true, which runs on all processors.
fn count_many(count: u64, test: impl Fn(u64) -> bool + Sync) -> usize {
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get() as u64);
    let work = |thread| (thread..count).step_by(threads as usize).filter(|&number| test(number)).count();
    std::thread::scope(|scope| {
        let work = &work;
        let running: Vec<_> =
            (0..threads).map(|thread| scope.spawn(move || with_deep_stack(|| work(thread)))).collect();
        running.into_iter().map(|thread| thread.join().unwrap()).sum()
    })
}

#[test]
fn random_input_never_panics() {
    let samples: Vec<_> = sources("run").iter().map(|path| std::fs::read_to_string(path).unwrap()).collect();
    compile_many(20_000, Profile::Debug, |random, seed| match seed % 4 {
        0 => random_text(random),
        1 => random_tokens(random),
        2 => broken_sample(random, &samples),
        _ => {
            let sample = random.below(samples.len());
            mixed_up(random, &samples[sample])
        }
    });
}

#[test]
fn random_data_never_panics() {
    for profile in PROFILES {
        let correct = compile_many(2_000, profile, |random, seed| {
            let [program, _] = data::program(Random(seed), 2);
            let program = format!("fn put(c: i32) {{ }}\n{program}\nfn main() {{ run(); }}\n");
            if seed % 4 == 0 { program } else { mixed_up(random, &program) }
        });
        assert!((500..1_500).contains(&correct), "{correct} programs have no errors");
    }
}

#[test]
fn random_programs_compile() {
    for profile in PROFILES {
        let correct = compile_many(1_500, profile, |random, _| Writer::program(random));
        // Otherwise this test says nothing about the later stages.
        assert!(correct > 500, "only {correct} programs have no errors");
    }
}

/// A variable of every kind of type.
const VARIABLES: [&str; 16] =
    ["i", "u", "z", "w", "b", "d", "c", "t", "p", "q", "s", "a", "o", "e", "m", "y"];

/// Everything that can be done with a value `H`. `X` is another one.
#[rustfmt::skip]
const USES: &[&str] = &[
    "H + X", "H - X", "H * X", "H % X", "H & X", "H << X", "H == X", "H < X", "H && X", "X + H", "X - H",
    "X * H", "X | H", "X >> H", "X != H", "X >= H", "X || H", "X = H", "X += H", "X -= H", "X /= H", "X ^= H",
    "X <<= H", "*H = X", "*H += X", "H[0] = X", "H[X] = 1", "H.0 -= X", "H[X]", "X[H]", "&H[X..]", "&H[..X]",
    "&H[X..=1]", "&X[H..]", "&X[1..H]", "H(X)", "H()", "X(H)", "take(H)", "take(H, X)", "H.0", "H.a", "H.len()",
    "o.get(H)", "*H", "-H", "!H", "&H", "H as i32", "H as u8", "H as f32", "H as char", "H as bool", "H as *u8",
    "H as usize", "H as S", "H as E", "H as str", "if H { }", "if b { H } else { X }", "if b { X } else { H }",
    "while H { break; }", "for v in H { }", "for v in H..X { }", "for v in X..=H { }", "for &v in H { }",
    "for (v, _) in H { }", "for mut v in H { v = X; }", "loop { break H; }",
    "loop { if b { break X; } break H; }", "while b { break H; }", "match H { v => v }",
    "match H { 1 => { } _ => { } }", "match H { true => { } false => { } }",
    "match H { E::A => { } E::B => { } }", "match H { &v => { } }", "match H { V::N(v) => { } V::O => { } }",
    "match X { _ if H => { } _ => { } }", "if let (1, v) = H { }", "if let \"a\" = H { }",
    "while let V::N(v) = H { }", "let v = H", "let v: i32 = H", "let v: *const [i32] = H", "let S { a } = H",
    "let (v, _) = H", "let &v = H", "S { a: H }", "S { a: 1, nope: H }", "[H; 2]", "[1; H]", "[H, X]", "[X, H]",
    "(H, X)", "{ H }", "{ H; }", "return H",
];

/// What a name after a `.` means depends on the type, so these are never an error with a value that never arrives.
const NAMES: &[&str] = &["H.a = X", "H.nope", "H.nope()", "H.len(X)", "H.get(X)"];

/// A value that never arrives fits every type. So an operation with one must be an error exactly if it is one with
/// every type.
#[test]
fn values_that_never_arrive_fit_every_type() {
    let is_correct = |usage: &str, value: &str, other: &str| {
        // `X` first, because it isn't in any of the values.
        let line = usage.replace('X', other).replace('H', value);
        let source = format!(
            "struct S {{ a: i32 }} enum E {{ A, B }} enum V {{ N(i32), O }}
            impl S {{ fn get(self, n: i32) -> i32 {{ n }} }}
            fn take(n: i32) {{ }}
            fn f(b: bool, t: str, s: *[i32], q: *const bool) -> i32 {{
                let mut i = 1; let mut u = 1usize; let mut z = 1isize; let mut w = 1u8; let mut b = b;
                let mut d = 1.5; let mut c = 'a'; let mut t = t; let mut p: *i32 = &i; let mut q = q;
                let mut s = s; let mut a = [1, 2]; let mut o = S {{ a: 1 }}; let mut e = E::A;
                let mut m = V::N(1); let mut y = (1, b);
                let mut two = ({other}, {other}); let mut list = [{other}, {other}]; let mut pointer = &{other};
                let pairs = [y, y];
                {line};
                0
            }}
            fn main() {{ }}"
        );
        catch_unwind(AssertUnwindSafe(|| compile(&source, Profile::Debug)))
            .unwrap_or_else(|_| panic!("`{line}` crashed the compiler"))
    };
    let cases: Vec<_> = USES
        .iter()
        .chain(NAMES)
        .flat_map(|usage| VARIABLES.iter().map(move |other| (usage, other)))
        .filter(|(usage, other)| usage.contains('X') || **other == VARIABLES[0])
        .collect();
    let wrong = Mutex::new(Vec::new());
    count_many(cases.len() as u64, |number| {
        let (usage, other) = cases[number as usize];
        let mut values = VARIABLES.iter().chain(&["two", "list", "pointer", "pairs"]);
        let fits = NAMES.contains(usage) || values.any(|value| is_correct(usage, value, other));
        for never in ["(return 1)", "(loop { })"] {
            if is_correct(usage, never, other) != fits {
                let line = usage.replace('X', other).replace('H', never);
                wrong
                    .lock()
                    .unwrap()
                    .push(format!("{line} {}", if fits { "is an error" } else { "has no error" }));
            }
        }
        fits
    });
    let mut wrong = wrong.into_inner().unwrap();
    wrong.sort();
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// The files of a project, each with its path and its content.
type Files = Vec<(String, Vec<u8>)>;

/// Some projects in `tests/projects`, with the libraries that they use.
fn sample_projects() -> Vec<(&'static str, Files)> {
    fn read(top: &Path, inside: &str, files: &mut Files) {
        let mut entries: Vec<_> =
            fs::read_dir(top.join(inside)).unwrap().map(|entry| entry.unwrap()).collect();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = format!("{inside}/{}", entry.file_name().to_str().unwrap());
            if !entry.path().is_dir() {
                files.push((path, fs::read(entry.path()).unwrap()));
            } else if entry.file_name() != "build" {
                read(top, &path, files);
            }
        }
    }
    let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/projects");
    let samples: [&[&str]; 6] = [
        &["calculator", "scan"],
        &["viewer", "json_like"],
        &["shapes"],
        &["same_names"],
        &["debugging"],
        &["library_circle"],
    ];
    let all = samples.iter().map(|folders| {
        let mut files = Files::new();
        folders.iter().for_each(|folder| read(&top, folder, &mut files));
        files.retain(|(path, _)| !path.ends_with("expected.txt"));
        (folders[0], files)
    });
    all.collect()
}

/// Does what can happen to the files of a project: moved lines, lost and renamed files, broken text.
fn damage(random: &mut Random, files: &mut Files) {
    const NAMES: &[&str] = &[
        "main.crust",
        "lib.crust",
        "tree.crust",
        "Tree.crust",
        "scan.crust",
        "2d.crust",
        "a b.crust",
        "é.crust",
        "main/main.crust",
        "deep/er/shapes.crust",
        "crust.toml",
        "notes.txt",
        ".crust",
        "self.crust",
        "fn.crust",
    ];
    const ENTRIES: &[&str] = &[
        "name = \"scan\"",
        "name = \"\"",
        "name = 5",
        "name = \"fn\"",
        "libraries = [\"../scan\"]",
        "libraries = [\".\"]",
        "libraries = [\"..\", \"../nope\"]",
        "libraries = \"../scan\"",
        "link = [\"nope.lib\", \"./nope.lib\"]",
        "link = [5]",
        "[package]",
        "= =",
        "\"",
        "[[",
        "é = 1",
        "libraries = [",
        "]",
        "#",
    ];
    if files.is_empty() {
        return;
    }
    let at = random.below(files.len());
    let is_settings = files[at].0.ends_with("crust.toml");
    let line = |random: &mut Random, content: &[u8]| {
        let starts: Vec<_> = (0..content.len()).filter(|at| *at == 0 || content[at - 1] == b'\n').collect();
        let start = if starts.is_empty() { 0 } else { starts[random.below(starts.len())] };
        let end = content[start..].iter().position(|byte| *byte == b'\n');
        start..end.map_or(content.len(), |end| start + end + 1)
    };
    match random.below(if is_settings { 12 } else { 8 }) {
        0 => drop(files.remove(at)),
        1 | 2 => {
            let (path, content) = files[at].clone();
            let new = format!("{}/{}", path.rsplit_once('/').unwrap().0, random.pick(NAMES));
            if random.below(3) > 0 {
                files.remove(at);
            }
            files.push((new, content));
        }
        3 | 4 => {
            // Some lines go to another file.
            let to = random.below(files.len());
            for _ in 0..1 + random.below(4) {
                let range = line(random, &files[at].1);
                let moved: Vec<u8> = files[at].1.drain(range).collect();
                let place = line(random, &files[to].1).start;
                files[to].1.splice(place..place, moved);
            }
        }
        5 => {
            let place = random.below(files[at].1.len() + 1);
            files[at].1.splice(place..place, [0xff, random.next() as u8]);
        }
        6 | 7 => {
            if let Ok(text) = String::from_utf8(files[at].1.clone())
                && !text.trim().is_empty()
            {
                files[at].1 = mixed_up(random, &text).into();
            }
        }
        _ => {
            let range = line(random, &files[at].1);
            let range = if random.below(2) == 0 { range } else { range.start..range.start };
            files[at].1.splice(range, format!("{}\n", random.pick(ENTRIES)).into_bytes());
        }
    }
}

#[test]
fn damaged_projects_never_panic() {
    let samples = sample_projects();
    let top = folder("robustness_projects");
    let results = side_by_side(1_200, |seed| {
        let mut random = Random(seed as u64);
        let (name, mut files) = samples[random.below(samples.len())].clone();
        for _ in 0..1 + random.below(3) {
            damage(&mut random, &mut files);
        }
        let place = top.join(seed.to_string());
        fs::create_dir_all(place.join(name)).unwrap();
        for (path, content) in &files {
            let path: PathBuf = place.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        let work = || {
            let mut session = Session::default();
            let profile = PROFILES[seed % PROFILES.len()];
            let result = match open(&mut session, Some(&place.join(name))) {
                Ok(project) => compile_project(session, &project, profile),
                Err(BuildError::Program) => {
                    assert!(session.diagnostics.has_errors(), "it failed without an error");
                    Ok(false)
                }
                Err(BuildError::Tool(problem)) => Err(problem),
            };
            assert!(!matches!(&result, Err(problem) if problem.is_empty()));
            result.ok()
        };
        let result = catch_unwind(AssertUnwindSafe(|| with_deep_stack(work)));
        // What is left there shows what crashed the compiler.
        let result =
            result.unwrap_or_else(|_| panic!("the project in {} crashed the compiler", place.display()));
        fs::remove_dir_all(&place).unwrap();
        result
    });
    // Otherwise this test says nothing about the later stages.
    let count = |wanted| results.iter().filter(|result| **result == wanted).count();
    let (correct, wrong, refused) = (count(Some(true)), count(Some(false)), count(None));
    assert!(correct > 40 && wrong > 700 && refused > 50, "{correct}, {wrong}, {refused}");
}
