//! A small layer over LLVM's C interface. This is the only file with `unsafe` code.
//!
//! [`Session`] owns everything. The other types are handles to things inside it. They are private to this
//! crate, which uses each one only with the session that made it, and only while that session lives. The
//! `SAFETY` comments rely on this. LLVM's rules about types are checked by [`Session::verify`].

#![allow(unsafe_code)]
#![warn(clippy::undocumented_unsafe_blocks)]

use std::ffi::{CStr, CString, c_char};
use std::hash::Hash;
#[cfg(test)]
use std::mem;
use std::ptr;
use std::sync::Once;

use llvm_sys::analysis::*;
use llvm_sys::core::*;
use llvm_sys::debuginfo::*;
use llvm_sys::error::*;
#[cfg(test)]
use llvm_sys::ir_reader::LLVMParseIRInContext2;
use llvm_sys::prelude::*;
use llvm_sys::support::LLVMParseCommandLineOptions;
use llvm_sys::target::*;
use llvm_sys::target_machine::*;
use llvm_sys::transforms::pass_builder::*;
use llvm_sys::*;
use rustc_hash::FxHashMap;

use crate::merge::{Input, Phi, equal_phis};
use crate::{CodegenError, Options, Profile};

/// The names of the processors that LLVM groups by what they can do. `native` is this computer's own.
const CPUS: [&str; 4] = ["x86-64", "x86-64-v2", "x86-64-v3", "x86-64-v4"];

/// LLVM must not register its targets or read its options on two threads at once.
static START: Once = Once::new();

/// Options for all of LLVM, after the name of a program that it expects first.
///
/// They switch off two things that are wrong in LLVM 23. `docs/compiler/codegen.md` has an example for each.
/// - If a function calls itself with the same pointer, `argpromotion` keeps what was in the memory at the start, although
///   the function may have changed it. The second option keeps LLVM from printing the name of every other pass.
/// - When LLVM copies a function into a loop, it keeps what `noalias` says about one call. Then it takes that for a
///   promise about all rounds of the loop.
const LLVM_OPTIONS: [&CStr; 4] = [
    c"crust",
    c"-opt-disable=argpromotion",
    c"-opt-bisect-verbose=false",
    c"-enable-noalias-to-md-conversion=false",
];

/// The attribute of a call that isn't inlined.
const NO_INLINING: &str = "noinline";

/// Also set for [`Wait::FirstStep`]. LLVM doesn't know it, but copies it with the call.
const FIRST_STEP: &str = "crust-first-step";

/// How long LLVM must not inline a call. Inlining makes it forget which pointers are the only way to their memory. See
/// [`Session::optimize`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Until the first copies are merged, because the call writes its result to memory that nothing else uses.
    FirstStep,
    /// Until the end of the first round, because the function has `restrict` parameters.
    FirstRound,
}

const NO_NAME: *const c_char = c"".as_ptr();

#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Type(LLVMTypeRef);

#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Value(LLVMValueRef);

#[derive(Clone, Copy)]
pub struct Block(LLVMBasicBlockRef);

#[derive(Clone, Copy)]
pub struct Function {
    value: LLVMValueRef,
    ty: LLVMTypeRef,
}

/// A piece of debug information: a file, a type, a field, a function, a scope, or a position in the source.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Info(LLVMMetadataRef);

/// What the bits of a number mean to a debugger. These are numbers from the DWARF standard.
#[derive(Clone, Copy)]
pub enum Encoding {
    Bool = 0x02,
    Float = 0x04,
    Signed = 0x05,
    Unsigned = 0x07,
    Character = 0x10,
}

/// Whether a variable is a parameter, and which one, counted from 1.
#[derive(Clone, Copy)]
pub enum VariableKind {
    Parameter(u32),
    Local,
}

/// What memory that lives as long as the program is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GlobalKind {
    Variable,
    /// Never changes.
    ReadOnly,
    /// Never changes, and equal ones can be the same.
    Constant,
}

/// What an attribute belongs to.
#[derive(Clone, Copy)]
pub enum AttributePlace {
    Function,
    Return,
    /// Counted from 0.
    Param(usize),
}

/// One LLVM module, and what is needed to fill it and to turn it into machine code.
pub struct Session {
    context: LLVMContextRef,
    module: LLVMModuleRef,
    builder: LLVMBuilderRef,
    machine: LLVMTargetMachineRef,
}

pub fn llvm_version() -> (u32, u32, u32) {
    let (mut major, mut minor, mut patch) = (0, 0, 0);
    // SAFETY: LLVM writes one number to each pointer.
    unsafe { LLVMGetVersion(&mut major, &mut minor, &mut patch) };
    (major, minor, patch)
}

/// Copies a text that LLVM has allocated, and frees it.
///
/// # Safety
/// `text` must come from an LLVM function whose result is freed with `LLVMDisposeMessage`.
unsafe fn take_text(text: *mut c_char) -> String {
    // SAFETY: the caller passes a valid text that nothing else frees.
    unsafe {
        let copy = CStr::from_ptr(text).to_string_lossy().into_owned();
        LLVMDisposeMessage(text);
        copy
    }
}

fn c_string(text: &str) -> CString {
    CString::new(text).expect("names have no zero bytes")
}

/// The name and the features of a processor, as LLVM wants them.
fn find_cpu(name: &str) -> Result<(CString, CString), CodegenError> {
    if name == "native" {
        // SAFETY: both functions return a new text.
        let (cpu, features) =
            unsafe { (take_text(LLVMGetHostCPUName()), take_text(LLVMGetHostCPUFeatures())) };
        return Ok((c_string(&cpu), c_string(&features)));
    }
    // LLVM would end the whole compiler for a name it doesn't know.
    if !CPUS.contains(&name) {
        let known = CPUS.join(", ");
        return Err(CodegenError::Llvm(format!("unknown processor `{name}`; use {known} or native")));
    }
    Ok((c_string(name), c_string("")))
}

