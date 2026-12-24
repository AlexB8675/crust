//! Compares what random programs compute with what Rust makes of the same text.
//!
//! In this subset both languages have the same syntax and meaning, down to overflow and the order of evaluation.
//! A failure prints the seed, and leaves the programs in the test folder.

mod common;

use std::fmt::Write;
use std::path::Path;
use std::process::Command;

use common::{Random, crust, folder, text};

const INTS: [&str; 8] = ["i32", "i8", "u8", "i16", "u16", "u32", "i64", "u64"];
const FLOATS: [&str; 2] = ["f64", "f32"];
/// Prints a number as sixteen letters, and shows that an operand was reached.
const HELPERS: &str = "
fn show(n: i64) { let mut i = 0; while i < 16 { put(97 + ((n >> (i * 4)) & 15) as i32); i += 1; } put(10); }
fn seen(n: i32) -> i32 { put(65 + (n & 15)); n }
";

/// Whether a compiler could work out a value, and then refuse the program because a calculation with it always fails.
fn may_be_known(value: &str) -> bool {
    let has_name = |start: char| {
        value
            .match_indices(start)
            .any(|(at, _)| value[at + 1..].starts_with(|next: char| next.is_ascii_digit()))
    };
    let is_calculated = has_name('v') || value.contains("seen(") || value.contains("same_");
    // A condition can leave out the part that isn't known.
    !is_calculated || ["if ", "&&", "||"].iter().any(|choice| value.contains(choice))
}

struct Variable {
    name: String,
    ty: &'static str,
    mutable: bool,
}

/// Writes functions that are correct in both languages and always end.
///
/// The types of many variables are left out. They follow from how the variables are used, so this also
/// compares type inference.
struct Writer {
    random: Random,
    variables: Vec<Variable>,
    names: usize,
}

impl Writer {
    fn function(random: Random, index: usize) -> String {
        let mut writer = Self { random, variables: Vec::new(), names: 0 };
        let mut body = String::new();
        for _ in 0..6 {
            body += &writer.variable();
        }
        for _ in 0..6 {
            body += &writer.statement(2);
        }
        for variable in &writer.variables {
            writeln!(body, "    show({} as i64);", variable.name).unwrap();
        }
        format!("fn test_{index}() {{\n{body}}}\n")
    }

    fn one_of(&mut self, chance: usize) -> bool {
        self.random.below(chance) == 0
    }

