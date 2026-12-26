//! Compares what random programs with many copies of the same value print in optimized builds with what they print in
//! debug builds, which merge no copies.
//!
//! Several variables start with the same number and are nearly always changed together, so most of them can be merged and
//! some must not be. Many loops are in functions that get pointers to the variables of their caller.
//!
//! A failure leaves the program in the test folder. `CRUST_SEEDS=200` tests more programs than usual.

mod common;

use std::fmt::Write;
use std::path::Path;
use std::process::Command;

use common::{PROFILES, Random, build, folder, side_by_side, text};

/// How many functions are in one file.
const TESTS: usize = 50;

/// What every program starts with. All numbers stay below 4096 or so, so that nothing overflows.
const GIVEN: &str = "extern \"C\" { fn putchar(c: i32) -> i32; fn getchar() -> i32; }
struct Large { v: [i32; 8] }
fn show(n: i32) { let mut i = 0; while i < 5 { putchar(97 + ((n >> (i * 4)) & 15)); i += 1; } }
fn next(seed: *u32) -> i32 { *seed = (*seed * 2045 + 12345) & 1048575; ((*seed >> 8) & 255) as i32 }
fn grow(p: *i32, x: i32) { if x > *p { *p = x; } }
fn add(restrict p: *i32, x: i32) { *p = (*p + x) & 4095; }
fn grow_both(restrict p: *i32, restrict q: *i32, x: i32) { if x > *p { *p = x; *q = x; } }
";

/// Where the loop of a test is.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// In the test itself.
    Own,
    /// In a function that changes the variables of the test through pointers. Some also return a struct that is written to
    /// memory.
    Pointers,
    /// In a function that returns all variables in a struct, which is written to memory.
    Large,
}

struct Variable {
    value: String,
    address: String,
}

struct Writer<'a> {
    random: &'a mut Random,
    variables: Vec<Variable>,
    /// The number of inner loops so far. Each has a counter with a name of its own.
    loops: usize,
}