fn create_machine(options: &Options) -> Result<LLVMTargetMachineRef, CodegenError> {
    let (cpu, features) = find_cpu(&options.cpu)?;
    let level = match options.profile {
        Profile::Debug => LLVMCodeGenOptLevel::LLVMCodeGenLevelNone,
        Profile::Dev | Profile::Release => LLVMCodeGenOptLevel::LLVMCodeGenLevelAggressive,
    };
    let (reloc, model) = (LLVMRelocMode::LLVMRelocDefault, LLVMCodeModel::LLVMCodeModelDefault);
    let llvm_options = LLVM_OPTIONS.map(CStr::as_ptr);
    // SAFETY: `Once` makes sure that nothing else registers targets or reads options at the same time. LLVM copies
    // the options.
    START.call_once(|| unsafe {
        LLVMParseCommandLineOptions(llvm_options.len() as i32, llvm_options.as_ptr(), ptr::null());
        LLVMInitializeX86TargetInfo();
        LLVMInitializeX86Target();
        LLVMInitializeX86TargetMC();
        LLVMInitializeX86AsmPrinter();
    });
    // SAFETY: the texts live until the end of the block, and LLVM copies what it keeps. `target` is only used
    // once LLVM has filled it in.
    let machine = unsafe {
        let triple = LLVMGetDefaultTargetTriple();
        let (mut target, mut message) = (ptr::null_mut(), ptr::null_mut());
        if LLVMGetTargetFromTriple(triple, &mut target, &mut message) != 0 {
            LLVMDisposeMessage(triple);
            return Err(CodegenError::Llvm(take_text(message)));
        }
        let machine =
            LLVMCreateTargetMachine(target, triple, cpu.as_ptr(), features.as_ptr(), level, reloc, model);
        LLVMDisposeMessage(triple);
        machine
    };
    if machine.is_null() {
        return Err(CodegenError::Llvm("LLVM can't generate code for this computer".into()));
    }
    Ok(machine)
}

/// The items of one of LLVM's lists, from the first one and a function that returns the next one, or null at the end.
fn list<T>(first: *mut T, next: impl Fn(*mut T) -> *mut T) -> impl Iterator<Item = *mut T> {
    let valid = |item: *mut T| (!item.is_null()).then_some(item);
    std::iter::successors(valid(first), move |item| valid(next(*item)))
}

/// The blocks of a function, or none if it has no body.
///
/// # Safety
/// The function must be alive, and must keep its blocks until the end of the list.
unsafe fn blocks_of(function: LLVMValueRef) -> impl Iterator<Item = LLVMBasicBlockRef> {
    // SAFETY: the caller promises this for the function, and each block is one of its own.
    unsafe { list(LLVMGetFirstBasicBlock(function), |block| LLVMGetNextBasicBlock(block)) }
}

/// The instructions of a block.
///
/// # Safety
/// The block must be alive, and must keep its instructions until the end of the list.
unsafe fn instructions_of(block: LLVMBasicBlockRef) -> impl Iterator<Item = LLVMValueRef> {
    // SAFETY: the caller promises this for the block, and each instruction is one of its own.
    unsafe { list(LLVMGetFirstInstruction(block), |instruction| LLVMGetNextInstruction(instruction)) }
}

/// Numbers for things in the order in which they are first seen, so that no address decides anything.
struct Numbers<T>(FxHashMap<T, u32>);

impl<T: Eq + Hash> Numbers<T> {
    fn new() -> Self {
        Self(FxHashMap::default())
    }

    fn of(&mut self, thing: T) -> u32 {
        let next = self.0.len() as u32;
        *self.0.entry(thing).or_insert(next)
    }
}

/// Replaces copies in one function, as in [`Session::merge_copies`].
///
/// # Safety
/// The function must be alive, and follow LLVM's rules.
unsafe fn merge_copies_in(function: LLVMValueRef) -> usize {
    // SAFETY: nothing changes until `same` is finished. Phis are always the first instructions of their block. After that,
    // each phi is deleted at most once, and only used in place of others if it stays itself.
    unsafe {
        let is_phi = |instruction: &LLVMValueRef| !LLVMIsAPHINode(*instruction).is_null();
        let phis: Vec<_> =
            blocks_of(function).flat_map(|block| instructions_of(block).take_while(is_phi)).collect();
        // Each phi gets its place before the first input is read, because inputs can be phis that come later.
        let places: FxHashMap<_, _> = phis.iter().copied().zip(0..).collect();
        let (mut blocks, mut kinds, mut others) = (Numbers::new(), Numbers::new(), Numbers::new());
        let read = phis.iter().map(|&phi| {
            let block = blocks.of(LLVMGetInstructionParent(phi));
            // Phis of floats can carry promises, such as that the value is never NaN.
            let promises = if LLVMCanValueUseFastMathFlags(phi) != 0 { LLVMGetFastMathFlags(phi) } else { 0 };
            let kind = kinds.of((LLVMTypeOf(phi), promises));
            let inputs = (0..LLVMCountIncoming(phi)).map(|index| {
                let value = LLVMGetIncomingValue(phi, index);
                let input = match places.get(&value) {
                    Some(&place) => Input::Phi(place),
                    None => Input::Other(others.of(value)),
                };
                (blocks.of(LLVMGetIncomingBlock(phi, index)), input)
            });
            Phi { block, kind, inputs: inputs.collect() }
        });
        let same = equal_phis(&read.collect::<Vec<_>>());

        let mut count = 0;
        for (&phi, &first) in phis.iter().zip(&same) {
            assert_eq!(same[first as usize], first, "a phi that others are replaced by must stay");
            let first = phis[first as usize];
            if first != phi {
                LLVMReplaceAllUsesWith(phi, first);
                LLVMInstructionEraseFromParent(phi);
                count += 1;
            }
        }
        count
    }
}

/// The number of an attribute.
fn attribute_kind(name: &str) -> u32 {
    // SAFETY: LLVM only reads the name.
    let kind = unsafe { LLVMGetEnumAttributeKindForName(name.as_ptr().cast(), name.len()) };
    debug_assert_ne!(kind, 0, "LLVM has no attribute `{name}`");
    kind
}

impl Session {
    pub fn new(options: &Options) -> Result<Self, CodegenError> {
        let machine = create_machine(options)?;
        // SAFETY: everything created here is kept in the session, or freed at once.
        unsafe {
            let context = LLVMContextCreate();
            let module = LLVMModuleCreateWithNameInContext(c"crust".as_ptr(), context);
            let triple = LLVMGetTargetMachineTriple(machine);
            LLVMSetTarget(module, triple);
            LLVMDisposeMessage(triple);
            let layout = LLVMCreateTargetDataLayout(machine);
            LLVMSetModuleDataLayout(module, layout);
            LLVMDisposeTargetData(layout);
            Ok(Self { context, module, builder: LLVMCreateBuilderInContext(context), machine })
        }
    }