    fn number_type(&mut self) -> &'static str {
        match self.random.below(4) {
            0 => FLOATS[self.random.below(2)],
            1 => "i32",
            _ => INTS[self.random.below(INTS.len())],
        }
    }

    /// Declares a variable. If its type is left out, only the default type or its value can decide it.
    fn variable(&mut self) -> String {
        let ty = if self.one_of(6) { "bool" } else { self.number_type() };
        let mutable = !self.one_of(3);
        let name = format!("v{}", self.names);
        self.names += 1;
        let start = if mutable { format!("let mut {name}") } else { format!("let {name}") };
        let text = match self.random.below(4) {
            0 if ty == "i32" => format!("    {start} = {};\n", self.random.below(400)),
            0 | 1 if ty == "f64" => format!("    {start} = {}.25;\n", self.random.next() >> 36),
            0 if ty != "bool" => {
                let (cond, a, b) = (self.value("bool", 1), self.value(ty, 1), self.value(ty, 1));
                format!("    {start}: {ty}; if {cond} {{ {name} = {a}; }} else {{ {name} = {b}; }}\n")
            }
            1 if ty != "bool" => format!("    {start} = {};\n", self.conversion(ty, 2)),
            _ => format!("    {start}: {ty} = {};\n", self.value(ty, 2)),
        };
        self.variables.push(Variable { name, ty, mutable });
        text
    }

    fn pick(&mut self, ty: &str, mutable: bool) -> Option<String> {
        let fits = |variable: &&Variable| variable.ty == ty && (variable.mutable || !mutable);
        let found: Vec<_> =
            self.variables.iter().filter(fits).map(|variable| variable.name.clone()).collect();
        if found.is_empty() { None } else { Some(found[self.random.below(found.len())].clone()) }
    }

    /// A value of another type, converted. The value is never a plain negative number, which Rust refuses to
    /// convert to an unsigned type.
    fn conversion(&mut self, to: &str, depth: usize) -> String {
        if to != "f32" && to != "f64" && self.one_of(6) {
            return format!("({} as {to})", self.value("bool", depth.saturating_sub(1)));
        }
        let from = if self.one_of(2) { ["i32", "f64"][self.random.below(2)] } else { self.number_type() };
        let value = match self.pick(from, false) {
            Some(name) if depth == 0 || self.one_of(3) => name,
            _ => self.calculation(from, depth.saturating_sub(1)),
        };
        format!("({value} as {to})")
    }

    fn calculation(&mut self, ty: &str, depth: usize) -> String {
        let (mut left, right) = (self.value(ty, depth), self.value(ty, depth));
        if !ty.starts_with('f') && may_be_known(&left) && may_be_known(&right) {
            left = format!("same_{ty}({left})");
        }
        if ty.starts_with('f') {
            return format!("({left} {} {right})", self.random.pick(&["+", "-", "*", "/", "%"]));
        }
        match self.random.below(5) {
            // The divisor is 1 to 8, so nothing divides by zero.
            0 => format!("({left} {} (({right} & 7) + 1))", self.random.pick(&["/", "%"])),
            1 => format!("({left} {} {})", self.random.pick(&["<<", ">>"]), self.random.below(8)),
            2 => format!("({left} {} {right})", self.random.pick(&["&", "|", "^"])),
            _ => format!("({left} {} {right})", self.random.pick(&["+", "-", "*"])),
        }
    }

    fn literal(&mut self, ty: &str) -> String {
        let number = self.random.below(100);
        match ty {
            "bool" => self.random.pick(&["true", "false"]).into(),
            "f32" | "f64" => format!("{number}.{}", self.random.pick(&["0", "5", "1"])),
            _ => number.to_string(),
        }
    }

    fn value(&mut self, ty: &str, depth: usize) -> String {
        if depth == 0 || self.one_of(5) {
            return match self.pick(ty, false) {
                Some(name) if !self.one_of(4) => name,
                _ => self.literal(ty),
            };
        }
        let next = depth - 1;
        match self.random.below(8) {
            0 => {
                let (cond, a, b) = (self.value("bool", next), self.value(ty, next), self.value(ty, next));
                format!("(if {cond} {{ {a} }} else {{ {b} }})")
            }
            1 => match self.pick(ty, true) {
                // The assignment must not change an operand that was read before.
                Some(name) => format!("({{ {name} = {}; {name} }})", self.value(ty, next)),
                None => self.literal(ty),
            },
            _ if ty == "bool" => self.condition(next),
            2 | 3 => self.conversion(ty, next),
            4 if ty == "i32" => format!("seen({})", self.value(ty, next)),
            4 if ty.starts_with('i') || ty.starts_with('f') => format!("(-{})", self.calculation(ty, next)),
            4 => format!("(!{})", self.calculation(ty, next)),
            _ => self.calculation(ty, next),
        }
    }

    fn condition(&mut self, depth: usize) -> String {
        if self.one_of(2) {
            let (left, right) = (self.value("bool", depth), self.value("bool", depth));
            return format!("({left} {} {right})", self.random.pick(&["&&", "||", "^", "==", "!="]));
        }
        let ty = self.number_type();
        // A calculation has an operand with a type or gets the default one, in both languages.
        let (left, right) = (self.calculation(ty, depth), self.value(ty, depth));
        format!("({left} {} {right})", self.random.pick(&["<", "<=", ">", ">=", "==", "!="]))
    }

    fn statements(&mut self, depth: usize) -> String {
        (0..=self.random.below(3)).map(|_| self.statement(depth)).collect()
    }

    fn statement(&mut self, depth: usize) -> String {
        let choice = self.random.below(if depth == 0 { 3 } else { 6 });
        if choice >= 3 {
            let cond = self.value("bool", 2);
            let declared = self.variables.len();
            let text = match choice {
                3 => format!("    if {cond} {{\n{}    }}\n", self.statements(depth - 1)),
                4 => {
                    let then = self.statements(depth - 1);
                    self.variables.truncate(declared);
                    format!("    if {cond} {{\n{then}    }} else {{\n{}    }}\n", self.statements(depth - 1))
                }
                _ => {
                    let count = format!("i{}", self.names);
                    self.names += 1;
                    let end = self.random.pick(&["break;", "continue;"]);
                    let (first, second) = (self.statements(depth - 1), self.statements(depth - 1));
                    format!(
                        "    let mut {count} = 0;\n    while {count} < 4 {{\n    {count} += 1;\n{first}    \
                         if {cond} {{ {end} }}\n{second}    }}\n"
                    )
                }
            };
            self.variables.truncate(declared);
            return text;
        }
        let ty = if self.one_of(5) { "bool" } else { self.number_type() };
        match (choice, self.pick(ty, true)) {
            (0, _) | (_, None) => self.variable(),
            (_, Some(name)) if ty == "bool" => format!("    {name} = {};\n", self.value(ty, 2)),
            (1, Some(name)) => format!("    {name} = {};\n", self.value(ty, 2)),
            (_, Some(name)) => {
                format!("    {name} {} {};\n", self.random.pick(&["+=", "-=", "*="]), self.value(ty, 2))
            }
        }
    }
}

