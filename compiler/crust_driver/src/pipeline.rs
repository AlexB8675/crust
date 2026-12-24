//! The stages in order, from a source file to a program.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::{fs, io};

use crust_codegen::{Input, Options, Profile, emit_ir, emit_object, visualizers};
use crust_diagnostics::{Code, Diagnostic, Diagnostics, Severity, render};
use crust_expand::Expansions;
use crust_mir::{self as mir, BuildOptions, GlobalId};
use crust_mono::Reachable;
use crust_resolve::{FnId, ModuleId};
use crust_source::{FileId, IdVec, Interner, SourceMap, Span, display_path};
use crust_syntax::Token;
use crust_syntax::ast::File;
use crust_typeck::{Layouts, TypeId, Typed, Types};

use crate::link::{LinkError, Parts, link};
use crate::project::Project;

/// How many errors and warnings are printed. Nobody reads more at once, and a broken file can have thousands.
const MOST_MESSAGES: usize = 100;

/// What all stages share during one run of the compiler.
#[derive(Default)]
pub struct Session {
    pub sources: SourceMap,
    pub names: Interner,
    pub diagnostics: Diagnostics,
    /// What the stages are done with. Freeing all the small parts of a syntax tree takes half as long as making them,
    /// and `crust check` ends soon after, so it leaves that to the system. Other commands free it before LLVM starts,
    /// which takes much longer and needs the memory.
    unused: Vec<Box<dyn Any + Send>>,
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
    /// `None` puts the program in a `build` folder, in the project or beside the source file.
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

/// Parses the file of every module that has one.
fn parse(session: &mut Session, project: &Project) -> IdVec<ModuleId, Option<File>> {
    let Session { sources, names, diagnostics, .. } = session;
    let length = |file: &Option<FileId>| file.map_or(0, |file| sources.text(file).len());
    let lexed = diagnostics.map(project.files.iter().copied(), length, |file, out| {
        let mut names = Interner::default();
        let tokens = file.map(|file| crust_syntax::lex(file, sources, &mut names, out));
        (length(&file), tokens, names)
    });
    // One file after the other, so that every name always gets the same symbol.
    let mut take_in = |(length, tokens, own)| (length, tokens, names.absorb(own));
    let lexed: Vec<(usize, Option<Vec<Token>>, _)> = lexed.into_iter().map(&mut take_in).collect();
    let parsed = diagnostics.map(
        lexed,
        |(length, ..)| *length,
        |(_, tokens, symbols), out| {
            let mut tokens = tokens?;
            tokens.iter_mut().for_each(|token| token.translate(&symbols));
            Some(crust_syntax::parse(&tokens, names, out))
        },
    );
    let mut expansions = Expansions::default();
    let mut expand = |file| crust_expand::expand(file, &mut expansions, diagnostics);
    parsed.into_iter().map(|file| file.map(&mut expand)).collect()
}

fn lower(session: &mut Session, project: &Project) -> crust_hir::Program {
    let files = parse(session, project);
    let Session { names, diagnostics, unused, .. } = session;
    let resolutions = crust_resolve::resolve(&project.tree, &files, names, diagnostics);
    let program = crust_hir::lower(&project.tree, &files, &resolutions, names, diagnostics);
    unused.push(Box::new(files));
    assert_valid(|| crust_hir::verify(&program));
    program
}

/// Finds every error in a program. Returns the program if there are none.
///
/// Type checking runs even after errors in the stages before it, so that all of them are reported at once.
pub fn check(session: &mut Session, project: &Project, profile: Profile) -> Option<Checked> {
    let hir = lower(session, project);
    let Session { names, diagnostics, unused, .. } = session;
    let typed = crust_typeck::check(&hir, names, diagnostics);
    if diagnostics.has_errors() {
        return None;
    }
    let options = BuildOptions { overflow_checks: profile == Profile::Debug };
    let mut program = mir::build(&hir, &typed, names, options);
    let Typed { types, layouts, bodies, .. } = typed;
    unused.push(Box::new((hir, bodies)));
    assert_valid(|| mir::verify(&program, &types));
    mir::check_initialized(&program, &types, names, diagnostics);
    if diagnostics.has_errors() {
        return None;
    }
    mir::simplify(&mut program);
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
    project: &Project,
    request: &BuildRequest,
    stage: Dump,
) -> Result<String, BuildError> {
    match stage {
        Dump::Ast => return Ok(print_files(session, project)),
        Dump::Hir => return Ok(crust_hir::print_hir(&lower(session, project), &session.names)),
        Dump::Mir | Dump::MirGraph | Dump::LlvmIr => {}
    }
    let checked = check(session, project, request.profile).ok_or(BuildError::Program)?;
    match stage {
        Dump::Mir => Ok(mir::print_mir(&checked.program, &checked.types, &session.names)),
        Dump::MirGraph => Ok(mir::print_graph(&checked.program, &checked.types, &session.names)),
        _ => generate(session, project, &checked, request, |input, options| {
            emit_ir(input, &options).map_err(tool)
        }),
    }
}

/// Prints the syntax trees of all files. If there are several, the path of each stands in front.
fn print_files(session: &mut Session, project: &Project) -> String {
    let files = parse(session, project);
    let mut out = String::new();
    for (module, file) in files.iter_enumerated() {
        let (Some(parsed), Some(file)) = (file, project.files[module]) else { continue };
        if files.len() > 1 {
            let space = if out.is_empty() { "" } else { "\n" };
            out += &format!("{space}// {}\n", session.sources.display_path(file));
        }
        out += &crust_syntax::print_ast(parsed, &session.names);
    }
    out
}

/// Builds a program and returns where it is.
pub fn build(
    session: &mut Session,
    project: &Project,
    request: &BuildRequest,
) -> Result<PathBuf, BuildError> {
    let checked = check(session, project, request.profile).ok_or(BuildError::Program)?;
    let temporary =
        TemporaryFolder::new().map_err(|error| tool(format!("can't make a temporary folder: {error}")))?;
    let [object, rules] = ["program.obj", "program.natvis"].map(|name| temporary.0.join(name));
    generate(session, project, &checked, request, |input, options| {
        fs::write(&rules, visualizers(input)).map_err(tool)?;
        emit_object(input, &Options { debug_info: true, ..options }, &object).map_err(tool)
    })?;

    let output = output_path(project, &session.sources, request)?;
    let functions = checked.program.fns.iter().filter(|function| function.is_extern);
    let functions = functions.map(|function| (session.names.get(function.name.name), function.name.span));
    let parts = Parts {
        object: &object,
        visualizers: &rules,
        is_optimized: request.profile == Profile::Release,
        libraries: &project.linked,
        functions: functions.collect(),
    };
    match link(&parts, &temporary.0, output.file_name().unwrap_or_default()) {
        Ok(program) => replace(&program, &output).map(|()| output).map_err(tool),
        Err(LinkError::Program(errors)) => {
            errors.into_iter().for_each(|error| session.diagnostics.push(error));
            Err(BuildError::Program)
        }
        Err(LinkError::Other(problem)) => Err(tool(problem)),
    }
}

/// Puts a finished program and its `.pdb` in their places. If that fails, the old ones stay, and still belong to each
/// other. Somebody who starts the program meanwhile gets a whole one.
fn replace(new: &Path, output: &Path) -> Result<(), String> {
    let [info, made_info] = [output, new].map(|program| program.with_extension("pdb"));
    let beside = |path: &Path, state: &str| {
        let mut beside = path.as_os_str().to_owned();
        beside.push(format!(".{state}{}", std::process::id()));
        PathBuf::from(beside)
    };
    let [new_output, new_info, old_info] =
        [(output, "new"), (&info, "new"), (&info, "old")].map(|(path, state)| beside(path, state));
    let failed = |path: &Path, reason: &'static str| {
        let path = display_path(path);
        move |error: io::Error| format!("can't replace `{path}`{reason}: {error}")
    };
    let (in_use, running) = (", a debugger may still be using it", ", it may still be running");
    let swap = || {
        // Moving a file from another folder isn't enough. It would keep the rights of that folder, and it can't leave
        // its drive.
        fs::copy(new, &new_output).map_err(failed(output, ""))?;
        fs::copy(&made_info, &new_info).map_err(failed(&info, ""))?;
        let had_info = match fs::rename(&info, &old_info) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(failed(&info, in_use)(error));
            }
            result => result.is_ok(),
        };
        let result = fs::rename(&new_info, &info)
            .map_err(failed(&info, in_use))
            .and_then(|()| fs::rename(&new_output, output).map_err(failed(output, running)));
        if result.is_err() {
            _ = if had_info { fs::rename(&old_info, &info) } else { fs::remove_file(&info) };
        }
        result
    };
    let result = swap();
    for file in [new_output, new_info, old_info] {
        _ = fs::remove_file(file);
    }
    result
}

