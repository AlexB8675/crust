//! Compares what the compiler makes of random constants with what a debug program calculates.
//!
//! Each calculation is written twice: once as a constant, and once so that nobody knows its numbers before the
//! program runs. Both must give the same value, or both must fail.

mod common;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Random, crust, folder, text};

const COUNT: usize = 2_000;
/// So few constants per file that the compiler prints all of their errors.
const PER_FILE: usize = 40;
const INTS: [(&str, i128, i128); 10] = [
    ("i8", i8::MIN as i128, i8::MAX as i128),
    ("i16", i16::MIN as i128, i16::MAX as i128),
    ("i32", i32::MIN as i128, i32::MAX as i128),
    ("i64", i64::MIN as i128, i64::MAX as i128),
    ("isize", i64::MIN as i128, i64::MAX as i128),
    ("u8", 0, u8::MAX as i128),
    ("u16", 0, u16::MAX as i128),
    ("u32", 0, u32::MAX as i128),
    ("u64", 0, u64::MAX as i128),
    ("usize", 0, u64::MAX as i128),
];
const OTHERS: [&str; 4] = ["f32", "f64", "bool", "char"];

/// The same calculation as a constant, and as a part of the program.
struct Both {
    constant: String,
    program: String,
}

/// Puts calculations into a text with `$` for each of them.
fn joined(pattern: &str, parts: &[Both]) -> Both {
    let fill = |text: fn(&Both) -> &str| {
        let mut parts = parts.iter();
        pattern.split('$').enumerate().fold(String::new(), |all, (index, piece)| {
            let part = if index == 0 { "" } else { text(parts.next().unwrap()) };
            all + part + piece
        })
    };
    Both { constant: fill(|both| &both.constant), program: fill(|both| &both.program) }
}

struct Writer(Random);

impl Writer {
    fn int_type(&mut self) -> &'static str {
        INTS[self.0.below(INTS.len())].0
    }

    fn any_type(&mut self) -> &'static str {
        if self.0.below(3) == 0 { OTHERS[self.0.below(OTHERS.len())] } else { self.int_type() }
    }

    fn literal(&mut self, ty: &str) -> Both {
        let constant = match INTS.iter().find(|(name, ..)| *name == ty) {
            Some(&(_, min, max)) => {
                let value = match self.0.below(8) {
                    0 => min,
                    1 => max,
                    2 => max / 2 + 1,
                    3 => (-1).max(min),
                    4 => min + i128::from(self.0.next()) % (max - min + 1),
                    _ => self.0.below(10) as i128,
                };
                format!("({value}{ty})")
            }
            None => match ty {
                "bool" => self.0.pick(&["true", "false"]).into(),
                "char" => self.0.pick(&["'a'", "'\\0'", "'é'", "'😀'", "'z'"]).into(),
                _ => {
                    let numbers =
                        ["0.0", "1.0", "-1.0", "0.1", "2.5", "1e20", "-3e9", "1e-30", "255.9", "16777217.0"];
                    format!("({}{ty})", self.0.pick(&numbers))
                }
            },
        };
        let program = format!("same_{ty}({constant})");
        Both { constant, program }
    }

    fn value(&mut self, ty: &str, depth: usize) -> Both {
        if depth == 0 || self.0.below(6) == 0 {
            return self.literal(ty);
        }
        let next = depth - 1;
        match self.0.below(12) {
            0 => {
                let parts = [self.value("bool", next), self.value(ty, next), self.value(ty, next)];
                return joined("(if $ { $ } else { $ })", &parts);
            }
            1 => {
                let parts = [self.value(ty, next), self.value(ty, next), self.index(2, next)];
                return joined("([$, $][$])", &parts);
            }
            2 => {
                let other = self.any_type();
                let pattern = if self.0.below(2) == 0 { "(($, $).1)" } else { "({ $; $ })" };
                return joined(pattern, &[self.value(other, next), self.value(ty, next)]);
            }
            3 => {
                let parts = [self.value(ty, next), self.literal("usize"), self.index(3, next)];
                return joined("([$; 3][{ $; $ }])", &parts);
            }
            _ => {}
        }
        match ty {
            "bool" => self.condition(next),
            "char" => joined("($ as char)", &[self.value("u8", next)]),
            "f32" | "f64" => match self.0.below(4) {
                0 => joined("(-$)", &[self.value(ty, next)]),
                1 => self.conversion(ty, next),
                _ => {
                    let op = self.0.pick(&["+", "-", "*", "/", "%"]);
                    joined(&format!("($ {op} $)"), &[self.value(ty, next), self.value(ty, next)])
                }
            },
            _ => match self.0.below(10) {
                0 | 1 => self.conversion(ty, next),
                2 if ty.starts_with('i') => joined("(-$)", &[self.value(ty, next)]),
                2 | 3 => joined("(!$)", &[self.value(ty, next)]),
                4 => {
                    let by = self.int_type();
                    let op = self.0.pick(&["<<", ">>"]);
                    joined(&format!("($ {op} $)"), &[self.value(ty, next), self.value(by, 0)])
                }
                _ => {
                    let op = self.0.pick(&["+", "-", "*", "/", "%", "&", "|", "^"]);
                    joined(&format!("($ {op} $)"), &[self.value(ty, next), self.value(ty, next)])
                }
            },
        }
    }

    /// The number of a value in an array with this many, or in a few cases one that is too large.
    fn index(&mut self, len: usize, depth: usize) -> Both {
        match self.0.below(8) {
            0 => joined("($ % 4usize)", &[self.value("usize", depth)]),
            _ => {
                let constant = self.0.below(len).to_string();
                Both { program: format!("same_usize({constant})"), constant }
            }
        }
    }

    fn conversion(&mut self, to: &str, depth: usize) -> Both {
        let mut from = self.any_type();
        if to.starts_with('f') && matches!(from, "bool" | "char") {
            from = "i64";
        }
        joined(&format!("($ as {to})"), &[self.value(from, depth)])
    }

    fn condition(&mut self, depth: usize) -> Both {
        if self.0.below(3) == 0 {
            let op = self.0.pick(&["&&", "||", "^", "&", "|", "==", "!="]);
            return joined(&format!("($ {op} $)"), &[self.value("bool", depth), self.value("bool", depth)]);
        }
        let ty = match self.any_type() {
            "bool" => "f64",
            ty => ty,
        };
        let op = self.0.pick(&["<", "<=", ">", ">=", "==", "!="]);
        joined(&format!("($ {op} $)"), &[self.value(ty, depth), self.value(ty, depth)])
    }
}