    /// Reads a module from LLVM's text form.
    #[cfg(test)]
    pub fn from_ir(ir: &str) -> Self {
        let options = Options {
            profile: Profile::Release,
            cpu: crate::DEFAULT_CPU.into(),
            ignore_restrict: false,
            debug_info: false,
        };
        let mut session = Self::new(&options).unwrap();
        let (mut module, mut message) = (ptr::null_mut(), ptr::null_mut());
        // SAFETY: LLVM copies the text into the buffer, which is freed after its only use. LLVM sets the message if it
        // fails, and the module if it doesn't. The session gets the new module in place of its empty one.
        unsafe {
            let buffer = LLVMCreateMemoryBufferWithMemoryRangeCopy(ir.as_ptr().cast(), ir.len(), NO_NAME);
            let failed = LLVMParseIRInContext2(session.context, buffer, &mut module, &mut message) != 0;
            LLVMDisposeMemoryBuffer(buffer);
            assert!(!failed, "{}", take_text(message));
            LLVMDisposeModule(mem::replace(&mut session.module, module));
        }
        session
    }

    // Types and constants

    pub fn int_type(&self, bits: u32) -> Type {
        // SAFETY: the context is alive.
        Type(unsafe { LLVMIntTypeInContext(self.context, bits) })
    }

    pub fn float_type(&self, bits: u32) -> Type {
        // SAFETY: the context is alive.
        Type(unsafe {
            match bits {
                32 => LLVMFloatTypeInContext(self.context),
                _ => LLVMDoubleTypeInContext(self.context),
            }
        })
    }

    pub fn pointer_type(&self) -> Type {
        // SAFETY: the context is alive.
        Type(unsafe { LLVMPointerTypeInContext(self.context, 0) })
    }

    pub fn void_type(&self) -> Type {
        // SAFETY: the context is alive.
        Type(unsafe { LLVMVoidTypeInContext(self.context) })
    }

    /// Memory for `size` bytes, whatever they stand for.
    pub fn bytes_type(&self, size: u64) -> Type {
        // SAFETY: the context is alive.
        Type(unsafe { LLVMArrayType2(LLVMInt8TypeInContext(self.context), size) })
    }

    pub fn pair_type(&self, first: Type, second: Type) -> Type {
        // SAFETY: both types belong to this session, and LLVM only reads the list.
        Type(unsafe { LLVMStructTypeInContext(self.context, [first.0, second.0].as_mut_ptr(), 2, 0) })
    }

    /// These types one after the other, without space between them.
    pub fn packed_type(&self, parts: &[Type]) -> Type {
        // SAFETY: `Type` has the layout of an LLVM type, and LLVM only reads the list.
        Type(unsafe {
            let start = parts.as_ptr().cast::<LLVMTypeRef>().cast_mut();
            LLVMStructTypeInContext(self.context, start, parts.len() as u32, 1)
        })
    }

    pub fn type_of(&self, value: Value) -> Type {
        // SAFETY: the value belongs to this session.
        Type(unsafe { LLVMTypeOf(value.0) })
    }

    /// An integer of at most 64 bits, which must fit the type.
    pub fn int(&self, ty: Type, value: i128, signed: bool) -> Value {
        // SAFETY: the type belongs to this session.
        Value(unsafe { LLVMConstInt(ty.0, value as u64, signed.into()) })
    }

    pub fn float(&self, ty: Type, value: f64) -> Value {
        // SAFETY: the type belongs to this session.
        Value(unsafe { LLVMConstReal(ty.0, value) })
    }

    pub fn null(&self) -> Value {
        // SAFETY: the type belongs to this session.
        Value(unsafe { LLVMConstNull(self.pointer_type().0) })
    }

    /// A constant with these bytes, whose type is that of [`bytes_type`](Self::bytes_type).
    pub fn bytes(&self, bytes: &[u8]) -> Value {
        // SAFETY: LLVM copies the bytes.
        Value(unsafe { LLVMConstStringInContext2(self.context, bytes.as_ptr().cast(), bytes.len(), 1) })
    }

    /// Like `bytes`, for this many zeros.
    pub fn zeros(&self, size: u64) -> Value {
        // SAFETY: the type belongs to this session.
        Value(unsafe { LLVMConstNull(self.bytes_type(size).0) })
    }

    /// Constants one after the other. The type is that of [`packed_type`](Self::packed_type).
    pub fn packed(&self, parts: &[Value]) -> Value {
        // SAFETY: `Value` has the layout of an LLVM value, and LLVM only reads the list.
        Value(unsafe {
            let start = parts.as_ptr().cast::<LLVMValueRef>().cast_mut();
            LLVMConstStructInContext(self.context, start, parts.len() as u32, 1)
        })
    }

    /// Reserves memory that only this program uses, as long as it runs. What is in it when the program starts must
    /// follow with [`set_global`](Self::set_global).
    ///
    /// There is a byte behind it that nobody uses, so that nothing else stands right behind it. If a pointer to that was
    /// equal to the end of this memory, LLVM would use the end in its place, and take every access for a mistake.
    pub fn new_global(&self, name: &str, ty: Type, align: u64, kind: GlobalKind) -> Value {
        let name = c_string(name);
        let ty = self.packed_type(&[ty, self.bytes_type(1)]);
        // SAFETY: the type belongs to this session, `align` is a power of two, and LLVM copies the name.
        unsafe {
            let global = LLVMAddGlobal(self.module, ty.0, name.as_ptr());
            LLVMSetGlobalConstant(global, (kind != GlobalKind::Variable).into());
            LLVMSetAlignment(global, align as u32);
            if kind == GlobalKind::Constant {
                LLVMSetLinkage(global, LLVMLinkage::LLVMPrivateLinkage);
                LLVMSetUnnamedAddress(global, LLVMUnnamedAddr::LLVMGlobalUnnamedAddr);
            } else {
                LLVMSetLinkage(global, LLVMLinkage::LLVMInternalLinkage);
            }
            Value(global)
        }
    }

    /// Sets the content of memory from `new_global`. It must be a constant with the type of that memory.
    pub fn set_global(&self, global: Value, content: Value) {
        let content = self.packed(&[content, self.zeros(1)]);
        // SAFETY: both values belong to this session.
        unsafe { LLVMSetInitializer(global.0, content.0) };
    }

    /// The address of a constant text. It doesn't end with a zero byte.
    pub fn text(&self, text: &str) -> Value {
        let content = self.bytes(text.as_bytes());
        let global = self.new_global("", self.type_of(content), 1, GlobalKind::Constant);
        self.set_global(global, content);
        global
    }

    // Functions

    /// Declares a function of the program or its runtime. No other one may have this name.
    pub fn new_function(&self, name: &str, params: &[Type], ret: Type) -> Function {
        // SAFETY: LLVM only reads the name.
        let existing = unsafe { LLVMGetNamedFunction(self.module, c_string(name).as_ptr()) };
        assert!(existing.is_null(), "there are two functions called `{name}`");
        self.c_function(name, params, ret)
    }

