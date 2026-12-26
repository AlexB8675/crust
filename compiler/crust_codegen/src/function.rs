//! Generates the code of one function.
//!
//! Every slot becomes a place in memory, which LLVM turns into registers.

use crust_hir::{BinaryOp, UnaryOp};
use crust_mir::{
    BlockId, Body, Operand, Origins, PanicMessage, Rvalue, ScopeId, Slot, Statement, StatementKind,
    Terminator, TerminatorKind,
};
use crust_resolve::FnId;
use crust_source::{Id, IdVec, Span};
use crust_typeck::{Layout, Type, TypeId, ValueKind};
use llvm_sys::{LLVMIntPredicate, LLVMOpcode, LLVMRealPredicate};

use crate::Module;
use crate::constants::c_text;
use crate::debug_info::FunctionInfo;
use crate::llvm::{Block, Function, Session, Value};
use crate::memory::{Loaded, allocate, scalar_type};
use crate::runtime::RuntimeFunction;

/// Writes the body of a function that has been declared.
pub fn define(module: &mut Module, id: FnId, body: &Body) {
    let (session, function) = (module.session, module.function(id));
    let start = session.block(function, "start");
    let names = (0..body.blocks.len()).map(|index| format!("bb{index}"));
    let blocks = names.map(|name| session.block(function, &name)).collect();

    session.continue_in(start);
    let layouts = module.input.layouts;
    let slots = body.slots.iter_enumerated().map(|(slot, decl)| {
        let layout = layouts.of(decl.ty);
        let has_memory = match layout.value {
            // The caller provides the memory for the return value and the parameters.
            ValueKind::Memory => slot.index() > body.param_count as usize,
            // An empty array can still be indexed. The check before that ends the program.
            ValueKind::Nothing => decl.address_taken || !matches!(decl.ty, TypeId::UNIT | TypeId::NEVER),
            ValueKind::Scalar(_) | ValueKind::Pair(..) => true,
        };
        has_memory.then(|| allocate(session, layout))
    });
    let slots = slots.collect();
    let origins = module.restrict.origins(id, body);
    let info = module.debug_info.as_mut().map(|debug_info| debug_info.function(id, function, body));
    let is_main = id == module.input.main();
    let mut generator = FunctionGenerator {
        module,
        session,
        id,
        function,
        is_main,
        body,
        slots,
        start,
        blocks,
        origins,
        info,
    };
    generator.receive();
    generator.describe_variables();
    // Nothing up to here has a position in the source, so a debugger stops after it.
    session.jump(generator.blocks[BlockId::ENTRY]);

    for (id, block) in body.blocks.iter_enumerated() {
        session.continue_in(generator.blocks[id]);
        let mut has_code = false;
        for statement in &block.statements {
            if statement.kind.is_code() {
                has_code = true;
                generator.start_step(statement.span, statement.scope);
                generator.statement(statement);
            }
        }
        // Going on belongs to the step before it.
        if !has_code || !matches!(block.terminator.kind, TerminatorKind::Goto(_)) {
            generator.start_step(block.terminator.span, block.terminator.scope);
        }
        generator.terminator(&block.terminator);
    }
    session.set_position(None);
}

/// How an operator treats its operands.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Signed,
    Unsigned,
    Float,
}

impl Kind {
    fn of(ty: Type) -> Self {
        match ty {
            Type::Int(ty) if ty.signed() => Kind::Signed,
            Type::Float(_) => Kind::Float,
            _ => Kind::Unsigned,
        }
    }
}

/// See `memory` for how it reads and writes, and `calls` for how it calls functions.
pub struct FunctionGenerator<'a, 'm> {
    pub module: &'a mut Module<'m>,
    pub session: &'m Session,
    pub id: FnId,
    pub function: Function,
    pub is_main: bool,
    pub body: &'a Body,
    /// Where each slot is in memory. `None` for those that have no content.
    pub slots: IdVec<Slot, Option<Value>>,
    /// The first block, which reserves the memory.
    pub start: Block,
    blocks: IdVec<BlockId, Block>,
    /// If it matters for the functions that it calls, see [`Restrict`](crate::restrict::Restrict).
    pub origins: Option<Origins<'a>>,
    /// If debuggers are told about the program.
    info: Option<FunctionInfo>,
}

impl FunctionGenerator<'_, '_> {
    /// Tells debuggers where the variables are.
    fn describe_variables(&mut self) {
        let (Some(debug_info), Some(info)) = (&mut self.module.debug_info, &self.info) else { return };
        for (slot, decl) in self.body.slots.iter_enumerated() {
            if let Some(address) = self.slots[slot] {
                debug_info.variable(info, (slot, decl), self.body.param_count, address);
            }
        }
    }