/// An error that isn't in the program.
pub fn tool(problem: impl ToString) -> BuildError {
    BuildError::Tool(problem.to_string())
}

/// Hands everything that `main` needs to code generation.
fn generate<T>(
    session: &mut Session,
    project: &Project,
    checked: &Checked,
    request: &BuildRequest,
    emit: impl FnOnce(&Input, Options) -> Result<T, BuildError>,
) -> Result<T, BuildError> {
    if project.is_library {
        let name = project.name.display();
        return Err(tool(format!("`{name}` is a library, which can only be checked")));
    }
    session.unused.clear();
    let Checked { program, types, layouts } = checked;
    let main =
        find_main(checked, project.main_file(), &mut session.diagnostics).ok_or(BuildError::Program)?;
    let Reachable { functions, globals } = crust_mono::reachable(program, main);
    check_size(checked, &globals, &mut session.diagnostics).ok_or(BuildError::Program)?;
    let (names, sources) = (&session.names, &session.sources);
    let (functions, globals) = (&functions, &globals);
    let input = Input { program, functions, globals, types, layouts, names, sources };
    let BuildRequest { profile, assume_alias, .. } = *request;
    emit(&input, Options { profile, cpu: request.cpu.clone(), assume_alias, debug_info: false })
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
fn output_path(
    project: &Project,
    sources: &SourceMap,
    request: &BuildRequest,
) -> Result<PathBuf, BuildError> {
    let mut name = project.name.clone();
    name.push(".exe");
    let mut output = match &request.output {
        None => {
            let folder = if request.profile == Profile::Debug { "debug" } else { "release" };
            project.build.join(folder).join(name)
        }
        Some(path) if path.is_dir() || display_path(path).ends_with('/') => path.join(name),
        Some(path) => path.clone(),
    };
    if output.extension().is_none() {
        output.set_extension("exe");
    }
    let info = output.with_extension("pdb");
    if output.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("pdb")) {
        let shown = display_path(&output);
        return Err(tool(format!(
            "can't call the program `{shown}`, since its debug information gets that name"
        )));
    }
    for (file, what) in [(&output, "program"), (&info, "debug information")] {
        let Ok(found) = fs::canonicalize(file) else { continue };
        let is_found = |path: &Path| fs::canonicalize(path).is_ok_and(|path| path == found);
        let shown = display_path(file);
        if found.is_dir() {
            return Err(tool(format!("can't write the {what}, since `{shown}` is a folder")));
        }
        if sources.real_paths().any(is_found) {
            return Err(tool(format!("`{shown}` would replace the source file")));
        }
        // Others are only names, which the linker finds elsewhere.
        let mut files = project.linked.iter().map(|library| Path::new(&library.argument));
        if files.any(|path| path.is_absolute() && is_found(path)) {
            return Err(tool(format!("`{shown}` would replace a library that the program needs")));
        }
    }
    if let Some(folder) = output.parent() {
        fs::create_dir_all(folder)
            .map_err(|error| tool(format!("can't make the folder `{}`: {error}", display_path(folder))))?;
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