    /// The C function with this name, which is declared if it doesn't exist yet. The program and the runtime may
    /// use the same one, and may even disagree about its type.
    pub fn c_function(&self, name: &str, params: &[Type], ret: Type) -> Function {
        let name = c_string(name);
        // SAFETY: `Type` has the layout of an LLVM type, and LLVM only reads the list.
        unsafe {
            let params_start = params.as_ptr().cast::<LLVMTypeRef>().cast_mut();
            let ty = LLVMFunctionType(ret.0, params_start, params.len() as u32, 0);
            let mut value = LLVMGetNamedFunction(self.module, name.as_ptr());
            if value.is_null() {
                value = LLVMAddFunction(self.module, name.as_ptr(), ty);
            }
            Function { value, ty }
        }
    }

    /// A function that is built into LLVM, for these types.
    pub fn intrinsic(&self, name: &str, types: &[Type]) -> Function {
        // SAFETY: `Type` has the layout of an LLVM type, and LLVM only reads the name and the list.
        unsafe {
            let id = LLVMLookupIntrinsicID(name.as_ptr().cast(), name.len());
            debug_assert_ne!(id, 0, "LLVM has no `{name}`");
            let types_start = types.as_ptr().cast::<LLVMTypeRef>().cast_mut();
            let value = LLVMGetIntrinsicDeclaration(self.module, id, types_start, types.len());
            Function { value, ty: LLVMGlobalGetValueType(value) }
        }
    }

    /// Hides a function from the linker, so that LLVM may change or remove it.
    pub fn make_internal(&self, function: Function) {
        // SAFETY: the function belongs to this session.
        unsafe { LLVMSetLinkage(function.value, LLVMLinkage::LLVMInternalLinkage) };
        self.add_common_attributes(function);
    }

    /// Adds what is true for every generated function: it never unwinds, and Windows can still walk the stack.
    pub fn add_common_attributes(&self, function: Function) {
        self.add_attribute(function, AttributePlace::Function, "nounwind", 0);
        self.add_attribute(function, AttributePlace::Function, "uwtable", 2);
    }

    pub fn add_attribute(&self, function: Function, place: AttributePlace, name: &str, value: u64) {
        // SAFETY: the context is alive, and the kind is one that LLVM knows.
        let attribute = unsafe { LLVMCreateEnumAttribute(self.context, attribute_kind(name), value) };
        self.attach(function, place, attribute);
    }

    /// Adds an attribute that says something about memory for a value of this type.
    pub fn add_type_attribute(&self, function: Function, place: AttributePlace, name: &str, ty: Type) {
        // SAFETY: the type belongs to this session, and the kind is one that LLVM knows.
        let attribute = unsafe { LLVMCreateTypeAttribute(self.context, attribute_kind(name), ty.0) };
        self.attach(function, place, attribute);
    }

    fn attach(&self, function: Function, place: AttributePlace, attribute: LLVMAttributeRef) {
        let index = match place {
            AttributePlace::Function => LLVMAttributeFunctionIndex,
            AttributePlace::Return => LLVMAttributeReturnIndex,
            AttributePlace::Param(index) => index as u32 + 1,
        };
        // SAFETY: the function and the attribute belong to this session.
        unsafe { LLVMAddAttributeAtIndex(function.value, index, attribute) };
    }

    pub fn param(&self, function: Function, index: usize) -> Value {
        // SAFETY: the function belongs to this session, and callers only ask for parameters it has.
        Value(unsafe { LLVMGetParam(function.value, index as u32) })
    }

    // Blocks

    /// Adds a block at the end of a function.
    pub fn block(&self, function: Function, name: &str) -> Block {
        let name = c_string(name);
        // SAFETY: the function belongs to this session.
        Block(unsafe { LLVMAppendBasicBlockInContext(self.context, function.value, name.as_ptr()) })
    }

    /// Adds a block behind the one that is being filled.
    pub fn block_here(&self, function: Function, name: &str) -> Block {
        let block = self.block(function, name);
        // SAFETY: both blocks belong to the function that is being generated.
        unsafe { LLVMMoveBasicBlockAfter(block.0, LLVMGetInsertBlock(self.builder)) };
        block
    }

    /// Adds the instructions that follow to the end of this block.
    pub fn continue_in(&self, block: Block) {
        // SAFETY: the block belongs to this session.
        unsafe { LLVMPositionBuilderAtEnd(self.builder, block.0) };
    }

    pub fn jump(&self, to: Block) {
        // SAFETY: the block belongs to this session.
        unsafe { LLVMBuildBr(self.builder, to.0) };
    }

    pub fn branch(&self, cond: Value, then: Block, otherwise: Block) {
        // SAFETY: the value and the blocks belong to this session.
        unsafe { LLVMBuildCondBr(self.builder, cond.0, then.0, otherwise.0) };
    }

    /// Goes on in the block of the constant that the value is equal to.
    pub fn switch(&self, value: Value, cases: &[(Value, Block)], otherwise: Block) {
        // SAFETY: the values and the blocks belong to this session, and the cases are different constants.
        unsafe {
            let switch = LLVMBuildSwitch(self.builder, value.0, otherwise.0, cases.len() as u32);
            cases.iter().for_each(|(case, block)| LLVMAddCase(switch, case.0, block.0));
        }
    }

    pub fn return_value(&self, value: Value) {
        // SAFETY: the value belongs to this session.
        unsafe { LLVMBuildRet(self.builder, value.0) };
    }

    pub fn return_nothing(&self) {
        // SAFETY: the builder is alive.
        unsafe { LLVMBuildRetVoid(self.builder) };
    }

    pub fn unreachable(&self) {
        // SAFETY: the builder is alive.
        unsafe { LLVMBuildUnreachable(self.builder) };
    }

    // Instructions

    /// Reserves memory for one value until the function returns.
    pub fn allocate(&self, ty: Type, align: u64) -> Value {
        // SAFETY: the type belongs to this session, and `align` is the alignment of some type, so it is a power
        // of two.
        Value(unsafe {
            let memory = LLVMBuildAlloca(self.builder, ty.0, NO_NAME);
            LLVMSetAlignment(memory, align as u32);
            memory
        })
    }

