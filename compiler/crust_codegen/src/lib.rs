//! Generates machine code with LLVM. No other crate uses LLVM.
//!
//! See `docs/compiler/codegen.md`.

mod function;
mod llvm;
mod memory;
mod runtime;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::Path;

use crust_mir as mir;
use crust_resolve::FnId;
use crust_source::{IdVec, Interner, SourceMap};
use crust_typeck::{Type, TypeId, Types};

pub use llvm::llvm_version;
use llvm::{AttributePlace, Session};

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
}

/// A program that has passed every check.
pub struct Input<'a> {
    pub program: &'a mir::Program,
    /// The functions to generate, `main` first.
    pub functions: &'a [FnId],
    pub types: &'a Types,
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
    let mut functions: IdVec<FnId, _> = input.program.fns.iter().map(|_| None).collect();
    for id in input.functions {
        functions[*id] = Some(declare(&session, input, &input.program.fns[*id]));
    }
    let mut module = Module { session: &session, input, functions, panic: None };
    for id in input.functions {
        if let Some(body) = &input.program.fns[*id].body {
            function::define(&mut module, *id, body);
        }
    }
    if let Some(panic) = module.panic {
        runtime::define_panic(&session, panic);
    }
    let main = input.functions[0];
    let returns_value = value_type(&session, input.types, input.program.fns[main].signature.ret).is_some();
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
    /// The function that ends the program with a message, once something needs it.
    panic: Option<llvm::Function>,
}

impl Module<'_> {
    fn function(&self, id: FnId) -> llvm::Function {
        self.functions[id].expect("every function that is called is in the list")
    }

    fn panic(&mut self) -> llvm::Function {
        *self.panic.get_or_insert_with(|| runtime::declare_panic(self.session))
    }
}

/// The type of a value while it is computed, or `None` if it has no content.
fn value_type(session: &Session, types: &Types, ty: TypeId) -> Option<llvm::Type> {
    match types.get(ty) {
        Type::Int(ty) => Some(session.int_type(ty.bits())),
        Type::Float(ty) => Some(session.float_type(ty.bits())),
        Type::Bool => Some(session.int_type(1)),
        Type::Pointer { .. } => Some(session.pointer_type()),
        Type::Unit | Type::Never => None,
        ty => unreachable!("{ty:?} can't get here yet"),
    }
}

/// Tells LLVM what the language promises about a parameter or a result: it has a value, and a pointer isn't
/// null. LLVM isn't told that a pointer leads to memory, since it may dangle while nobody uses it, or that a
/// `*const T` leads to memory that doesn't change, since other pointers can change it.
fn promise_valid(session: &Session, function: llvm::Function, place: AttributePlace, ty: Type) {
    let attributes: &[_] = match ty {
        Type::Pointer { .. } => &["noundef", "nonnull"],
        Type::Int(_) | Type::Float(_) | Type::Bool | Type::Char => &["noundef"],
        _ => &[],
    };
    attributes.iter().for_each(|name| session.add_attribute(function, place, name, 0));
}

/// Functions written in Crust get the prefix `crust.`. No C function and no function of the runtime has a name
/// that starts with it.
fn declare(session: &Session, input: &Input, function: &mir::Function) -> llvm::Function {
    let signature = &function.signature;
    let value_type = |ty: &TypeId| value_type(session, input.types, *ty);
    let params: Vec<_> = signature.params.iter().filter_map(value_type).collect();
    let ret = value_type(&signature.ret).unwrap_or_else(|| session.void_type());
    let name = input.names.get(function.name.name);
    if !function.is_extern {
        let declared = session.new_function(&format!("crust.{name}"), &params, ret);
        session.make_internal(declared);
        let passed = signature.params.iter().filter(|ty| value_type(ty).is_some()).enumerate();
        let places = passed.map(|(index, ty)| (AttributePlace::Param(index), *ty));
        for (place, ty) in places.chain([(AttributePlace::Return, signature.ret)]) {
            promise_valid(session, declared, place, input.types.get(ty));
        }
        return declared;
    }
    // C passes a `bool` as a whole byte that is 0 or 1. LLVM doesn't do that by itself.
    let declared = session.c_function(name, &params, ret);
    let is_bool = |ty: &TypeId| *ty == TypeId::BOOL;
    let with_content = signature.params.iter().filter(|ty| value_type(ty).is_some());
    for (index, _) in with_content.enumerate().filter(|(_, ty)| is_bool(ty)) {
        session.add_attribute(declared, AttributePlace::Param(index), "zeroext", 0);
    }
    if is_bool(&signature.ret) {
        session.add_attribute(declared, AttributePlace::Return, "zeroext", 0);
    }
    declared
}
