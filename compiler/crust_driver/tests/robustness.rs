//! Feeds the compiler thousands of strange programs. It may report errors, but it must never crash.
//!
//! Every program comes from a number, the seed. A failure prints both.

mod common;

use std::panic::{AssertUnwindSafe, catch_unwind};

use crust_codegen::Profile;
use crust_driver::{BuildError, BuildRequest, Dump, Project, Session, dump};
use crust_syntax::with_deep_stack;

use common::{Random, data, sources};

const TOKENS: &[&str] = &[
    "fn", "pub", "extern", "\"C\"", "let", "mut", "if", "else", "while", "break", "continue", "return",
    "true", "false", "as", "i32", "u8", "f64", "bool", "main", "a", "b", "0", "1", "300", "1.5", "2u8", "0x",
    "(", ")", "{", "}", "[", "]", ",", ";", ":", "->", "=", "+=", "<<=", "+", "-", "*", "/", "%", "&", "|",
    "^", "!", "~", "<<", ">>", "==", "!=", "<", "<=", "&&", "||", "\"", "/*", "*/", "//", "$", "ö", "\n",
    ".", "#", "struct", "enum", "impl", "match", "static", "const", "alias", "self", "Self", "*self",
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

/// A program where a few words and symbols are exchanged for others from the same program. It often has no syntax
/// errors, but everything else can be wrong with it.
fn mixed_up(random: &mut Random, text: &str) -> String {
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
    let request = BuildRequest { profile, cpu: "x86-64-v3".into(), assume_alias: false, output: None };
    let result = dump(&mut session, &project, &request, Dump::LlvmIr);
    let has_errors = session.diagnostics.has_errors();
    let messages = session.take_messages();
    match result {
        Ok(_) => assert!(!has_errors, "{messages}"),
        Err(BuildError::Program) => assert!(has_errors, "it failed without an error"),
        Err(BuildError::Tool(problem)) => panic!("{problem}"),
    }
    !has_errors
}

/// Compiles `count` programs on all processors, and returns how many of them have no errors.
fn compile_many(count: u64, profile: Profile, generate: impl Fn(&mut Random, u64) -> String + Sync) -> usize {
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get() as u64);
    let work = |thread| {
        let mut correct = 0;
        for seed in (thread..count).step_by(threads as usize) {
            let source = generate(&mut Random(seed), seed);
            let result = catch_unwind(AssertUnwindSafe(|| compile(&source, profile)));
            correct +=
                usize::from(result.unwrap_or_else(|_| panic!("seed {seed} crashed the compiler:\n{source}")));
        }
        correct
    };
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
    for profile in [Profile::Debug, Profile::Release] {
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
    for profile in [Profile::Debug, Profile::Release] {
        let correct = compile_many(1_500, profile, |random, _| Writer::program(random));
        // Otherwise this test says nothing about the later stages.
        assert!(correct > 500, "only {correct} programs have no errors");
    }
}