    /// Like `allocate`, but at the start of `block`, whatever is being built at the moment. That must be the
    /// first block of the function, so that the memory is reserved only once.
    pub fn allocate_at_start(&self, block: Block, ty: Type, align: u64) -> Value {
        // SAFETY: the block belongs to this session, and has at least the jump at its end. The builder is always
        // in a block while a function is generated.
        unsafe {
            let current = LLVMGetInsertBlock(self.builder);
            let position = LLVMGetCurrentDebugLocation2(self.builder);
            LLVMPositionBuilderBefore(self.builder, LLVMGetFirstInstruction(block.0));
            self.set_position(None);
            let memory = self.allocate(ty, align);
            LLVMPositionBuilderAtEnd(self.builder, current);
            LLVMSetCurrentDebugLocation2(self.builder, position);
            memory
        }
    }

    pub fn load(&self, ty: Type, from: Value) -> Value {
        // SAFETY: the type and the address belong to this session.
        Value(unsafe { LLVMBuildLoad2(self.builder, ty.0, from.0, NO_NAME) })
    }

    /// Writes a value to memory, and returns the instruction that does it.
    pub fn store(&self, value: Value, to: Value) -> Value {
        // SAFETY: both values belong to this session.
        Value(unsafe { LLVMBuildStore(self.builder, value.0, to.0) })
    }

    /// Tells LLVM that memory from `allocate` is needed from here on, so that others can share its place before.
    pub fn start_lifetime(&self, memory: Value) {
        self.call(self.intrinsic("llvm.lifetime.start", &[self.pointer_type()]), &[memory]);
    }

    /// Tells LLVM that memory from `allocate` isn't needed any more.
    pub fn end_lifetime(&self, memory: Value) {
        self.call(self.intrinsic("llvm.lifetime.end", &[self.pointer_type()]), &[memory]);
    }

    /// Copies `size` bytes to other memory with the same alignment. The two places must not overlap. Returns the
    /// instruction.
    pub fn copy(&self, from: Value, to: Value, size: u64, align: u64) -> Value {
        let (size, align) = (self.int(self.int_type(64), size.into(), false), align as u32);
        // SAFETY: all values belong to this session, and `align` is a power of two.
        Value(unsafe { LLVMBuildMemCpy(self.builder, to.0, align, from.0, align, size.0) })
    }

    /// Like `copy`, but the two places may overlap.
    pub fn copy_overlapping(&self, from: Value, to: Value, size: u64, align: u64) -> Value {
        let (size, align) = (self.int(self.int_type(64), size.into(), false), align as u32);
        // SAFETY: all values belong to this session, and `align` is a power of two.
        Value(unsafe { LLVMBuildMemMove(self.builder, to.0, align, from.0, align, size.0) })
    }

    /// Sets `size` bytes to the same value. Returns the instruction.
    pub fn fill(&self, memory: Value, byte: Value, size: u64, align: u64) -> Value {
        let size = self.int(self.int_type(64), size.into(), false);
        // SAFETY: all values belong to this session, and `align` is a power of two.
        Value(unsafe { LLVMBuildMemSet(self.builder, memory.0, byte.0, size.0, align as u32) })
    }

    /// Moves a pointer by `count` values of `size` bytes. `exists` promises that it doesn't leave the memory it
    /// points into.
    pub fn offset(&self, pointer: Value, size: u64, count: Value, exists: bool) -> Value {
        let flags = if exists { LLVMGEPFlagInBounds } else { 0 };
        self.address_after(pointer, self.bytes_type(size), count, flags)
    }

    /// The address of a part, this many bytes after the start of the whole. `exists` promises that the pointer
    /// leads to a whole value. For the address of a global, the result is a constant.
    pub fn part(&self, pointer: Value, offset: u64, exists: bool) -> Value {
        if offset == 0 {
            return pointer;
        }
        let flags = if exists { LLVMGEPFlagInBounds | LLVMGEPFlagNUW } else { 0 };
        let offset = self.int(self.int_type(64), offset.into(), false);
        self.address_after(pointer, self.int_type(8), offset, flags)
    }

    /// Moves a pointer by `count` values of a type.
    fn address_after(&self, pointer: Value, ty: Type, count: Value, flags: LLVMGEPNoWrapFlags) -> Value {
        // It must live until the call is over, so it can't be a part of an expression before that.
        let mut indices = [count.0];
        let start = indices.as_mut_ptr();
        // SAFETY: the type and both values belong to this session, and LLVM only reads the list.
        Value(unsafe { LLVMBuildGEPWithNoWrapFlags(self.builder, ty.0, pointer.0, start, 1, NO_NAME, flags) })
    }

    pub fn call(&self, function: Function, args: &[Value]) -> Value {
        // SAFETY: `Value` has the layout of an LLVM value, and LLVM only reads the list.
        unsafe {
            let args_start = args.as_ptr().cast::<LLVMValueRef>().cast_mut();
            let count = args.len() as u32;
            Value(LLVMBuildCall2(self.builder, function.ty, function.value, args_start, count, NO_NAME))
        }
    }

    /// All functions, also those without a body. None may be added or removed before the end of the list.
    fn functions(&self) -> impl Iterator<Item = LLVMValueRef> {
        // SAFETY: the module is alive, and each function is one of its own.
        unsafe { list(LLVMGetFirstFunction(self.module), |function| LLVMGetNextFunction(function)) }
    }

    /// Keeps LLVM from inlining a call before [`Self::optimize`] releases it.
    pub fn hold_back(&self, call: Value, wait: Wait) {
        let (name, length) = (FIRST_STEP.as_ptr().cast(), FIRST_STEP.len() as u32);
        // SAFETY: the call and the attributes belong to this session, and the kind is one that LLVM knows.
        unsafe {
            let attribute = LLVMCreateEnumAttribute(self.context, attribute_kind(NO_INLINING), 0);
            LLVMAddCallSiteAttribute(call.0, LLVMAttributeFunctionIndex, attribute);
            if wait == Wait::FirstStep {
                let attribute = LLVMCreateStringAttribute(self.context, name, length, NO_NAME, 0);
                LLVMAddCallSiteAttribute(call.0, LLVMAttributeFunctionIndex, attribute);
            }
        }
    }

    /// The calls that still wait for this, and copies of them.
    fn held_back(&self, wait: Wait) -> Vec<LLVMValueRef> {
        let (place, kind) = (LLVMAttributeFunctionIndex, attribute_kind(NO_INLINING));
        let (name, length) = (FIRST_STEP.as_ptr().cast(), FIRST_STEP.len() as u32);
        // SAFETY: nothing changes while the list is made. Only calls are asked for attributes.
        unsafe {
            let blocks = self.functions().flat_map(|function| blocks_of(function));
            let instructions = blocks.flat_map(|block| instructions_of(block));
            let is_held_back = |instruction: &LLVMValueRef| {
                !LLVMIsACallInst(*instruction).is_null()
                    && !LLVMGetCallSiteEnumAttribute(*instruction, place, kind).is_null()
                    && LLVMGetCallSiteStringAttribute(*instruction, place, name, length).is_null()
                        == (wait == Wait::FirstRound)
            };
            instructions.filter(is_held_back).collect()
        }
    }