    /// Everything that is generated after this belongs to a place in the source.
    fn start_step(&self, span: Span, scope: ScopeId) {
        if let (Some(debug_info), Some(info)) = (&self.module.debug_info, &self.info) {
            debug_info.start_step(info, span, scope);
        }
    }

    pub fn layout(&self, ty: TypeId) -> &Layout {
        self.module.input.layouts.of(ty)
    }

    pub fn operand_type(&self, operand: &Operand) -> TypeId {
        self.body.type_of(operand, self.module.input.types)
    }

    pub fn type_of(&self, operand: &Operand) -> Type {
        self.module.input.types.get(self.operand_type(operand))
    }

    /// The type of a number, a `bool` or a pointer.
    fn llvm_type(&self, ty: TypeId) -> crate::llvm::Type {
        match self.layout(ty).value {
            ValueKind::Scalar(kind) => scalar_type(self.session, kind),
            kind => unreachable!("operators don't work on {kind:?}"),
        }
    }

    pub fn operand(&self, operand: &Operand) -> Loaded {
        let constant = match operand {
            Operand::Copy(place) => return self.load(*place),
            Operand::Unit => return Loaded::Nothing,
            Operand::Int(value, ty) => {
                let signed = Kind::of(self.type_of(operand)) == Kind::Signed;
                self.session.int(self.llvm_type(*ty), *value, signed)
            }
            Operand::Float(value, ty) => self.session.float(self.llvm_type(*ty), *value),
            Operand::Bool(value) => self.session.int(self.session.int_type(1), i128::from(*value), false),
            Operand::Char(value) => {
                self.session.int(self.session.int_type(32), u32::from(*value).into(), false)
            }
            Operand::Str(text) => {
                let text = self.module.input.names.get(*text);
                return Loaded::Two(self.session.text(text), self.length(text.len()));
            }
            Operand::CStr(text, _) => c_text(self.session, self.module.input.names.get(*text)),
        };
        Loaded::One(constant)
    }

    fn length(&self, length: usize) -> Value {
        self.session.int(self.session.int_type(64), length as i128, false)
    }

    /// The pointer and the length of a slice or a text.
    fn slice(&self, operand: &Operand) -> (Value, Value) {
        match self.operand(operand) {
            Loaded::Two(pointer, length) => (pointer, length),
            _ => unreachable!("a slice has two parts"),
        }
    }

    /// The value of an operand that is known to be a number, a `bool` or a pointer.
    pub fn scalar(&self, operand: &Operand) -> Value {
        match self.operand(operand) {
            Loaded::One(value) => value,
            _ => unreachable!("operators only work on simple values"),
        }
    }

    fn statement(&mut self, statement: &Statement) {
        match &statement.kind {
            StatementKind::Assign { target, value: Rvalue::Repeat(value, len) } => {
                self.fill(*target, value, *len);
            }
            StatementKind::Assign { target, value } => {
                let value = self.rvalue(value);
                self.store(*target, value);
            }
            StatementKind::SetVariant { target, variant } => self.set_variant(*target, *variant),
            StatementKind::Declare(_) | StatementKind::Read(_) | StatementKind::Change(_) => {}
        }
    }

    fn rvalue(&mut self, value: &Rvalue) -> Loaded {
        Loaded::One(match value {
            Rvalue::Use(operand) => return self.operand(operand),
            Rvalue::Unary(op, operand) => {
                let (kind, value) = (Kind::of(self.type_of(operand)), self.scalar(operand));
                match (op, kind) {
                    (UnaryOp::Not, _) => self.session.not(value),
                    (UnaryOp::Neg, Kind::Float) => self.session.negate_float(value),
                    (UnaryOp::Neg, _) => self.session.negate(value),
                }
            }
            Rvalue::Next(value) => {
                let is_signed = Kind::of(self.type_of(value)) == Kind::Signed;
                self.session.next(self.scalar(value), is_signed)
            }
            Rvalue::Binary(op, left, right) => self.binary(*op, left, right),
            Rvalue::Overflows(op, left, right) => self.overflows(*op, left, right),
            // A text is stored like the slice of its bytes.
            Rvalue::Cast(operand, to) if matches!(self.layout(*to).value, ValueKind::Pair(..)) => {
                return self.operand(operand);
            }
            Rvalue::Cast(operand, to) => self.cast(operand, *to),
            Rvalue::AddressOf(place) => {
                self.address(*place, false).expect("a slot whose address is taken has one")
            }
            Rvalue::AddressOfGlobal(id) => self.module.globals[id],
            Rvalue::VariantOf(place) => self.variant_of(*place),
            Rvalue::Offset { pointer, by } => self.offset(pointer, by),
            Rvalue::Distance(left, right) => self.distance(left, right),
            Rvalue::Slice { pointer, len } => return Loaded::Two(self.scalar(pointer), self.scalar(len)),
            Rvalue::Len(slice) => self.slice(slice).1,
            Rvalue::Pointer(slice) => self.slice(slice).0,
            Rvalue::Repeat(..) => unreachable!("arrays are written straight to their place"),
            Rvalue::TextEqual(left, right) => {
                let ((left, left_length), (right, right_length)) = (self.slice(left), self.slice(right));
                self.call_runtime(RuntimeFunction::TextEqual, &[left, left_length, right, right_length])
            }
            Rvalue::IsCharStart { text, at } => {
                let ((text, length), at) = (self.slice(text), self.scalar(at));
                self.call_runtime(RuntimeFunction::IsCharStart, &[text, length, at])
            }
        })
    }

