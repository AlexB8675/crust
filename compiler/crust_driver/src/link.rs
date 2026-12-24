//! Turns an object file into a program, with the linker of Visual Studio.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::{fs, io};

use crust_diagnostics::{Code, Diagnostic};
use crust_source::Span;

use crate::libraries::LinkedLibrary;

/// Windows programs can't open a file whose path has more letters, unless they are made for it.
const LONGEST_PATH: usize = 259;

/// Why linking failed.
#[derive(Debug)]
pub enum LinkError {
    /// The mistakes in the program that are the reason.
    Program(Vec<Diagnostic>),
    /// Something else, ready to be shown.
    Other(String),
}

/// What goes into a program.
pub struct Parts<'a> {
    pub object: &'a Path,
    /// How Visual Studio shows the values of the program, as a `.natvis` file.
    pub visualizers: &'a Path,
    pub is_optimized: bool,
    pub libraries: &'a [LinkedLibrary],
    /// The C functions that the program declares, and where.
    pub functions: Vec<(&'a str, Span)>,
}

/// Links an object file with C libraries, the standard one included. The program is made in `folder`, which is for
/// temporary files, and gets the name `name`. Returns where it is. What debuggers need is beside it, in a file whose name
/// ends with `.pdb`.
pub fn link(parts: &Parts, folder: &Path, name: &OsStr) -> Result<PathBuf, LinkError> {
    let Some(tool) = find_msvc_tools::find_tool("x86_64", "link.exe") else {
        let problem = "the linker of Visual Studio was not found; install its C++ build tools";
        return Err(LinkError::Other(problem.into()));
    };
    let failed = |error: io::Error| LinkError::Other(format!("can't start the linker: {error}"));
    // It looks for libraries where it is started first, which must not change what is built. So this folder is empty.
    let start = folder.join("linked");
    fs::create_dir(&start).map_err(failed)?;
    let program = start.join(name);
    let paths = [
        ("/out:", &*program),
        ("/pdb:", &program.with_extension("pdb")),
        ("/natvis:", parts.visualizers),
        ("", parts.object),
    ];
    let paths = paths.map(|(option, path)| {
        let mut argument = OsString::from(option);
        argument.push(path);
        argument
    });
    // There can be more libraries than a command line has room for.
    let libraries = parts.libraries.iter().map(|library| &*library.argument);
    let arguments: Vec<&OsStr> = paths.iter().map(|path| &**path).chain(libraries).collect();
    let list = folder.join("arguments.txt");
    fs::write(&list, argument_file(&arguments)).map_err(failed)?;
    let mut list_argument = OsString::from("@");
    list_argument.push(list);
    let result = tool
        .to_command()
        .current_dir(&start)
        // They have options for the linker, and the program shouldn't depend on where it is built.
        .env_remove("LINK")
        .env_remove("_LINK_")
        // `/Brepro` keeps the time out of the program, so that every build gives the same file.
        .args(["/nologo", "/Brepro", "/subsystem:console", "/defaultlib:libcmt"])
        // The program only has the name of the `.pdb`, which debuggers look for beside it.
        .args(["/debug", "/pdbaltpath:%_PDB%", "/incremental:no", "/opt:ref"])
        .arg(if parts.is_optimized { "/opt:icf" } else { "/opt:noicf" })
        .arg(list_argument)
        .output()
        .map_err(failed)?;
    if result.status.success() {
        return Ok(program);
    }
    let details = decode(&result.stdout) + &decode(&result.stderr);
    let errors = explain(&details, parts);
    if errors.is_empty() {
        return Err(LinkError::Other(format!("linking failed\n{}", details.trim())));
    }
    Err(LinkError::Program(errors))
}

/// A file with one argument in each line. The linker reads it as UTF-16 if it starts with this mark.
fn argument_file(arguments: &[&OsStr]) -> Vec<u8> {
    let lines: String = arguments.iter().map(|argument| format!("\"{}\"\n", argument.display())).collect();
    std::iter::once(0xfeff).chain(lines.encode_utf16()).flat_map(u16::to_le_bytes).collect()
}

/// The output of the linker as text. It uses the code page of the system, where only ASCII is always the same, so
/// other letters become `U+FFFD`.
fn decode(output: &[u8]) -> String {
    let replace = |byte: &u8| if byte.is_ascii() { char::from(*byte) } else { char::REPLACEMENT_CHARACTER };
    std::str::from_utf8(output).map_or_else(|_| output.iter().map(replace).collect(), String::from)
}

/// Finds the mistakes in the program that the linker complains about. Its text depends on the language of Visual Studio,
/// but not the numbers in it.
fn explain(details: &str, parts: &Parts) -> Vec<Diagnostic> {
    let mut functions: Vec<&(&str, Span)> = Vec::new();
    let mut libraries: Vec<(&LinkedLibrary, &str)> = Vec::new();
    for line in details.lines() {
        let Some(number) = line.split(|c: char| !c.is_ascii_alphanumeric()).find(|word| is_number(word))
        else {
            continue;
        };
        match number {
            // The first name is that of the missing function, the second one that of a function which uses it.
            "LNK2001" | "LNK2019" => {
                let mut words = line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_');
                let missing =
                    words.find_map(|word| parts.functions.iter().find(|(function, _)| *function == word));
                functions
                    .extend(missing.filter(|(name, _)| functions.iter().all(|(known, _)| known != name)));
            }
            // A warning.
            _ if number.starts_with("LNK4") => {}
            _ => {
                let found = parts.libraries.iter().find(|library| is_about(line, &library.argument));
                libraries.extend(found.map(|library| (library, number)));
            }
        }
    }
    let functions = functions.into_iter().map(|(name, declared)| missing_function(name, *declared));
    libraries.into_iter().map(|(library, number)| wrong_library(library, number)).chain(functions).collect()
}