    /// Lets LLVM inline the calls that waited for this.
    fn release(&self, wait: Wait) {
        let (place, kind) = (LLVMAttributeFunctionIndex, attribute_kind(NO_INLINING));
        let (name, length) = (FIRST_STEP.as_ptr().cast(), FIRST_STEP.len() as u32);
        for call in self.held_back(wait) {
            // SAFETY: the calls belong to this session. LLVM ignores an attribute that isn't there.
            unsafe {
                LLVMRemoveCallSiteEnumAttribute(call, place, kind);
                LLVMRemoveCallSiteStringAttribute(call, place, name, length);
            }
        }
    }

    /// One field of a value that has several.
    pub fn extract(&self, value: Value, index: u32) -> Value {
        // SAFETY: the value belongs to this session.
        Value(unsafe { LLVMBuildExtractValue(self.builder, value.0, index, NO_NAME) })
    }

    /// A value that has two fields.
    pub fn pair(&self, first: Value, second: Value) -> Value {
        let ty = self.pair_type(self.type_of(first), self.type_of(second));
        // SAFETY: the type and both values belong to this session.
        Value(unsafe {
            let half = LLVMBuildInsertValue(self.builder, LLVMGetPoison(ty.0), first.0, 0, NO_NAME);
            LLVMBuildInsertValue(self.builder, half, second.0, 1, NO_NAME)
        })
    }

    pub fn binary(&self, op: LLVMOpcode, left: Value, right: Value) -> Value {
        // SAFETY: both values belong to this session, and callers only pass operators with two operands.
        Value(unsafe { LLVMBuildBinOp(self.builder, op, left.0, right.0, NO_NAME) })
    }

    pub fn cast(&self, op: LLVMOpcode, value: Value, to: Type) -> Value {
        // SAFETY: the value and the type belong to this session, and callers only pass conversions.
        Value(unsafe { LLVMBuildCast(self.builder, op, value.0, to.0, NO_NAME) })
    }

    pub fn compare_ints(&self, op: LLVMIntPredicate, left: Value, right: Value) -> Value {
        // SAFETY: both values belong to this session.
        Value(unsafe { LLVMBuildICmp(self.builder, op, left.0, right.0, NO_NAME) })
    }

    pub fn compare_floats(&self, op: LLVMRealPredicate, left: Value, right: Value) -> Value {
        // SAFETY: both values belong to this session.
        Value(unsafe { LLVMBuildFCmp(self.builder, op, left.0, right.0, NO_NAME) })
    }

    pub fn negate(&self, value: Value) -> Value {
        // SAFETY: the value belongs to this session.
        Value(unsafe { LLVMBuildNeg(self.builder, value.0, NO_NAME) })
    }

    pub fn negate_float(&self, value: Value) -> Value {
        // SAFETY: the value belongs to this session.
        Value(unsafe { LLVMBuildFNeg(self.builder, value.0, NO_NAME) })
    }

    /// Flips every bit.
    pub fn not(&self, value: Value) -> Value {
        // SAFETY: the value belongs to this session.
        Value(unsafe { LLVMBuildNot(self.builder, value.0, NO_NAME) })
    }

    // Debug information

    /// Sets the position in the source that the instructions after this belong to, from [`InfoBuilder::position`].
    pub fn set_position(&self, position: Option<Info>) {
        let position = position.map_or(ptr::null_mut(), |position| position.0);
        // SAFETY: the position belongs to this session, and LLVM allows a null pointer for none.
        unsafe { LLVMSetCurrentDebugLocation2(self.builder, position) };
    }

    // The finished module

    /// Lets LLVM check that the module follows its rules. A failure is a mistake in this crate.
    pub fn verify(&self) -> Result<(), CodegenError> {
        let mut message = ptr::null_mut();
        // SAFETY: LLVM always sets the message when it returns the status.
        let (failed, message) = unsafe {
            let action = LLVMVerifierFailureAction::LLVMReturnStatusAction;
            let failed = LLVMVerifyModule(self.module, action, &mut message);
            (failed != 0, take_text(message))
        };
        if failed { Err(CodegenError::Llvm(format!("invalid LLVM IR: {message}"))) } else { Ok(()) }
    }

    /// Replaces phis that always have the same value by one of them, and returns how many are gone. LLVM only does so if
    /// no loop is involved.
    pub fn merge_copies(&self) -> usize {
        // SAFETY: the functions belong to this session, and none is added or removed.
        self.functions().map(|function| unsafe { merge_copies_in(function) }).sum()
    }

    pub fn optimize(&self, profile: Profile) -> Result<(), CodegenError> {
        if !profile.is_optimized() {
            return self.run(c"default<O0>");
        }
        self.inline_and_merge()?;
        self.release(Wait::FirstStep);
        if !self.held_back(Wait::FirstRound).is_empty() {
            // The first one is made to come before another one. It leaves out all vectorization, but what it makes out of
            // code without loops can't be found again once that is inlined.
            self.run(c"thinlto-pre-link<O3>,function(slp-vectorizer)")?;
            self.release(Wait::FirstRound);
            self.inline_and_merge()?;
        }
        self.run(c"default<O3>")
    }

    /// Inlines functions before their loops are optimized, and returns how many copies were merged after that.
    ///
    /// Otherwise, LLVM keeps the same value twice: once in the function, which has it in a register while a loop runs, and
    /// once in the caller, whose variable gets a register of its own after inlining.
    ///
    /// Variables get their registers before that, except those with a pointer to them. So LLVM knows which arguments are
    /// constants when it decides what to inline.
    pub fn inline_and_merge(&self) -> Result<usize, CodegenError> {
        self.run(c"function(sroa,early-cse),cgscc(inline,function(sroa,early-cse))")?;
        Ok(self.merge_copies())
    }

    fn run(&self, passes: &CStr) -> Result<(), CodegenError> {
        // SAFETY: the module and the machine are alive, and the options are freed after their last use.
        // `LLVMGetErrorMessage` frees the error.
        unsafe {
            let options = LLVMCreatePassBuilderOptions();
            let error = LLVMRunPasses(self.module, passes.as_ptr(), self.machine, options);
            LLVMDisposePassBuilderOptions(options);
            if error.is_null() {
                return Ok(());
            }
            let text = LLVMGetErrorMessage(error);
            let message = CStr::from_ptr(text).to_string_lossy().into_owned();
            LLVMDisposeErrorMessage(text);
            Err(CodegenError::Llvm(message))
        }
    }

