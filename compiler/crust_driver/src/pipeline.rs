//! The stages in order, from a source file to a program.

use std::path::{Path, PathBuf};
use std::{fs, io};

use crust_codegen::{Input, Options, Profile, emit_ir, emit_object};
use crust_diagnostics::{Code, Diagnostic, Diagnostics, Severity, render};
use crust_expand::Expanded;
use crust_mir::{self as mir, BuildOptions, GlobalId};
use crust_mono::Reachable;
use crust_resolve::FnId;
use crust_source::{FileId, Interner, SourceMap, Span};
use crust_typeck::{Layouts, TypeId, Typed, Types};

use crate::link;

/// How many errors and warnings are printed. Nobody reads more at once, and a broken file can have thousands.
const MOST_MESSAGES: usize = 100;

/// What all stages share during one run of the compiler.
#[derive(Default)]
pub struct Session {
    pub sources: SourceMap,
    pub names: Interner,
    pub diagnostics: Diagnostics,
}

/// A program without errors.
pub struct Checked {
    pub program: mir::Program,
    pub types: Types,
    pub layouts: Layouts,
}

/// The stages whose result can be printed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dump {
    Ast,
    Hir,
    Mir,
    MirGraph,
    LlvmIr,
}

#[derive(Debug)]
pub struct BuildRequest {
    pub profile: Profile,
    pub cpu: String,
    /// Whether the aliasing rule is switched off.
    pub assume_alias: bool,
    /// `None` puts the program in a `build` folder beside the source file.
    pub output: Option<PathBuf>,
}

#[derive(Debug)]
pub enum BuildError {
    /// The program has errors, which are in the session.
    Program,
    /// Something else failed, for the reason given.
    Tool(String),
}

impl Session {
    /// Reads a source file. The error says why that isn't possible.
    pub fn read(&mut self, path: &Path) -> Result<FileId, String> {
        let name = path.display();
        let bytes = fs::read(path).map_err(|error| format!("can't read `{name}`: {error}"))?;
        if u32::try_from(bytes.len()).is_err() {
            return Err(format!("can't read `{name}`: source files must be smaller than 4 GB"));
        }
        let text = String::from_utf8(bytes).map_err(|error| {
            let valid = &error.as_bytes()[..error.utf8_error().valid_up_to()];
            let line = valid.iter().filter(|byte| **byte == b'\n').count() + 1;
            format!("can't read `{name}`: line {line} is not UTF-8 text")
        })?;
        Ok(self.sources.add(path.into(), text))
    }

    /// Takes the errors and warnings found so far, as text that is empty if there are none. Only the first
    /// [`MOST_MESSAGES`] are written out, and errors before warnings if there are more.
    pub fn take_messages(&mut self) -> String {
        let mut found = std::mem::take(&mut self.diagnostics).into_sorted();
        if found.is_empty() {
            return String::new();
        }
        if found.len() > MOST_MESSAGES {
            found.sort_by_key(|message| message.code.severity());
        }
        let shown = found.iter().take(MOST_MESSAGES);
        let mut text: String = shown.map(|message| render(message, &self.sources) + "\n").collect();
        let counts = [Severity::Error, Severity::Warning].into_iter().filter_map(|severity| {
            let count = found.iter().filter(|message| message.code.severity() == severity).count();
            let plural = if count == 1 { "" } else { "s" };
            (count > 0).then(|| format!("{count} {}{plural}", severity.name()))
        });
        text += &counts.collect::<Vec<_>>().join(", ");
        if found.len() > MOST_MESSAGES {
            text += &format!(", of which the first {MOST_MESSAGES} are shown");
        }
        text + "\n"
    }
}

fn parse(session: &mut Session, file: FileId) -> Expanded {
    let Session { sources, names, diagnostics } = session;
    let tokens = crust_syntax::lex(file, sources, names, diagnostics);
    crust_expand::expand(crust_syntax::parse(&tokens, names, diagnostics), diagnostics)
}

