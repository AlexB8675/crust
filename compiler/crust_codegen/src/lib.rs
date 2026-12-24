//! Generates machine code with LLVM. No other crate uses LLVM.
//!
//! See `docs/compiler/codegen.md`.

mod aliasing;
mod calls;
mod constants;
mod function;
mod llvm;
mod memory;
mod runtime;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::Path;

use crust_mir::{self as mir, GlobalId, Summaries};
use crust_resolve::FnId;
use crust_source::{IdVec, Interner, SourceMap};
use crust_typeck::{Layouts, TypeId, Types};

use aliasing::Rule;
use constants::Globals;
use llvm::Session;
pub use llvm::llvm_version;
use runtime::Runtime;

/// The processor that programs are built for by default: any x86-64 with AVX2.
pub const DEFAULT_CPU: &str = "x86-64-v3";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    /// Builds fast, without optimizing.
    Debug,
    /// Optimizes as much as LLVM can.
    Release,
}

pub struct Options {
    pub profile: Profile,
    pub cpu: String,
    /// Whether every pointer parameter counts as one with an `alias`.
    pub assume_alias: bool,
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
    // Without the rule, it doesn't matter where pointers come from.
    let needed = if options.assume_alias { &[] } else { input.functions };
    let summaries = Summaries::compute(input.program, input.types, input.layouts, needed);
    let rule = |id: FnId| if options.assume_alias { Rule::Nothing } else { Rule::of(id, input, &summaries) };
    let mut functions: IdVec<FnId, _> = input.program.fns.iter().map(|_| None).collect();
    for id in input.functions {
        let function = &input.program.fns[*id];
        functions[*id] = Some(calls::declare(&session, input, function, rule(*id)));
    }
    let globals = constants::define(&session, input);
    let mut module = Module { session: &session, input, functions, globals, runtime: Runtime::default() };
    for id in input.functions {
        if let Some(body) = &input.program.fns[*id].body {
            let summaries = (rule(*id) == Rule::Scopes).then_some(&summaries);
            function::define(&mut module, *id, body, summaries);
        }
    }
    module.runtime.define(&session);
    let main = input.functions[0];
    let returns_value = input.program.fns[main].signature.ret != TypeId::UNIT;
    runtime::define_main(&session, module.function(main), returns_value);
    session.verify()?;
    session.optimize(options.profile)?;
    Ok(session)
}

/// What the functions of a program share while they are generated.
struct Module<'a> {
    session: &'a Session,
    input: &'a Input<'a>,
    functions: IdVec<FnId, Option<llvm::Function>>,
    globals: Globals,
    runtime: Runtime,
}

impl Module<'_> {
    fn function(&self, id: FnId) -> llvm::Function {
        self.functions[id].expect("every function that is called is in the list")
    }
}
