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

use crust_mir::{self as mir, BlockId, GlobalId, Summaries, TerminatorKind};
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
    let rule = |id: &FnId| Rule::of(&input.program.fns[*id], input, options.assume_alias);
    let mut functions: IdVec<FnId, _> = input.program.fns.iter().map(|_| None).collect();
    for id in input.functions {
        let function = &input.program.fns[*id];
        let declared = calls::declare(&session, input, function, rule(id));
        if options.profile == Profile::Release && is_tiny(function) {
            session.always_inline(declared);
        }
        functions[*id] = Some(declared);
    }
    let needs_scopes = |id: &&FnId| rule(id) == Rule::Scopes;
    let with_scopes: Vec<_> = input.functions.iter().filter(needs_scopes).copied().collect();
    let summaries = Summaries::compute(input.program, input.types, input.layouts, &with_scopes);
    let globals = constants::define(&session, input);
    let mut module = Module { session: &session, input, functions, globals, runtime: Runtime::default() };
    for id in input.functions {
        if let Some(body) = &input.program.fns[*id].body {
            function::define(&mut module, *id, body, needs_scopes(&id).then_some(&summaries));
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

/// Whether a function does so little that calling it can only be slower than doing the same in its place.
///
/// LLVM would find that out itself, but not before it has changed how such a function gets its arguments. That loses
/// what a call says about the aliasing rule.
fn is_tiny(function: &mir::Function) -> bool {
    const MAX_STATEMENTS: usize = 10;
    let Some(start) = function.body.as_ref().map(|body| &body.blocks[BlockId::ENTRY]) else { return false };
    matches!(start.terminator.kind, TerminatorKind::Return) && start.statements.len() <= MAX_STATEMENTS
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
