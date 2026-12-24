//! The number of threads must not change anything but the time.

mod common;

use std::fmt::Write;
use std::process::Command;

use common::{Random, folder, mixed_up, side_by_side, text, write_files};

/// Writes projects whose modules use each other. Each function has types that no other one has.
struct Writer<'a> {
    random: &'a mut Random,
    /// The path of each module, with `/`.
    paths: Vec<String>,
}

impl Writer<'_> {
    /// All files of a project, as [`write_files`] wants them.
    fn project(random: &mut Random) -> String {
        let count = 1 + random.below(30);
        let mut paths: Vec<String> = Vec::new();
        for index in 0..count {
            let parent = random.below(index * 2 + 1);
            let folder = paths.get(parent).map_or(String::new(), |parent| format!("{parent}/"));
            paths.push(format!("{folder}m{index}"));
        }
        let mut writer = Writer { random, paths };
        let last = count - 1;
        let first = writer.path(last);
        let mut out =
            format!("// src/main.crust\nuse {first}::f{last};\nfn main() -> i32 {{ f{last}(3) }}\n");
        for index in 0..count {
            let module = writer.module(index);
            write!(out, "// src/{}.crust\n{module}", writer.paths[index]).unwrap();
        }
        out
    }

    fn path(&self, index: usize) -> String {
        self.paths[index].replace('/', "::")
    }

    fn module(&mut self, index: usize) -> String {
        // Types and constants can't need each other in a circle, but functions can.
        let earlier = (index > 0).then(|| self.random.below(index));
        let other = self.random.below(self.paths.len());
        let mut out = String::new();
        let (mut length, mut field, mut value) = ("2".to_string(), "i32".to_string(), "a".to_string());
        if let Some(earlier) = earlier {
            let path = self.path(earlier);
            writeln!(out, "use {path}::{{S{earlier}, C{earlier}}}; use {path} as near;").unwrap();
            length = format!("C{earlier} % 5 + 1");
            field = format!("S{earlier}");
            value = format!("near::S{earlier}::new(a)");
        }
        if other != index {
            writeln!(out, "use {}::f{other};", self.path(other)).unwrap();
        }
        write!(
            out,
            "pub const C{index}: usize = {length};
pub static T{index}: [i32; C{index}] = [{index}; C{index}];
pub struct S{index} {{ pub a: i32, b: [u8; C{index} + 1], c: {field} }}
pub enum E{index} {{ A, B(i32), C {{ x: *const S{index}, y: [i16; {index}] }} }}
impl S{index} {{
    pub fn new(a: i32) -> S{index} {{ S{index} {{ a, b: [1; C{index} + 1], c: {value} }} }}
    fn get(*const self) -> i32 {{ self.a + self.b[0] as i32 }}
}}
"
        )
        .unwrap();
        for function in 0..self.random.below(4) {
            let body = self.statements(index, other);
            writeln!(out, "fn g{index}_{function}(a: i32) -> i32 {{\n{body}    a\n}}").unwrap();
        }
        let body = self.statements(index, other);
        writeln!(out, "pub fn f{index}(a: i32) -> i32 {{\n{body}    a + S{index}::new(a).get()\n}}").unwrap();
        out
    }

    fn statements(&mut self, index: usize, other: usize) -> String {
        let mut out = String::new();
        for name in 0..self.random.below(6) {
            let ty = self.ty(2);
            match self.random.below(5) {
                0 => writeln!(out, "    let v{name}: *const {ty} = 8usize as *const {ty};"),
                1 => writeln!(out, "    let v{name} = (a, [a; C{index}], &T{index}[..]);"),
                2 => writeln!(out, "    if a > {name} {{ return f{other}(a - 1); }}"),
                3 => writeln!(
                    out,
                    "    let s{name} = S{index}::new(a);
    let v{name} = match (E{index}::C {{ x: &s{name}, y: [0; {index}] }}) {{
        E{index}::A => 1, E{index}::B(b) if b > 2 => b, E{index}::C {{ x, .. }} => x.a, _ => 3,
    }};"
                ),
                _ => writeln!(out, "    let v{name} = 0usize as *({ty}, {ty}) == 0usize as *({ty}, {ty});"),
            }
            .unwrap();
        }
        out
    }

    fn ty(&mut self, depth: usize) -> String {
        if depth == 0 {
            return self.random.pick(&["i32", "u8", "f64", "bool", "char", "usize"]).into();
        }
        match self.random.below(4) {
            0 => format!("*{}", self.ty(depth - 1)),
            1 => format!("[{}; {}]", self.ty(depth - 1), self.random.below(9)),
            2 => format!("({}, {})", self.ty(depth - 1), self.ty(depth - 1)),
            _ => format!("[*const {}]", self.ty(depth - 1)).replacen('[', "*[", 1),
        }
    }
}

#[test]
fn output_does_not_depend_on_threads() {
    let tests = folder("threads");
    let results = side_by_side(200, |seed| {
        let mut random = Random(seed as u64);
        let mut files = Writer::project(&mut random);
        let is_wrong = seed % 2 == 1;
        if is_wrong {
            // The lines with the paths stay as they are.
            let mut parts: Vec<String> = files.split_inclusive(".crust\n").map(String::from).collect();
            for _ in 0..1 + random.below(3) {
                let part = 1 + random.below(parts.len() - 1);
                let end = parts[part].rfind("// src/").unwrap_or(parts[part].len());
                let rest = parts[part].split_off(end);
                parts[part] = mixed_up(&mut random, &parts[part]) + "\n" + &rest;
            }
            files = parts.concat();
        }
        let project = write_files(&tests.join(seed.to_string()), &files);
        let run = |dump: &str, threads: &str| {
            let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
            command.env("CRUST_THREADS", threads).current_dir(&project).args(["check", dump]);
            let output = command.output().unwrap();
            (output.status.code(), text(&output.stdout), text(&output.stderr))
        };
        for dump in ["--dump=mir", "--dump=llvm-ir"] {
            let [one, three, many] = ["1", "3", "32"].map(|threads| run(dump, threads));
            assert!(one == three && one == many, "{dump} of {}", project.display());
            assert!(matches!(one.0, Some(0 | 1)), "{}: {}", project.display(), one.2);
            assert!(is_wrong || one.0 == Some(0), "{}: {}", project.display(), one.2);
            if one.0 != Some(0) {
                return one.2;
            }
        }
        String::new()
    });
    // Enough of them must have mistakes, and in different stages.
    let errors =
        |code: &str| results.iter().filter(|errors| errors.contains(&format!("error[{code}"))).count();
    let counts = ["E01", "E02", "E03"].map(errors);
    assert!(counts.iter().all(|count| *count >= 5), "{counts:?}");
}