/// One calculation and the type of its value.
struct Calculation {
    ty: &'static str,
    text: Both,
}

impl Calculation {
    fn constant(&self, index: usize) -> String {
        format!("const C{index}: {} = {};\n", self.ty, self.text.constant)
    }
}

/// Which of the constants with these numbers have an error.
fn refused(folder: &Path, all: &[Calculation], numbers: std::ops::Range<usize>) -> Vec<usize> {
    let path = folder.join(format!("check{}.crust", numbers.start));
    let source: String = numbers.clone().map(|index| all[index].constant(index)).collect();
    std::fs::write(&path, source).unwrap();
    let output = crust(["check".as_ref(), path.as_os_str()]);
    let errors = text(&output.stderr);
    assert!(matches!(output.status.code(), Some(0 | 1)), "{errors}");
    let unexpected =
        errors.lines().find(|line| line.starts_with("error[") && !line.starts_with("error[E0319]"));
    assert_eq!(unexpected, None, "{errors}");
    assert!(errors.matches("error[").count() < 100, "some errors may be missing");
    let places = errors.lines().filter_map(|line| line.trim_start().strip_prefix("--> "));
    let line = |place: &str| place.rsplit(':').nth(1).unwrap().parse::<usize>().unwrap();
    let lines: BTreeSet<usize> = places.map(line).collect();
    lines.into_iter().map(|line| numbers.start + line - 1).collect()
}