    fn binary(&self, op: BinaryOp, left: &Operand, right: &Operand) -> Value {
        use LLVMOpcode::*;
        let kind = Kind::of(self.type_of(left));
        let (left, right) = (self.scalar(left), self.scalar(right));
        let opcode = match (op, kind) {
            (BinaryOp::Add, Kind::Float) => LLVMFAdd,
            (BinaryOp::Add, _) => LLVMAdd,
            (BinaryOp::Sub, Kind::Float) => LLVMFSub,
            (BinaryOp::Sub, _) => LLVMSub,
            (BinaryOp::Mul, Kind::Float) => LLVMFMul,
            (BinaryOp::Mul, _) => LLVMMul,
            (BinaryOp::Div, Kind::Float) => LLVMFDiv,
            (BinaryOp::Div, Kind::Signed) => LLVMSDiv,
            (BinaryOp::Div, Kind::Unsigned) => LLVMUDiv,
            (BinaryOp::Rem, Kind::Float) => LLVMFRem,
            (BinaryOp::Rem, Kind::Signed) => LLVMSRem,
            (BinaryOp::Rem, Kind::Unsigned) => LLVMURem,
            (BinaryOp::BitAnd, _) => LLVMAnd,
            (BinaryOp::BitOr, _) => LLVMOr,
            (BinaryOp::BitXor, _) => LLVMXor,
            (BinaryOp::Shl, _) => LLVMShl,
            (BinaryOp::Shr, Kind::Signed) => LLVMAShr,
            (BinaryOp::Shr, _) => LLVMLShr,
            (BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge, _) => {
                return self.compare(op, kind, left, right);
            }
        };
        self.session.binary(opcode, left, right)
    }

    /// Any comparison with NaN is false, except `!=`.
    fn compare(&self, op: BinaryOp, kind: Kind, left: Value, right: Value) -> Value {
        use {LLVMIntPredicate::*, LLVMRealPredicate::*};
        let (float, signed, unsigned) = match op {
            BinaryOp::Eq => (LLVMRealOEQ, LLVMIntEQ, LLVMIntEQ),
            BinaryOp::Ne => (LLVMRealUNE, LLVMIntNE, LLVMIntNE),
            BinaryOp::Lt => (LLVMRealOLT, LLVMIntSLT, LLVMIntULT),
            BinaryOp::Le => (LLVMRealOLE, LLVMIntSLE, LLVMIntULE),
            BinaryOp::Gt => (LLVMRealOGT, LLVMIntSGT, LLVMIntUGT),
            BinaryOp::Ge => (LLVMRealOGE, LLVMIntSGE, LLVMIntUGE),
            _ => unreachable!("only comparisons get here"),
        };
        match kind {
            Kind::Float => self.session.compare_floats(float, left, right),
            Kind::Signed => self.session.compare_ints(signed, left, right),
            Kind::Unsigned => self.session.compare_ints(unsigned, left, right),
        }
    }

    fn overflows(&self, op: BinaryOp, left: &Operand, right: &Operand) -> Value {
        let sign = if Kind::of(self.type_of(left)) == Kind::Signed { 's' } else { 'u' };
        let op = match op {
            BinaryOp::Add => "add",
            BinaryOp::Sub => "sub",
            BinaryOp::Mul => "mul",
            _ => unreachable!("other operators don't overflow"),
        };
        let (left, right) = (self.scalar(left), self.scalar(right));
        let name = format!("llvm.{sign}{op}.with.overflow");
        let checked = self.session.intrinsic(&name, &[self.session.type_of(left)]);
        self.session.extract(self.session.call(checked, &[left, right]), 1)
    }