fn lower(session: &mut Session, file: FileId) -> crust_hir::Program {
    let expanded = parse(session, file);
    let Session { names, diagnostics, .. } = session;
    let resolutions = crust_resolve::resolve(&expanded.file, names, diagnostics);
    let program = crust_hir::lower(&expanded, &resolutions, names, diagnostics);
    assert_valid(|| crust_hir::verify(&program));
    program
}

/// Finds every error in a file. Returns the program if there are none.
///
/// Type checking runs even after errors in the stages before it, so that all of them are reported at once.
pub fn check(session: &mut Session, file: FileId, profile: Profile) -> Option<Checked> {
    let hir = lower(session, file);
    let Session { names, diagnostics, .. } = session;
    let typed = crust_typeck::check(&hir, names, diagnostics);
    if diagnostics.has_errors() {
        return None;
    }
    let options = BuildOptions { overflow_checks: profile == Profile::Debug };
    let mut program = mir::build(&hir, &typed, options);
    let Typed { types, layouts, .. } = typed;
    assert_valid(|| mir::verify(&program, &types));
    mir::check_initialized(&program, &types, names, diagnostics);
    if diagnostics.has_errors() {
        return None;
    }
    program.fns.iter_mut().filter_map(|function| function.body.as_mut()).for_each(mir::simplify);
    assert_valid(|| mir::verify(&program, &types));
    Some(Checked { program, types, layouts })
}

/// In debug builds of the compiler, stops if a stage has broken its own rules.
fn assert_valid(verify: impl FnOnce() -> Result<(), String>) {
    if cfg!(debug_assertions)
        && let Err(problem) = verify()
    {
        panic!("the compiler made an invalid program: {problem}");
    }
}

/// Runs the stages up to the one given, and prints its result. The syntax tree and the HIR can be printed
/// even if the program has errors.
pub fn dump(
    session: &mut Session,
    file: FileId,
    request: &BuildRequest,
    stage: Dump,
) -> Result<String, BuildError> {
    match stage {
        Dump::Ast => return Ok(crust_syntax::print_ast(&parse(session, file).file, &session.names)),
        Dump::Hir => return Ok(crust_hir::print_hir(&lower(session, file), &session.names)),
        Dump::Mir | Dump::MirGraph | Dump::LlvmIr => {}
    }
    let checked = check(session, file, request.profile).ok_or(BuildError::Program)?;
    match stage {
        Dump::Mir => Ok(mir::print_mir(&checked.program, &checked.types, &session.names)),
        Dump::MirGraph => Ok(mir::print_graph(&checked.program, &checked.types, &session.names)),
        _ => generate(session, file, &checked, request, emit_ir),
    }
}

/// Builds a program and returns where it is.
pub fn build(session: &mut Session, file: FileId, request: &BuildRequest) -> Result<PathBuf, BuildError> {
    let checked = check(session, file, request.profile).ok_or(BuildError::Program)?;
    let temporary =
        TemporaryFolder::new().map_err(|error| tool(format!("can't make a temporary folder: {error}")))?;
    let object = temporary.0.join("program.obj");
    generate(session, file, &checked, request, |input, options| emit_object(input, options, &object))?;

    let output = output_path(session.sources.path(file), request)?;
    link(&object, &output).map_err(tool)?;
    Ok(output)
}

fn tool(problem: impl ToString) -> BuildError {
    BuildError::Tool(problem.to_string())
}

/// Hands everything that `main` needs to code generation.
fn generate<T>(
    session: &mut Session,
    file: FileId,
    checked: &Checked,
    request: &BuildRequest,
    emit: impl FnOnce(&Input, &Options) -> Result<T, crust_codegen::CodegenError>,
) -> Result<T, BuildError> {
    let Checked { program, types, layouts } = checked;
    let main = find_main(checked, file, &mut session.diagnostics).ok_or(BuildError::Program)?;
    let Reachable { functions, globals } = crust_mono::reachable(program, main);
    check_size(checked, &globals, &mut session.diagnostics).ok_or(BuildError::Program)?;
    let (names, sources) = (&session.names, &session.sources);
    let (functions, globals) = (&functions, &globals);
    let input = Input { program, functions, globals, types, layouts, names, sources };
    let BuildRequest { profile, assume_alias, .. } = *request;
    emit(&input, &Options { profile, cpu: request.cpu.clone(), assume_alias }).map_err(tool)
}

