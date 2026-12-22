//! Generates the code of one function.
//!
//! Every slot becomes a place in memory, which LLVM turns into registers.

use crust_hir::{BinaryOp, UnaryOp};
use crust_mir::{
    BlockId, Body, Operand, PanicKind, Rvalue, Slot, Statement, StatementKind, Terminator, TerminatorKind,
};
use crust_resolve::FnId;
use crust_source::{IdVec, Span};
use crust_typeck::{Type, TypeId};
use llvm_sys::{LLVMIntPredicate, LLVMOpcode, LLVMRealPredicate};

use crate::llvm::{Block, Function, Session, Value};
use crate::{Module, value_type};

/// Writes the body of a function that has been declared.
pub fn define(module: &mut Module, id: FnId, body: &Body) {
    let (session, function) = (module.session, module.function(id));
    let start = session.block(function, "start");
    let names = (0..body.blocks.len()).map(|index| format!("bb{index}"));
    let blocks = names.map(|name| session.block(function, &name)).collect();

    session.continue_in(start);
    let types = module.input.types;
    let allocate = |ty| match types.get(ty) {
        Type::Bool => Some(session.allocate(session.int_type(8))),
        _ => value_type(session, types, ty).map(|ty| session.allocate(ty)),
    };
    let slots: IdVec<Slot, _> = body.slots.iter().map(|decl| allocate(decl.ty)).collect();
    let mut generator = FunctionGenerator { module, session, function, body, slots, blocks };

    // Parameters without content have no place and are not passed.
    let params = generator.slots.iter_enumerated().skip(1).take(body.param_count as usize);
    let passed: Vec<_> = params.filter(|(_, place)| place.is_some()).map(|(slot, _)| slot).collect();
    for (index, slot) in passed.into_iter().enumerate() {
        generator.store(slot, Some(session.param(function, index)));
    }
    session.jump(generator.blocks[BlockId::ENTRY]);

    for (id, block) in body.blocks.iter_enumerated() {
        session.continue_in(generator.blocks[id]);
        block.statements.iter().for_each(|statement| generator.statement(statement));
        generator.terminator(&block.terminator);
    }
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

/// Values without content, like `()`, are `None` everywhere.
struct FunctionGenerator<'a, 'm> {
    module: &'a mut Module<'m>,
    session: &'m Session,
    function: Function,
    body: &'a Body,
    /// Where each slot is in memory.
    slots: IdVec<Slot, Option<Value>>,
    blocks: IdVec<BlockId, Block>,
}

impl FunctionGenerator<'_, '_> {
    fn type_of(&self, operand: &Operand) -> Type {
        self.body.type_of(operand, self.module.input.types)
    }

    fn llvm_type(&self, ty: TypeId) -> crate::llvm::Type {
        value_type(self.session, self.module.input.types, ty).expect("numbers have content")
    }

    fn is_bool(&self, slot: Slot) -> bool {
        self.module.input.types.get(self.body.slots[slot].ty) == Type::Bool
    }

    /// Stores a value in its slot. In memory, a `bool` is a byte.
    fn store(&self, slot: Slot, value: Option<Value>) {
        let (Some(place), Some(value)) = (self.slots[slot], value) else { return };
        let value = match self.is_bool(slot) {
            true => self.session.cast(LLVMOpcode::LLVMZExt, value, self.session.int_type(8)),
            false => value,
        };
        self.session.store(value, place);
    }

    fn load(&self, slot: Slot) -> Option<Value> {
        let place = self.slots[slot]?;
        if self.is_bool(slot) {
            let byte = self.session.load(self.session.int_type(8), place);
            return Some(self.session.cast(LLVMOpcode::LLVMTrunc, byte, self.session.int_type(1)));
        }
        Some(self.session.load(self.llvm_type(self.body.slots[slot].ty), place))
    }

    fn operand(&self, operand: &Operand) -> Option<Value> {
        match operand {
            Operand::Slot(slot) => self.load(*slot),
            Operand::Int(value, ty) => {
                let signed = Kind::of(self.type_of(operand)) == Kind::Signed;
                Some(self.session.int(self.llvm_type(*ty), *value, signed))
            }
            Operand::Float(value, ty) => Some(self.session.float(self.llvm_type(*ty), *value)),
            Operand::Bool(value) => {
                Some(self.session.int(self.session.int_type(1), i128::from(*value), false))
            }
            Operand::Unit => None,
        }
    }

    /// The value of an operand that is known to be a number or a `bool`.
    fn scalar(&self, operand: &Operand) -> Value {
        self.operand(operand).expect("operators work on numbers and `bool`")
    }

    fn statement(&self, statement: &Statement) {
        if let StatementKind::Assign { target, value } = &statement.kind {
            let value = self.rvalue(value);
            self.store(*target, value);
        }
    }

    fn rvalue(&self, value: &Rvalue) -> Option<Value> {
        Some(match value {
            Rvalue::Use(operand) => return self.operand(operand),
            Rvalue::Unary(op, operand) => {
                let (kind, value) = (Kind::of(self.type_of(operand)), self.scalar(operand));
                match (op, kind) {
                    (UnaryOp::Not, _) => self.session.not(value),
                    (UnaryOp::Neg, Kind::Float) => self.session.negate_float(value),
                    (UnaryOp::Neg, _) => self.session.negate(value),
                }
            }
            Rvalue::Binary(op, left, right) => self.binary(*op, left, right),
            Rvalue::Overflows(op, left, right) => self.overflows(*op, left, right),
            Rvalue::Cast(operand, to) => self.cast(operand, *to),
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
            _ => 1,
        };
        let opcode = match (Kind::of(from), Kind::of(to)) {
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
            TerminatorKind::Call { callee, args, target, next } => {
                let args: Vec<_> = args.iter().filter_map(|arg| self.operand(arg)).collect();
                let result = self.session.call(self.module.function(*callee), &args);
                self.store(*target, Some(result));
                self.session.jump(self.blocks[*next]);
            }
            TerminatorKind::Assert { cond, expected, panic, next } => {
                let (cond, next) = (self.scalar(cond), self.blocks[*next]);
                let failed = self.session.block(self.function, "panic");
                let (if_true, if_false) = if *expected { (next, failed) } else { (failed, next) };
                self.session.branch(cond, if_true, if_false);
                self.session.continue_in(failed);
                self.panic(*panic, terminator.span);
            }
            TerminatorKind::Return => match self.load(Slot::RETURN) {
                Some(value) => self.session.return_value(value),
                None => self.session.return_nothing(),
            },
            TerminatorKind::Unreachable => self.session.unreachable(),
        }
    }

    /// Ends the program with a message that says where it happened.
    fn panic(&mut self, panic: PanicKind, span: Span) {
        let sources = self.module.input.sources;
        let (path, at) = (sources.path(span.file), sources.location(span.file, span.start));
        let text = format!("panic at {}:{}:{}: {}\n", path.display(), at.line, at.column, panic.message());
        let length = self.session.int(self.session.int_type(64), text.len() as i128, false);
        let function = self.module.panic();
        self.session.call(function, &[self.session.text(&text), length]);
        self.session.unreachable();
    }
}