impl Writer<'_> {
    /// Writes the function `test{index}`, and another one if the shape needs it.
    fn test(random: &mut Random, index: usize, source: &mut String) {
        let shape = [Shape::Own, Shape::Pointers, Shape::Pointers, Shape::Large][random.below(4)];
        let count = 2 + random.below(3);
        // `unknown` is 0, but LLVM doesn't know that.
        let start = random.pick(&["0", "7", "unknown"]);
        let starts = (0..count).map(|variable| {
            let other = random.below(8) == 0;
            let start = if other { (1 + random.below(9)).to_string() } else { start.into() };
            format!("let mut v{variable} = {start}; ")
        });
        let (starts, seed) = (starts.collect::<String>(), random.below(100_000));
        let list = |item: &dyn Fn(usize) -> String| (0..count).map(item).collect::<Vec<_>>().join(", ");

        let is_behind_pointer = shape == Shape::Pointers;
        let variables = (0..count).map(|variable| {
            let (value, address) = (format!("v{variable}"), format!("&v{variable}"));
            let through = Variable { value: format!("*p{variable}"), address: format!("p{variable}") };
            if is_behind_pointer { through } else { Variable { value, address } }
        });
        let mut writer = Writer { variables: variables.collect(), random, loops: 0 };
        let body = writer.outer_loop();
        let shows: String = (0..count).map(|variable| format!("show(v{variable}); ")).collect();
        let head = format!("fn test{index}(unknown: i32) {{ {starts}");
        let result = match shape {
            Shape::Own => {
                format!("{head}let mut sum = 0; let mut seed = {seed}u32;\n{body}\n{shows}show(sum);")
            }
            Shape::Pointers => {
                let mut param = |variable| {
                    let restrict = writer.random.pick(&["", "restrict "]);
                    format!("{restrict}p{variable}: *i32")
                };
                let params = (0..count).map(&mut param).collect::<Vec<_>>().join(", ");
                let (ty, value, field) = match writer.random.below(3) {
                    0 => ("Large", "Large { v: [sum; 8] }", ".v[7]"),
                    _ => ("i32", "sum", ""),
                };
                let inner = format!("let mut sum = 0; let mut seed = {seed}u32;\n{body}\n{value}");
                writeln!(source, "fn change{index}({params}) -> {ty} {{ {inner} }}").unwrap();
                let args = list(&|variable| format!("&v{variable}"));
                format!("{head}let sum = change{index}({args}){field};\n{shows}show(sum);")
            }
            Shape::Large => {
                let inner = format!("{starts}let mut sum = 0; let mut seed = {seed}u32;\n{body}");
                let values = list(&|variable| format!("v{variable}"));
                let rest = ", 0".repeat(7 - count);
                let result = format!("Large {{ v: [{values}, sum{rest}] }}");
                writeln!(source, "fn change{index}(unknown: i32) -> Large {{ {inner}\n{result} }}").unwrap();
                let shows: String = (0..=count).map(|at| format!("show(l.v[{at}]); ")).collect();
                format!("fn test{index}(unknown: i32) {{ let l = change{index}(unknown);\n{shows}")
            }
        };
        writeln!(source, "{result} putchar(10); }}").unwrap();
    }

    fn outer_loop(&mut self) -> String {
        let statements: Vec<_> = (0..2 + self.random.below(3)).map(|_| self.statement(2)).collect();
        // Shows a difference that is gone at the end. But LLVM can do less with such a loop.
        let sum: String = if self.random.below(2) == 0 {
            let add = |variable: &Variable| format!("sum = (sum * 7 + {}) & 65535; ", variable.value);
            self.variables.iter().map(add).collect()
        } else {
            String::new()
        };
        let head = "let mut i = 0; while i < 60 { i += 1; let x = next(&seed);";
        format!("{head}\n    {}\n    {sum}}}", statements.join("\n    "))
    }

    /// `depth` limits how many statements are inside each other.
    fn statement(&mut self, depth: usize) -> String {
        let deeper = depth.saturating_sub(1);
        match self.random.below(10) {
            3 if depth > 0 => {
                let inner = self.statement(deeper);
                let [limit, _] = self.two();
                format!("if x > {} {{ {inner} }}", limit.value)
            }
            4 if depth > 0 => {
                let bits = self.random.pick(&["1", "3", "8"]);
                let (one, other) = (self.statement(deeper), self.statement(deeper));
                format!("if x & {bits} == 0 {{ {one} }} else {{ {other} }}")
            }
            5 if depth > 0 => {
                self.loops += 1;
                let (j, rounds) = (format!("j{}", self.loops), 1 + self.random.below(3));
                let body = format!("{} {}", self.statement(deeper), self.statement(0));
                format!("let mut {j} = 0; while {j} < {rounds} {{ {j} += 1; let x = next(&seed); {body} }}")
            }
            6 => {
                let (number, way) = (self.random.below(40), self.random.pick(&["continue", "break"]));
                format!("if x == {number} {{ {way}; }}")
            }
            7 => {
                let [one, other] = self.two();
                format!("grow_both({}, {}, x);", one.address, other.address)
            }
            8 => {
                let function = self.random.pick(&["grow", "add"]);
                let call = |variable: &Variable| format!("{function}({}, x); ", variable.address);
                self.variables.iter().map(call).collect()
            }
            9 => {
                let [one, other] = self.two().map(|variable| &variable.value);
                format!("let old = {one}; {one} = {other}; {other} = old;")
            }
            _ => self.change_together(),
        }
    }

    /// The same change to all variables. Seldom, some are left out.
    fn change_together(&mut self) -> String {
        let value = self.random.pick(&["x", "x + 1", "i", "x & 7"]);
        let (adds, is_careless) = (self.random.below(3) == 0, self.random.below(3) == 0);
        let mut changes = String::new();
        for Variable { value: variable, .. } in &self.variables {
            if is_careless && self.random.below(4) == 0 {
                continue;
            }
            let new = if adds { format!("({variable} + {value}) & 4095") } else { value.into() };
            write!(changes, "{variable} = {new}; ").unwrap();
        }
        changes
    }

    /// Two different variables.
    fn two(&mut self) -> [&Variable; 2] {
        let count = self.variables.len();
        let one = self.random.below(count);
        let other = (one + 1 + self.random.below(count - 1)) % count;
        [&self.variables[one], &self.variables[other]]
    }
}

/// Runs one file of tests in every kind of build. Returns the tests that don't print the same in all of them.
fn different_results(folder: &Path, seed: u64) -> Vec<String> {
    let mut random = Random(seed);
    let mut source = String::from(GIVEN);
    (0..TESTS).for_each(|index| Writer::test(&mut random, index, &mut source));
    let calls: String = (0..TESTS).map(|index| format!("    test{index}(unknown);\n")).collect();
    // The end of the input is -1.
    writeln!(source, "fn main() {{\n    let unknown = getchar() + 1;\n{calls}}}").unwrap();
    let [wanted, others @ ..] = PROFILES.map(|profile| {
        let exe = build(folder, &seed.to_string(), &source, profile);
        let ran = Command::new(&exe).stdin(std::process::Stdio::null()).output().unwrap();
        assert!(ran.status.success(), "seed {seed}, {profile:?}: {} {}", ran.status, text(&ran.stderr));
        let found = text(&ran.stdout);
        assert_eq!(found.lines().count(), TESTS, "seed {seed}, {profile:?}");
        (profile, found)
    });
    let compare = |(profile, found): &(_, String)| {
        let lines = wanted.1.lines().zip(found.lines()).enumerate();
        let different = lines.filter(|(_, (wanted, found))| wanted != found);
        different.map(|(index, _)| format!("seed {seed}, {profile:?}: test{index}")).collect::<Vec<_>>()
    };
    others.iter().flat_map(compare).collect()
}

#[test]
fn programs_with_copies_are_right() {
    let folder = folder("copies");
    let files = std::env::var("CRUST_SEEDS").map_or(40, |count| count.parse().unwrap());
    let wrong = side_by_side(files, |seed| different_results(&folder, seed as u64)).concat();
    assert!(wrong.is_empty(), "{} different results:\n{}", wrong.len(), wrong.join("\n"));
}