/// Only programs need a `main`, so this isn't part of `check`.
fn find_main(checked: &Checked, file: FileId, out: &mut Diagnostics) -> Option<FnId> {
    let Some(main) = checked.program.main else {
        let start = Span::new(file, 0, 0);
        let error = Diagnostic::error(Code::E0205, start, "this program has no `main` function");
        out.push(error.help("add `fn main() { }`, where the program starts"));
        return None;
    };
    let function = &checked.program.fns[main];
    let returns = function.signature.ret;
    if function.signature.params.is_empty() && matches!(returns, TypeId::UNIT | TypeId::I32) {
        return Some(main);
    }
    let error = Diagnostic::error(Code::E0206, function.name.span, "`main` has the wrong signature");
    out.push(error.help("write `fn main()` or `fn main() -> i32`"));
    None
}

/// The most bytes that the global variables and constants of a program can have together. Windows only loads programs
/// with less than 1,996,488,704 bytes, and the code needs room too.
const MAX_GLOBALS: u64 = 1_900_000_000;

/// Windows can't load a larger program, so it's better not to generate one.
fn check_size(checked: &Checked, globals: &[GlobalId], out: &mut Diagnostics) -> Option<()> {
    let size = |id: &GlobalId| checked.layouts.of(checked.program.global(*id).ty).size;
    let total = globals.iter().map(size).fold(0, u64::saturating_add);
    let largest = globals.iter().max_by_key(|id| size(id)).filter(|_| total > MAX_GLOBALS);
    let Some(largest) = largest else { return Some(()) };
    let message = format!("the global variables and constants of this program take {total} bytes");
    let error = Diagnostic::error(Code::E0312, checked.program.global(*largest).name.span, message);
    let error = error.label(format!("this is the largest one, with {} bytes", size(largest)));
    out.push(
        error.help(format!("a program has room for {MAX_GLOBALS} bytes; use `malloc` for so much memory")),
    );
    None
}

/// Decides where the program goes, and makes the folder for it.
fn output_path(source: &Path, request: &BuildRequest) -> Result<PathBuf, BuildError> {
    let mut output = request.output.clone().unwrap_or_else(|| {
        let folder = if request.profile == Profile::Debug { "debug" } else { "release" };
        let mut name = source.file_stem().unwrap_or_default().to_os_string();
        name.push(".exe");
        source.with_file_name("build").join(folder).join(name)
    });
    if output.extension().is_none() {
        output.set_extension("exe");
    }
    if let (Ok(output), Ok(source)) = (fs::canonicalize(&output), fs::canonicalize(source))
        && output == source
    {
        return Err(tool(format!("`{}` would replace the source file", output.display())));
    }
    if let Some(folder) = output.parent() {
        fs::create_dir_all(folder)
            .map_err(|error| tool(format!("can't make the folder `{}`: {error}", folder.display())))?;
    }
    Ok(output)
}

/// A folder that is removed again when this value goes away.
struct TemporaryFolder(PathBuf);

impl TemporaryFolder {
    fn new() -> io::Result<Self> {
        let mut number = 0;
        loop {
            let folder = std::env::temp_dir().join(format!("crust-{}-{number}", std::process::id()));
            match fs::create_dir(&folder) {
                Ok(()) => return Ok(Self(folder)),
                // Left over from an earlier process with the same number.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for TemporaryFolder {
    fn drop(&mut self) {
        // Nothing depends on this, and the system cleans up its temporary folder too.
        let _ = fs::remove_dir_all(&self.0);
    }
}