    pub fn ir(&self) -> String {
        // SAFETY: the function returns a new text.
        unsafe { take_text(LLVMPrintModuleToString(self.module)) }
    }

    /// Turns the module into the content of an object file.
    pub fn object(&self) -> Result<Vec<u8>, CodegenError> {
        let (mut message, mut buffer) = (ptr::null_mut(), ptr::null_mut());
        let kind = LLVMCodeGenFileType::LLVMObjectFile;
        // SAFETY: LLVM sets the message if it fails, and the buffer if it doesn't. The content is copied before
        // the buffer is freed.
        unsafe {
            let (machine, module) = (self.machine, self.module);
            if LLVMTargetMachineEmitToMemoryBuffer(machine, module, kind, &mut message, &mut buffer) != 0 {
                return Err(CodegenError::Llvm(take_text(message)));
            }
            let start = LLVMGetBufferStart(buffer).cast::<u8>();
            let object = std::slice::from_raw_parts(start, LLVMGetBufferSize(buffer)).to_vec();
            LLVMDisposeMemoryBuffer(buffer);
            Ok(object)
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session owns all four, and frees them once, the context after what is inside it.
        unsafe {
            LLVMDisposeBuilder(self.builder);
            LLVMDisposeModule(self.module);
            LLVMContextDispose(self.context);
            LLVMDisposeTargetMachine(self.machine);
        }
    }
}

/// Describes a program to debuggers. [`InfoBuilder::finish`] must be called at the end.
///
/// Sizes and offsets are in bytes here.
pub struct InfoBuilder<'a> {
    session: &'a Session,
    builder: LLVMDIBuilderRef,
}

const BITS: u64 = 8;

/// The kinds of types that have no function of their own. These are numbers from the DWARF standard.
const STRUCT_TAG: u32 = 0x13;
const CONST_TAG: u32 = 0x26;
/// The step from an address to what is there.
const DEREF: u64 = 0x06;

impl<'a> InfoBuilder<'a> {
    /// Starts the description in Microsoft's format. `compiler` is its name and version.
    pub fn new(session: &'a Session, main_file: &str, compiler: &str, is_optimized: bool) -> Self {
        // SAFETY: the module is alive, and LLVM copies all texts. Null pointers with the length 0 are empty texts.
        unsafe {
            for (name, value) in [("CodeView", 1), ("Debug Info Version", LLVMDebugMetadataVersion())] {
                let value = session.int(session.int_type(32), value.into(), false);
                let value = LLVMValueAsMetadata(value.0);
                let behavior = LLVMModuleFlagBehavior::LLVMModuleFlagBehaviorWarning;
                LLVMAddModuleFlag(session.module, behavior, name.as_ptr().cast(), name.len(), value);
            }
            let this = Self { session, builder: LLVMCreateDIBuilder(session.module) };
            LLVMDIBuilderCreateCompileUnit(
                this.builder,
                // Visual Studio reads expressions in this language.
                LLVMDWARFSourceLanguage::LLVMDWARFSourceLanguageC_plus_plus_14,
                this.file(main_file).0,
                compiler.as_ptr().cast(),
                compiler.len(),
                is_optimized.into(),
                ptr::null(),
                0,
                0,
                ptr::null(),
                0,
                LLVMDWARFEmissionKind::LLVMDWARFEmissionKindFull,
                0,
                0,
                0,
                ptr::null(),
                0,
                ptr::null(),
                0,
            );
            this
        }
    }

    /// A source file, by its whole path.
    pub fn file(&self, path: &str) -> Info {
        // SAFETY: the builder is alive, and LLVM copies the path.
        Info(unsafe {
            LLVMDIBuilderCreateFile(self.builder, path.as_ptr().cast(), path.len(), ptr::null(), 0)
        })
    }

    // Types

    pub fn number_type(&self, name: &str, size: u64, encoding: Encoding) -> Info {
        let (start, length) = (name.as_ptr().cast(), name.len());
        // SAFETY: the builder is alive, and LLVM copies the name.
        Info(unsafe {
            LLVMDIBuilderCreateBasicType(self.builder, start, length, size * BITS, encoding as u32, 0)
        })
    }

    pub fn pointer_type(&self, to: Info) -> Info {
        // SAFETY: the type belongs to this builder.
        Info(unsafe { LLVMDIBuilderCreatePointerType(self.builder, to.0, 8 * BITS, 0, 0, ptr::null(), 0) })
    }

    pub fn const_type(&self, of: Info) -> Info {
        // SAFETY: the type belongs to this builder.
        Info(unsafe { LLVMDIBuilderCreateQualifiedType(self.builder, CONST_TAG, of.0) })
    }

    pub fn array_type(&self, of: Info, count: u64, size: u64) -> Info {
        // SAFETY: the type belongs to this builder, and LLVM only reads the list.
        Info(unsafe {
            let mut range = LLVMDIBuilderGetOrCreateSubrange(self.builder, 0, count as i64);
            LLVMDIBuilderCreateArrayType(self.builder, size * BITS, 0, of.0, &mut range, 1)
        })
    }

    /// A field of a struct.
    pub fn field(&self, name: &str, ty: Info, size: u64, offset: u64) -> Info {
        let (start, length, none) = (name.as_ptr().cast(), name.len(), ptr::null_mut());
        let (size, offset) = (size * BITS, offset * BITS);
        // SAFETY: the type belongs to this builder, and LLVM copies the name.
        Info(unsafe {
            LLVMDIBuilderCreateMemberType(
                self.builder,
                none,
                start,
                length,
                none,
                0,
                size,
                0,
                offset,
                0,
                ty.0,
            )
        })
    }

    /// The fields can lie over each other.
    /// `id` must be different for each one. LLVM keeps equal descriptions only once: if two became equal when a
    /// placeholder is replaced, it would free one of them, and everything that leads to it.
    pub fn struct_type(&self, name: &str, id: &str, size: u64, fields: &[Info]) -> Info {
        let (start, length, none) = (name.as_ptr().cast(), name.len(), ptr::null_mut());
        // SAFETY: `Info` has the layout of LLVM's nodes, the fields belong to this builder, LLVM only reads the list,
        // and copies the name and the id.
        Info(unsafe {
            LLVMDIBuilderCreateStructType(
                self.builder,
                none,
                start,
                length,
                none,
                0,
                size * BITS,
                0,
                0,
                none,
                fields.as_ptr().cast::<LLVMMetadataRef>().cast_mut(),
                fields.len() as u32,
                0,
                none,
                id.as_ptr().cast(),
                id.len(),
            )
        })
    }