/// Compiles one file of functions with both compilers. Returns how the results differ, if they do.
fn compare(folder: &Path, seed: u64, release: bool) -> Option<String> {
    // A panic ends a debug program, so it only gets a few functions. Release programs run to the end.
    let count = if release { 160 } else { 20 };
    let functions: String =
        (0..count).map(|index| Writer::function(Random(seed * 1_000 + index), index as usize)).collect();
    let calls: String = (0..count).map(|index| format!("    test_{index}();\n")).collect();
    let same: String = INTS.iter().map(|ty| format!("fn same_{ty}(n: {ty}) -> {ty} {{ n }}\n")).collect();
    let shared = format!("{HELPERS}{same}{functions}fn main() {{\n{calls}}}\n");
    let declaration = "extern \"C\" { fn putchar(c: i32) -> i32; }";

    let name = format!("{seed}{}", if release { "r" } else { "d" });
    let path = |extension: &str| folder.join(format!("{name}{extension}")).to_str().unwrap().to_string();
    std::fs::write(path(".crust"), format!("{declaration}\nfn put(c: i32) {{ putchar(c); }}\n{shared}"))
        .unwrap();
    let rust_put = "fn put(c: i32) { unsafe { putchar(c); } }";
    std::fs::write(path(".rs"), format!("{declaration}\n{rust_put}\n{shared}")).unwrap();

    let checks = if release { "overflow-checks=off" } else { "overflow-checks=on" };
    let mut rustc = Command::new("rustc");
    rustc.args(["--edition=2021", "--cap-lints=allow", "-C", checks, "-o", &path("-rust.exe"), &path(".rs")]);
    let built = rustc.output().expect("`rustc` starts");
    assert!(built.status.success(), "seed {name}, Rust: {}", text(&built.stderr));
    let wanted = Command::new(path("-rust.exe")).output().unwrap();

    let (source, exe) = (path(".crust"), path(".exe"));
    let build = if release { "--release" } else { "--cpu=x86-64-v3" };
    let found = crust(["run", &source, build, "-o", &exe]);
    let same = found.status.code() == wanted.status.code() && found.stdout == wanted.stdout;
    if same {
        return None;
    }
    let (wanted_out, found_out) = (text(&wanted.stdout), text(&found.stdout));
    let line = wanted_out.lines().zip(found_out.lines()).position(|(a, b)| a != b);
    Some(format!(
        "seed {name}: Rust {:?}, Crust {:?}, first different line {line:?}\n{}{}",
        wanted.status.code(),
        found.status.code(),
        text(&wanted.stderr),
        text(&found.stderr),
    ))
}

#[test]
fn random_programs_compute_the_same_as_in_rust() {
    let folder = folder("results");
    let seeds = std::sync::atomic::AtomicU64::new(0);
    let work = || {
        let mut problems = Vec::new();
        loop {
            let seed = seeds.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if seed >= 20 {
                return problems;
            }
            problems.extend(compare(&folder, seed, seed.is_multiple_of(5)));
        }
    };
    let threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(8));
    let problems: Vec<String> = std::thread::scope(|scope| {
        let running: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        running.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
    });
    assert!(problems.is_empty(), "{} differ:\n{}", problems.len(), problems.join("\n"));
}