/// Whether this is something like `LNK1181`.
fn is_number(word: &str) -> bool {
    word.strip_prefix("LNK").is_some_and(|number| number.bytes().all(|byte| byte.is_ascii_digit()))
}

/// Whether an error of the linker is about this library. It is either in quotes, with the ending that the linker has
/// added, or at the start of the line, with a whole path and maybe a part in parentheses.
fn is_about(line: &str, library: &OsStr) -> bool {
    let line = comparable(line);
    let library = comparable(&library.display().to_string());
    if ["", ".obj", ".lib"].iter().any(|ending| line.contains(&format!("'{library}{ending}'"))) {
        return true;
    }
    let start = line.split(" : ").next().unwrap_or_default();
    let start = start.split_once(".lib(").map_or(start.to_string(), |(path, _)| format!("{path}.lib"));
    start == library || start.ends_with(&format!("\\{library}"))
}

/// A text without what the linker can write in another way: upper case, and letters that aren't ASCII.
fn comparable(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii() && c != '?' {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('?') {
            out.push('?');
        }
    }
    out
}

fn wrong_library(library: &LinkedLibrary, number: &str) -> Diagnostic {
    let name = library.argument.display().to_string();
    let error = Diagnostic::error(Code::E0210, library.listed, format!("can't link with `{name}`"));
    let is_missing = matches!(number, "LNK1104" | "LNK1181");
    let error = error.label(match number {
        _ if is_missing && name.chars().count() > LONGEST_PATH => {
            format!("the linker can't open paths with more than {LONGEST_PATH} letters")
        }
        _ if is_missing => "the linker can't find it".into(),
        "LNK1106" | "LNK1107" | "LNK1127" | "LNK1136" => "the linker can't read it".into(),
        "LNK1112" => "it is for another kind of processor than x64".into(),
        _ => format!("the linker can't use it ({number})"),
    });
    match Path::new(&library.argument).extension() {
        None if is_missing => error.help(format!("write `{name}.lib`")),
        _ => error,
    }
}

fn missing_function(name: &str, declared: Span) -> Diagnostic {
    Diagnostic::error(Code::E0212, declared, format!("the C function `{name}` doesn't exist"))
        .label("no library has it")
        .help("check its name, or add its library to `link` in the `crust.toml`")
}

#[cfg(test)]
mod tests {
    use crust_source::{FileId, Id};

    use super::*;

    #[test]
    fn finds_what_the_linker_complains_about() {
        let span = |index| Span::new(FileId::from_index(0), index, index + 1);
        let names = ["user32.lib", "my_user32.lib", "helper", "D:\\größe\\a?b.lib", "D:\\x y\\Old.lib"];
        let libraries: Vec<_> = (0..)
            .zip(names)
            .map(|(index, name)| LinkedLibrary { argument: name.into(), listed: span(index) })
            .collect();
        let functions = vec![("first", span(10)), ("second", span(11))];
        let (object, visualizers) = (Path::new("program.obj"), Path::new("program.natvis"));
        let parts = Parts { object, visualizers, is_optimized: false, libraries: &libraries, functions };
        for (line, want) in [
            ("LINK : fatal error LNK1181: cannot open input file 'my_user32.lib'", Some(1)),
            ("LINK : fatal error LNK1181: cannot open input file 'USER32.LIB'", Some(0)),
            (
                "LINK : fatal error LNK1181: Eingabedatei 'helper.obj' kann nicht ge\u{fffd}ffnet werden",
                Some(2),
            ),
            ("LINK : fatal error LNK1104: cannot open file 'D:\\gr\u{fffd}\u{fffd}e\\a?b.lib'", Some(3)),
            ("D:\\x y\\old.lib : fatal error LNK1107: invalid or corrupt file: cannot read at 0x12", Some(4)),
            (
                "C:\\sdk\\user32.lib(a.obj) : fatal error LNK1112: module machine type 'x86' conflicts",
                Some(0),
            ),
            ("LINK : fatal error LNK1104: cannot open file 'libcmt.lib'", None),
            ("user32.lib(a.obj) : warning LNK4099: PDB 'a.pdb' was not found", None),
            (
                "program.obj : error LNK2019: unresolved external symbol second referenced in function crust.a::first",
                Some(11),
            ),
            ("program.obj : error LNK2001: unresolved external symbol first", Some(10)),
            (
                "user32.lib(a.obj) : error LNK2019: unresolved external symbol other referenced in function b",
                None,
            ),
            ("a.exe : fatal error LNK1120: 1 unresolved externals", None),
        ] {
            let found = explain(&format!("one\n{line}\n{line}"), &parts);
            let places: Vec<_> = found.iter().map(|error| error.primary.span.start).collect();
            match want {
                Some(place) => {
                    assert!(places.iter().all(|found| *found == place) && !places.is_empty(), "{line}")
                }
                None => assert_eq!(places, [], "{line}"),
            }
        }
    }

    #[test]
    fn arguments_can_have_any_letters() {
        let file = argument_file(&[OsStr::new("größe x"), OsStr::new("b")]);
        let units: Vec<u16> = file.chunks(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).collect();
        assert_eq!(String::from_utf16(&units).unwrap(), "\u{feff}\"größe x\"\n\"b\"\n");
    }
}
