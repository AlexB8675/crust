//! Generates machine code with LLVM. No other crate uses LLVM.
//!
//! See `docs/compiler/codegen.md`.

mod aliasing;
mod calls;
mod constants;
mod debug_info;
mod function;
mod llvm;
mod memory;
mod runtime;
#[cfg(test)]
mod tests;
mod type_names;
mod visualizers;

use std::fmt;
use std::path::Path;

use crust_mir::{self as mir, GlobalId, Summaries};
use crust_resolve::FnId;
use crust_source::{IdVec, Interner, SourceMap};
use crust_typeck::{Layouts, Types};

use aliasing::Rule;
use constants::Globals;
use debug_info::DebugInfo;
use llvm::Session;
pub use llvm::llvm_version;
use runtime::Runtime;
pub use visualizers::visualizers;

/// The processor that programs are built for by default: any x86-64 with AVX2.
pub const DEFAULT_CPU: &str = "x86-64-v3";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    /// Builds fast, without optimizing. The program checks itself while it runs.
    Debug,
    /// A release build that checks itself like a debug build.
    Dev,
    /// Optimizes as much as LLVM can, and trusts the program to make no mistakes.
    Release,
}

impl Profile {
    pub fn name(self) -> &'static str {
        match self {
            Profile::Debug => "debug",
            Profile::Dev => "dev",
            Profile::Release => "release",
        }
    }

    pub fn is_optimized(self) -> bool {
        self != Profile::Debug
    }

    /// Whether the program panics when an integer overflows, an index is out of range, and the like.
    pub fn has_checks(self) -> bool {
        self != Profile::Release
    }
}

pub struct Options {
    pub profile: Profile,
    pub cpu: String,
    /// Whether every pointer parameter counts as one with an `alias`.
    pub assume_alias: bool,
    /// Whether to describe the program to debuggers. The code stays the same, except that debug builds store the
    /// addresses of parameters in memory.
    pub debug_info: bool,
}

/// A program that has passed every check.
pub struct Input<'a> {
    pub program: &'a mir::Program,
    /// The functions to generate, `main` first.
    pub functions: &'a [FnId],
    /// The global variables to generate, and the constants that are in memory.
    pub globals: &'a [GlobalId],
    pub types: &'a Types,
    pub layouts: &'a Layouts,
    pub names: &'a Interner,
    pub sources: &'a SourceMap,
}

impl Input<'_> {
    /// The function where the program starts.
    fn main(&self) -> FnId {
        self.functions[0]
    }
}

#[derive(Debug)]
pub enum CodegenError {
    /// LLVM refused, for the reason given.
    Llvm(String),
    /// The object file couldn't be written.
    Io(std::io::Error),
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodegenError::Llvm(message) => f.write_str(message),
            CodegenError::Io(error) => write!(f, "can't write the object file: {error}"),
        }
    }
}

impl std::error::Error for CodegenError {}

/// Generates an object file for the linker.
pub fn emit_object(input: &Input, options: &Options, path: &Path) -> Result<(), CodegenError> {
    let object = generate(input, options)?.object()?;
    std::fs::write(path, object).map_err(CodegenError::Io)
}

/// Generates LLVM IR as text, after the optimizations.
pub fn emit_ir(input: &Input, options: &Options) -> Result<String, CodegenError> {
    Ok(generate(input, options)?.ir())
}

fn generate(input: &Input, options: &Options) -> Result<Session, CodegenError> {
    let session = Session::new(options)?;
    write_program(&session, input, options);
    session.verify()?;
    session.optimize(options.profile)?;
    Ok(session)
}

/// Writes the whole program into the module of the session.
fn write_program(session: &Session, input: &Input, options: &Options) {
    // Without the rule, it doesn't matter where pointers come from.
    let needed = if options.assume_alias { &[] } else { input.functions };
    let summaries = Summaries::compute(input.program, input.types, input.layouts, needed);
    let rule = |id: FnId| if options.assume_alias { Rule::Nothing } else { Rule::of(id, input, &summaries) };
    let mut functions: IdVec<FnId, _> = input.program.fns.iter().map(|_| None).collect();
    for id in input.functions {
        functions[*id] = Some(calls::declare(session, input, *id, rule(*id)));
    }
    let globals = constants::define(session, input);
    let mut debug_info = options.debug_info.then(|| DebugInfo::new(session, input, options.profile));
    if let Some(debug_info) = &mut debug_info {
        input.globals.iter().for_each(|id| debug_info.global(*id, globals[id]));
    }
    let runtime = Runtime::default();
    let mut module = Module { session, input, functions, globals, runtime, debug_info };
    for id in input.functions {
        if let Some(body) = &input.program.fns[*id].body {
            let summaries = (rule(*id) == Rule::Scopes).then_some(&summaries);
            function::define(&mut module, *id, body, summaries);
        }
    }
    module.runtime.define(session);
    if let Some(debug_info) = module.debug_info {
        debug_info.finish();
    }
}

/// What the functions of a program share while they are generated.
struct Module<'a> {
    session: &'a Session,
    input: &'a Input<'a>,
    functions: IdVec<FnId, Option<llvm::Function>>,
    globals: Globals,
    runtime: Runtime,
    debug_info: Option<DebugInfo<'a>>,
}

impl Module<'_> {
    fn function(&self, id: FnId) -> llvm::Function {
        self.functions[id].expect("every function that is called is in the list")
    }
}
