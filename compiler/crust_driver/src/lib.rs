//! Runs the stages of the compiler in order. `crust_driver::run` is the whole `crust` command.
//!
//! See `docs/compiler/overview.md`.

mod cli;
mod libraries;
mod link;
mod manifest;
mod pipeline;
mod project;
mod replace;
mod temporary;

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use crust_source::display_path;

pub use cli::{Action, Command, Compile, USAGE};
pub use libraries::LinkedLibrary;
pub use link::{LinkError, link};
pub use pipeline::{BuildError, BuildRequest, Checked, Dump, Session, build, check, dump};
pub use project::{Project, open};

/// The program has errors.
const EXIT_ERRORS: i32 = 1;
/// The command was used the wrong way, or something outside the program failed.
const EXIT_FAILURE: i32 = 2;

/// Runs the command with these arguments, and returns its exit code.
pub fn run(args: impl IntoIterator<Item = OsString>) -> i32 {
    match cli::parse(args) {
        Ok(Command::Help) => print(USAGE),
        Ok(Command::Version) => print(concat!("crust ", env!("CARGO_PKG_VERSION"), "\n")),
        Ok(Command::Explain(code)) => print(code.explanation()),
        Ok(Command::Compile(compile)) => return run_compiler(&compile),
        Err(problem) => return fail(&format!("{problem}\n\n{USAGE}")),
    }
    0
}

fn run_compiler(compile: &Compile) -> i32 {
    let mut session = Session::default();
    let program = open(&mut session, compile.path.as_deref())
        .and_then(|project| run_stages(&mut session, &project, compile));
    let has_errors = session.diagnostics.has_errors();
    print_error(&session.take_messages());
    if compile.action == Action::Run {
        // The program can run for a long time.
        drop(session);
    } else {
        // The system takes back all memory at once.
        std::mem::forget(session);
    }
    match program {
        Err(BuildError::Tool(problem)) => fail(&problem),
        _ if has_errors => EXIT_ERRORS,
        Ok(Some(program)) if compile.action == Action::Run => start(&program),
        Ok(Some(program)) => {
            print_error(&format!("built {}\n", display_path(&program)));
            0
        }
        _ => 0,
    }
}

/// Does what the command says, and returns the program that was built, if that was wanted.
fn run_stages(
    session: &mut Session,
    project: &Project,
    compile: &Compile,
) -> Result<Option<PathBuf>, BuildError> {
    let request = &compile.request;
    match (compile.dump, compile.action) {
        (Some(stage), _) => print(&dump(session, project, request, stage)?),
        (None, Action::Check) => {
            // What it finds is in the session. The rest isn't worth freeing, since `crust` ends now.
            std::mem::forget(check(session, project, request.profile));
        }
        (None, Action::Build | Action::Run) => return build(session, project, request).map(Some),
    }
    Ok(None)
}

/// Runs a program that was built, and returns its exit code.
fn start(program: &Path) -> i32 {
    // Without a folder in front, Windows would look for a program with this name everywhere.
    match std::path::absolute(program).and_then(|path| Process::new(path).status()) {
        // Only a signal ends a program without a code, which Windows doesn't have.
        Ok(status) => status.code().unwrap_or(EXIT_FAILURE),
        Err(error) => fail(&format!("can't run `{}`: {error}", display_path(program))),
    }
}

fn fail(problem: &str) -> i32 {
    print_error(&format!("error: {}\n", problem.trim_end()));
    EXIT_FAILURE
}

/// Unlike `print!`, this doesn't mind if the reader is gone, as in `crust explain E0300 | head -1`.
fn print(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

fn print_error(text: &str) {
    let _ = std::io::stderr().write_all(text.as_bytes());
}