    /// Names for the numbers from 0 on.
    pub fn enum_type(&self, name: &str, size: u64, names: &[&str]) -> Info {
        let none = ptr::null_mut();
        // SAFETY: the builder is alive, LLVM only reads the list, and copies the names.
        Info(unsafe {
            let mut names: Vec<LLVMMetadataRef> = (0..)
                .zip(names)
                .map(|(value, name)| {
                    LLVMDIBuilderCreateEnumerator(self.builder, name.as_ptr().cast(), name.len(), value, 1)
                })
                .collect();
            LLVMDIBuilderCreateEnumerationType(
                self.builder,
                none,
                name.as_ptr().cast(),
                name.len(),
                none,
                0,
                size * BITS,
                0,
                names.as_mut_ptr(),
                names.len() as u32,
                self.number_type("tag", size, Encoding::Unsigned).0,
            )
        })
    }

    /// Stands for a struct until [`replace`](Self::replace) is called, so that types can lead back to themselves.
    pub fn placeholder(&self, name: &str) -> Info {
        let (start, length, none) = (name.as_ptr().cast(), name.len(), ptr::null_mut());
        // SAFETY: the builder is alive, and LLVM copies the name.
        Info(unsafe {
            LLVMDIBuilderCreateReplaceableCompositeType(
                self.builder,
                STRUCT_TAG,
                start,
                length,
                none,
                none,
                0,
                0,
                0,
                0,
                0,
                ptr::null(),
                0,
            )
        })
    }

    /// Puts a type in the place of a `placeholder` everywhere. The placeholder must not be used any more.
    pub fn replace(&self, placeholder: Info, ty: Info) {
        // SAFETY: both belong to this builder. The placeholder is a temporary node, which this frees.
        unsafe { LLVMMetadataReplaceAllUsesWith(placeholder.0, ty.0) };
    }

    // Functions and variables

    /// Describes a function that starts on this line. `types` has that of the result, if there is one, and those of the
    /// parameters. The result is the scope of the whole function.
    pub fn function(
        &self,
        function: Function,
        name: &str,
        (file, line): (Info, u32),
        types: &[Option<Info>],
        is_optimized: bool,
    ) -> Info {
        let mut types: Vec<_> = types.iter().map(|ty| ty.map_or(ptr::null_mut(), |ty| ty.0)).collect();
        let (start, length) = (name.as_ptr().cast(), name.len());
        // SAFETY: the function, the file and the types belong to this session, LLVM only reads the list, and copies the
        // name.
        unsafe {
            let (list, count) = (types.as_mut_ptr(), types.len() as u32);
            let ty = LLVMDIBuilderCreateSubroutineType(self.builder, file.0, list, count, LLVMDIFlagZero);
            let scope = LLVMDIBuilderCreateFunction(
                self.builder,
                file.0,
                start,
                length,
                ptr::null(),
                0,
                file.0,
                line,
                ty,
                1,
                1,
                line,
                LLVMDIFlagPrototyped,
                is_optimized.into(),
            );
            LLVMSetSubprogram(function.value, scope);
            Info(scope)
        }
    }

    /// A scope inside another one, which starts on this line.
    pub fn scope(&self, parent: Info, file: Info, line: u32) -> Info {
        // SAFETY: the scope and the file belong to this builder.
        Info(unsafe { LLVMDIBuilderCreateLexicalBlock(self.builder, parent.0, file.0, line, 0) })
    }

    /// A position in the source. It has no column, since Microsoft's debuggers would also need to know where the
    /// expression ends.
    pub fn position(&self, line: u32, scope: Info) -> Info {
        let (context, nowhere) = (self.session.context, ptr::null_mut());
        // SAFETY: the context is alive, and the scope belongs to it.
        Info(unsafe { LLVMDIBuilderCreateDebugLocation(context, line, 0, scope.0, nowhere) })
    }

    /// Says that a variable is at this address in its whole scope, or where the pointer at this address leads. This is
    /// written to the end of the block that is being filled.
    pub fn variable(
        &self,
        kind: VariableKind,
        name: &str,
        (scope, file, line): (Info, Info, u32),
        ty: Info,
        (address, is_pointer): (Value, bool),
    ) {
        let (start, length) = (name.as_ptr().cast(), name.len());
        let mut steps = [DEREF];
        let step_count = usize::from(is_pointer);
        // SAFETY: everything belongs to this session, LLVM only reads the list, and copies the name.
        unsafe {
            let (builder, scope, file) = (self.builder, scope.0, file.0);
            let variable = match kind {
                VariableKind::Parameter(number) => LLVMDIBuilderCreateParameterVariable(
                    builder, scope, start, length, number, file, line, ty.0, 0, 0,
                ),
                VariableKind::Local => {
                    LLVMDIBuilderCreateAutoVariable(builder, scope, start, length, file, line, ty.0, 0, 0, 0)
                }
            };
            let steps = LLVMDIBuilderCreateExpression(builder, steps.as_mut_ptr(), step_count);
            let position = self.position(line, Info(scope)).0;
            let block = LLVMGetInsertBlock(self.session.builder);
            LLVMDIBuilderInsertDeclareRecordAtEnd(builder, address.0, variable, steps, position, block);
        }
    }

    /// Describes memory from [`Session::new_global`].
    pub fn global(&self, global: Value, name: &str, (file, line): (Info, u32), ty: Info) {
        let (start, length) = (name.as_ptr().cast(), name.len());
        // SAFETY: everything belongs to this session, and LLVM copies the name.
        unsafe {
            let info = LLVMDIBuilderCreateGlobalVariableExpression(
                self.builder,
                file.0,
                start,
                length,
                ptr::null(),
                0,
                file.0,
                line,
                ty.0,
                1,
                LLVMDIBuilderCreateExpression(self.builder, ptr::null_mut(), 0),
                ptr::null_mut(),
                0,
            );
            let kind = LLVMGetMDKindIDInContext(self.session.context, c"dbg".as_ptr(), 3);
            LLVMGlobalSetMetadata(global.0, kind, info);
        }
    }

    /// Completes the description.
    pub fn finish(self) {
        // SAFETY: the builder is alive.
        unsafe { LLVMDIBuilderFinalize(self.builder) };
    }
}

impl Drop for InfoBuilder<'_> {
    fn drop(&mut self) {
        // SAFETY: this owns the builder and frees it once. The session is still alive.
        unsafe { LLVMDisposeDIBuilder(self.builder) };
    }
}