/// Runs `work` for each number below `count`, several at a time.
fn side_by_side<T: Send>(count: usize, work: impl Fn(usize) -> T + Sync) -> Vec<T> {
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

fn build(folder: &Path, name: &str, source: &str, release: bool) -> std::path::PathBuf {
    let (path, exe) = (folder.join(format!("{name}.crust")), folder.join(format!("{name}{release}.exe")));
    std::fs::write(&path, source).unwrap();
    let mut args = vec!["build".as_ref(), path.as_os_str(), "-o".as_ref(), exe.as_os_str()];
    if release {
        args.push("--release".as_ref());
    }
    let built = crust(args);
    assert!(built.status.success(), "{}", text(&built.stderr));
    exe
}

#[test]
fn constants_calculate_like_programs() {
    let folder = folder("constants");
    let mut writer = Writer(Random(1));
    let calculation = |_| {
        let ty = writer.any_type();
        Calculation { ty, text: writer.value(ty, 4) }
    };
    let all: Vec<_> = (0..COUNT).map(calculation).collect();
    let files =
        side_by_side(COUNT / PER_FILE, |file| refused(&folder, &all, file * PER_FILE..(file + 1) * PER_FILE));
    let refused: BTreeSet<usize> = files.into_iter().flatten().collect();
    assert!((COUNT / 10..COUNT / 2).contains(&refused.len()), "{} of {COUNT} fail", refused.len());

    let mut given = String::from("extern \"C\" { fn putchar(c: i32) -> i32; fn getchar() -> i32; }\n");
    for ty in INTS.iter().map(|(name, ..)| *name).chain(OTHERS) {
        writeln!(given, "fn same_{ty}(n: {ty}) -> {ty} {{ n }}").unwrap();
    }
    given += "fn show(n: i32) { if n > 9 { show(n / 10); } putchar(48 + n % 10); }\n";
    given += "fn differs(n: i32) { show(n); putchar(10); }\n";

    // Every constant that has a value has the one that the program calculates.
    let (mut source, mut calls) = (given.clone(), String::new());
    for (index, calculation) in all.iter().enumerate().filter(|(index, _)| !refused.contains(index)) {
        source += &calculation.constant(index);
        let equal = match calculation.ty {
            // This also tells the two zeros apart, and NaN isn't equal to itself.
            "f32" | "f64" => "(a == b && 1.0 / a == 1.0 / b) || (a != a && b != b)",
            _ => "a == b",
        };
        let (ty, program) = (calculation.ty, &calculation.text.program);
        writeln!(source, "fn test{index}() {{ let a: {ty} = {program}; let b = C{index};").unwrap();
        writeln!(source, "    if !({equal}) {{ differs({index}); }} }}").unwrap();
        writeln!(calls, "    test{index}();").unwrap();
    }
    writeln!(source, "fn main() {{\n{calls}}}").unwrap();
    for output in side_by_side(2, |build_kind| {
        Command::new(build(&folder, "equal", &source, build_kind == 1)).output().unwrap()
    }) {
        let different = text(&output.stdout);
        let shown = different.lines().map(|line| {
            let index: usize = line.parse().unwrap();
            all[index].constant(index)
        });
        assert_eq!(shown.collect::<String>(), "", "these have other values in a program");
        assert_eq!((output.status.code(), text(&output.stderr)), (Some(0), String::new()));
    }

    // Every calculation that is refused ends a debug program.
    let mut source = given;
    let mut calls = String::new();
    for index in &refused {
        let Calculation { ty, text } = &all[*index];
        writeln!(source, "fn test{index}() {{ let a: {ty} = {}; }}", text.program).unwrap();
        writeln!(calls, "    if n == {index} {{ test{index}(); }}").unwrap();
    }
    source += "fn read() -> i32 { let mut n = 0; while true { let c = getchar(); if c < 48 { break; }
        n = n * 10 + c - 48; } n }\n";
    writeln!(source, "fn main() {{\n    let n = read();\n{calls}}}").unwrap();
    let exe = build(&folder, "refused", &source, false);
    let refused: Vec<_> = refused.into_iter().collect();
    let survived = side_by_side(refused.len(), |place| {
        let index = refused[place];
        let mut command = Command::new(&exe);
        command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        let mut running = command.spawn().unwrap();
        writeln!(running.stdin.take().unwrap(), "{index}").unwrap();
        let output = running.wait_with_output().unwrap();
        (output.status.code() != Some(101)).then(|| all[index].constant(index))
    });
    assert_eq!(survived.into_iter().flatten().collect::<String>(), "", "these don't fail in a program");
}
