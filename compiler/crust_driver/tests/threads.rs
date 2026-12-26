//! The number of threads must not change anything but the time.

mod common;

use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::process::Command;

use common::{Random, folder, mixed_up, side_by_side, text, write_files};

/// Writes projects whose modules use each other. Each function has types that no other one has.
struct Writer<'a> {
    random: &'a mut Random,
    /// The path of each module, with `/`.
    paths: Vec<String>,
}

impl Writer<'_> {
    /// The files of a project, each with its path and its text. Some projects have a library.
    fn project(random: &mut Random) -> Vec<(String, String)> {
        let count = 1 + random.below(30);
        let mut paths: Vec<String> = Vec::new();
        for index in 0..count {
            let parent = random.below(index * 2 + 1);
            let folder = paths.get(parent).map_or(String::new(), |parent| format!("{parent}/"));
            paths.push(format!("{folder}m{index}"));
        }
        let has_library = random.below(3) == 0;
        let mut writer = Writer { random, paths };
        let last = count - 1;
        let first = writer.path(last);
        let (mut uses, mut statement) = (format!("use {first}::f{last};\n"), String::new());
        let mut files = Vec::new();
        if has_library {
            uses += "use base::Pair;\n";
            statement = format!("    let pair: Pair = Pair::new({last});\n");
            files.extend([
                ("crust.toml".to_string(), "name = \"example\"\nlibraries = [\"base\"]\n".to_string()),
                ("base/crust.toml".into(), "name = \"base\"\n".into()),
                ("base/src/lib.crust".into(), "pub use inner::Pair;\npub const ONE: usize = 1;\n".into()),
                (
                    "base/src/inner.crust".into(),
                    "use ONE;\npub struct Pair { a: i32, b: [u8; ONE + 1] }\n\
                     impl Pair { pub fn new(a: i32) -> Pair { Pair { a, b: [2; ONE + 1] } } }\n"
                        .into(),
                ),
            ]);
        }
        let main = format!("{uses}fn main() -> i32 {{\n{statement}    f{last}(3)\n}}\n");
        files.push(("src/main.crust".into(), main));
        for index in 0..count {
            files.push((format!("src/{}.crust", writer.paths[index]), writer.module(index)));
        }
        files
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
            match self.random.below(8) {
                0 => writeln!(out, "    let v{name}: *const {ty} = 8usize as *const {ty};"),
                1 => writeln!(out, "    let v{name} = (a, [a; C{index}], &T{index}[..]);"),
                4 => writeln!(
                    out,
                    "    let v{name}: *const [u8; C{index} + {name}] = 8usize as *const [u8; {name} + C{index}];"
                ),
                2 => writeln!(out, "    if a > {name} {{ return f{other}(a - 1); }}"),
                3 => writeln!(
                    out,
                    "    let s{name} = S{index}::new(a);
    let v{name} = match (E{index}::C {{ x: &s{name}, y: [0; {index}] }}) {{
        E{index}::A => 1, E{index}::B(b) if b > 2 => b, E{index}::C {{ x, .. }} => x.a, _ => 3,
    }};"
                ),
                5 => writeln!(
                    out,
                    "    let v{name} = 'l{index}_{name}: loop {{ while true {{ break 'l{index}_{name} a; }} }};"
                ),
                6 => writeln!(
                    out,
                    "    'l{index}_{name}: for i in {name}..=a {{ for j in i..a {{ if j == {index} {{ continue 'l{index}_{name}; }} }} }}"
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

/// What `crust` prints for a project. `threads` is `None` for the number that it chooses itself.
fn run(project: &Path, args: &[&str], threads: Option<&str>) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crust"));
    command.current_dir(project).args(args).env_remove("CRUST_THREADS");
    let output = command.envs(threads.map(|threads| ("CRUST_THREADS", threads))).output().unwrap();
    (output.status.code(), text(&output.stdout), text(&output.stderr))
}

fn joined(files: &[(String, String)]) -> String {
    files.iter().map(|(path, text)| format!("// {path}\n{text}\n")).collect()
}

#[test]
fn output_does_not_depend_on_threads() {
    let tests = folder("threads");
    let results = side_by_side(200, |seed| {
        let mut random = Random(seed as u64);
        let mut files = Writer::project(&mut random);
        let is_wrong = seed % 2 == 1;
        for _ in 0..if is_wrong { 1 + random.below(3) } else { 0 } {
            let chosen = random.below(files.len());
            let (path, text) = &mut files[chosen];
            if path.ends_with(".crust") {
                *text = mixed_up(&mut random, text);
            }
        }
        let project = write_files(&tests.join(seed.to_string()), &joined(&files));
        if seed % 20 == 1 {
            // This is no text, so the file can't be read.
            let path = project.join(&files.last().unwrap().0);
            fs::write(&path, [&fs::read(&path).unwrap()[..], b"// \xff"].concat()).unwrap();
        }
        // Enough of them show what the first stages do, which is also in the results of the last ones.
        let first = ["--dump=ast", "--dump=hir"].into_iter().filter(|_| seed % 5 < 2);
        let mut errors = String::new();
        for dump in first.chain(["--dump=mir", "--dump=llvm-ir"]) {
            let run = |threads| run(&project, &["check", dump], Some(threads));
            let [one, three, many] = ["1", "3", "32"].map(run);
            assert!(one == three && one == many, "{dump} of {}", project.display());
            assert!(matches!(one.0, Some(0 | 1)), "{}: {}", project.display(), one.2);
            assert!(is_wrong || one.0 == Some(0), "{}: {}", project.display(), one.2);
            errors = one.2;
            if one.0 != Some(0) && dump == "--dump=mir" {
                break;
            }
        }
        if seed % 20 == 0 {
            let build = |threads| {
                assert_eq!(run(&project, &["build"], Some(threads)).0, Some(0));
                fs::read(project.join("build/debug/example.exe")).unwrap()
            };
            assert!(build("1") == build("32"), "the program of {}", project.display());
        }
        errors
    });
    // Enough of them must have mistakes, and in different stages.
    let errors =
        |code: &str| results.iter().filter(|errors| errors.contains(&format!("error[{code}"))).count();
    let counts = ["E01", "E02", "E03"].map(errors);
    assert!(counts.iter().all(|count| *count >= 5), "{counts:?}");
}

/// Without `CRUST_THREADS`, only a large project is divided, and into other groups.
#[test]
fn a_large_project_has_the_same_output_by_default() {
    let tests = folder("threads_large");
    side_by_side(2, |seed| {
        let mut random = Random(1_000 + seed as u64);
        let mut files = Writer::project(&mut random);
        for (index, (path, text)) in files.iter_mut().enumerate() {
            if !path.starts_with("src/m") {
                continue;
            }
            for line in 0..200 {
                writeln!(text, "fn long{line}(a: i32) -> i32 {{ let b = [a; {line}]; (a * {line}, b).0 }}")
                    .unwrap();
                if seed == 1 && line % 7 == index % 7 {
                    writeln!(text, "fn wrong{line}() {{ logn{line}({line}); }}").unwrap();
                }
            }
        }
        let text = joined(&files);
        assert!(text.len() > 200_000, "{}", text.len());
        let project = write_files(&tests.join(seed.to_string()), &text);
        let [one, chosen] = [Some("1"), None].map(|threads| run(&project, &["check", "--dump=mir"], threads));
        assert!(one == chosen);
        assert_eq!(one.0, Some(seed as i32), "{}", one.2);
    });
}