    /// A float that doesn't fit an integer becomes the closest one, and NaN becomes 0.
    fn cast(&self, operand: &Operand, to: TypeId) -> Value {
        use LLVMOpcode::*;
        let (from, value) = (self.type_of(operand), self.scalar(operand));
        let (target, to) = (self.llvm_type(to), self.module.input.types.get(to));
        let bits = |ty| match ty {
            Type::Int(ty) => ty.bits(),
            Type::Float(ty) => ty.bits(),
            Type::Char => 32,
            _ => 1,
        };
        let opcode = match (Kind::of(from), Kind::of(to)) {
            _ if matches!((from, to), (Type::Pointer { .. }, Type::Pointer { .. })) => return value,
            _ if matches!(from, Type::Pointer { .. }) => LLVMPtrToInt,
            _ if matches!(to, Type::Pointer { .. }) => LLVMIntToPtr,
            (Kind::Float, Kind::Float) if bits(to) > bits(from) => LLVMFPExt,
            (Kind::Float, Kind::Float) if bits(to) < bits(from) => LLVMFPTrunc,
            (Kind::Float, Kind::Float) => return value,
            (Kind::Float, kind) => {
                let name = if kind == Kind::Signed { "llvm.fptosi.sat" } else { "llvm.fptoui.sat" };
                let convert = self.session.intrinsic(name, &[target, self.session.type_of(value)]);
                return self.session.call(convert, &[value]);
            }
            (Kind::Signed, Kind::Float) => LLVMSIToFP,
            (Kind::Unsigned, Kind::Float) => LLVMUIToFP,
            _ if bits(to) < bits(from) => LLVMTrunc,
            _ if bits(to) == bits(from) => return value,
            (Kind::Signed, _) => LLVMSExt,
            (Kind::Unsigned, _) => LLVMZExt,
        };
        self.session.cast(opcode, value, target)
    }

    fn terminator(&mut self, terminator: &Terminator) {
        match &terminator.kind {
            TerminatorKind::Goto(next) => self.session.jump(self.blocks[*next]),
            TerminatorKind::If { cond, then, otherwise } => {
                self.session.branch(self.scalar(cond), self.blocks[*then], self.blocks[*otherwise]);
            }
            TerminatorKind::Switch { value, cases, otherwise } => {
                let signed = Kind::of(self.type_of(value)) == Kind::Signed;
                let value = self.scalar(value);
                let ty = self.session.type_of(value);
                let case = |(case, block): &(i128, BlockId)| {
                    (self.session.int(ty, *case, signed), self.blocks[*block])
                };
                let cases: Vec<_> = cases.iter().map(case).collect();
                self.session.switch(value, &cases, self.blocks[*otherwise]);
            }
            TerminatorKind::Call { callee, args, target, next } => {
                self.call(*callee, args, *target);
                self.session.jump(self.blocks[*next]);
            }
            TerminatorKind::Assert { cond, expected, panic, next } => {
                let (cond, next) = (self.scalar(cond), self.blocks[*next]);
                let failed = self.session.block_here(self.function, "panic");
                let (if_true, if_false) = if *expected { (next, failed) } else { (failed, next) };
                self.session.branch(cond, if_true, if_false);
                self.session.continue_in(failed);
                self.panic(panic.message(), terminator.span);
            }
            TerminatorKind::Return => self.return_result(),
            TerminatorKind::Panic(message) => {
                let message = self.module.input.names.get(*message);
                self.panic(PanicMessage::Text(message), terminator.span);
            }
            TerminatorKind::Unreachable => self.session.unreachable(),
        }
    }

    fn call_runtime(&mut self, function: RuntimeFunction, args: &[Value]) -> Value {
        self.session.call(self.module.runtime.get(self.session, function), args)
    }

    /// Ends the program with a message that says where it happened.
    fn panic(&mut self, message: PanicMessage, span: Span) {
        let sources = self.module.input.sources;
        let (path, at) = (sources.display_path(span.file), sources.location(span.file, span.start));
        let start = format!("panic at {path}:{}:{}: ", at.line, at.column);
        match message {
            PanicMessage::Text(message) => {
                let text = format!("{start}{message}\n");
                let args = [self.session.text(&text), self.length(text.len())];
                self.call_runtime(RuntimeFunction::Panic, &args);
            }
            PanicMessage::Numbers([first, second, third], [first_number, second_number]) => {
                let parts = [start + first, second.into(), format!("{third}\n")];
                let [first, second, third] = parts.each_ref().map(|part| self.length(part.len()));
                let (first_number, second_number) = (self.scalar(&first_number), self.scalar(&second_number));
                let text = self.session.text(&parts.concat());
                self.call_runtime(
                    RuntimeFunction::PanicNumbers,
                    &[text, first, first_number, second, second_number, third],
                );
            }
        }
        self.session.unreachable();
    }
}
