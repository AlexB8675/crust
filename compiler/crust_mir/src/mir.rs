//! The data structures of the MIR.

use crust_hir::{BinaryOp, UnaryOp};
use crust_resolve::FnId;
use crust_source::{Id, IdVec, Ident, Span};
use crust_typeck::{Signature, Type, TypeId, Types};

crust_source::define_id!(
    /// A place in a [`Body`] that holds one value. `_0` is the return value, then come the parameters.
    pub struct Slot
);

crust_source::define_id!(
    /// A block in a [`Body`]. `bb0` is where the function starts.
    pub struct BlockId
);

impl Slot {
    pub const RETURN: Self = Self(0);
}

impl BlockId {
    pub const ENTRY: Self = Self(0);
}

pub struct Program {
    pub fns: IdVec<FnId, Function>,
    pub main: Option<FnId>,
}

pub struct Function {
    pub name: Ident,
    pub is_extern: bool,
    pub signature: Signature,
    /// `None` for `extern` functions.
    pub body: Option<Body>,
}

pub struct Body {
    pub slots: IdVec<Slot, SlotDecl>,
    pub param_count: u32,
    pub blocks: IdVec<BlockId, Block>,
}

pub struct SlotDecl {
    pub ty: TypeId,
    /// `None` for the return value and for temporary values.
    pub name: Option<Ident>,
    pub mutable: bool,
}

/// Steps that run one after the other, and what happens after them.
pub struct Block {
    pub statements: Vec<Statement>,
    pub terminator: Terminator,
}

pub struct Statement {
    pub kind: StatementKind,
    pub span: Span,
}

/// Only `Assign` does anything. The others mark what the source does to its variables, for the checks, and
/// `simplify` removes them.
pub enum StatementKind {
    Assign {
        target: Slot,
        value: Rvalue,
    },
    /// A `let` without a value: from here on, the variable has none.
    Declare(Slot),
    /// The source uses the value of a variable.
    Read(Slot),
    /// The source has just assigned to a variable. The first value in `let x = 1;` is not marked.
    Change(Slot),
}

/// A value that needs no computation.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Operand {
    Slot(Slot),
    Int(i128, TypeId),
    Float(f64, TypeId),
    Bool(bool),
    Unit,
}

/// A single computation. It never fails and has no effects.
pub enum Rvalue {
    Use(Operand),
    Unary(UnaryOp, Operand),
    /// Both sides have the same type, shifts included. Integers wrap.
    Binary(BinaryOp, Operand, Operand),
    /// Whether an integer `+`, `-` or `*` gives a result that doesn't fit.
    Overflows(BinaryOp, Operand, Operand),
    Cast(Operand, TypeId),
}

pub struct Terminator {
    pub kind: TerminatorKind,
    pub span: Span,
}

pub enum TerminatorKind {
    Goto(BlockId),
    If {
        cond: Operand,
        then: BlockId,
        otherwise: BlockId,
    },
    Call {
        callee: FnId,
        args: Vec<Operand>,
        target: Slot,
        next: BlockId,
    },
    /// Ends the program with a message unless `cond` is `expected`.
    Assert {
        cond: Operand,
        expected: bool,
        panic: PanicKind,
        next: BlockId,
    },
    Return,
    /// Stands at the end of blocks that nothing jumps to.
    Unreachable,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PanicKind {
    /// The operator is `+`, `-` or `*`.
    Overflow(BinaryOp),
    NegOverflow,
    ShiftTooLarge,
    DivideByZero,
    DivideOverflow,
}

impl PanicKind {
    pub fn message(self) -> &'static str {
        match self {
            PanicKind::Overflow(BinaryOp::Sub) => "overflow in subtraction",
            PanicKind::Overflow(BinaryOp::Mul) => "overflow in multiplication",
            PanicKind::Overflow(_) => "overflow in addition",
            PanicKind::NegOverflow => "overflow in negation",
            PanicKind::ShiftTooLarge => "shift amount too large",
            PanicKind::DivideByZero => "division by zero",
            PanicKind::DivideOverflow => "overflow in division",
        }
    }
}

impl Body {
    /// The blocks that can be reached, in an order where each one comes before the blocks it leads to,
    /// except where a loop jumps back.
    pub fn reverse_postorder(&self) -> Vec<BlockId> {
        let mut seen = vec![false; self.blocks.len()];
        seen[BlockId::ENTRY.index()] = true;
        let mut order = Vec::new();
        let mut path = vec![(BlockId::ENTRY, self.blocks[BlockId::ENTRY].terminator.kind.targets())];
        while let Some((block, targets)) = path.last_mut() {
            match targets.next() {
                Some(target) if !std::mem::replace(&mut seen[target.index()], true) => {
                    path.push((target, self.blocks[target].terminator.kind.targets()));
                }
                Some(_) => {}
                None => {
                    order.push(*block);
                    path.pop();
                }
            }
        }
        order.reverse();
        order
    }

    /// The type of an operand. Its slot must exist.
    pub fn type_of(&self, operand: &Operand, types: &Types) -> Type {
        match operand {
            Operand::Slot(slot) => types.get(self.slots[*slot].ty),
            Operand::Int(_, ty) | Operand::Float(_, ty) => types.get(*ty),
            Operand::Bool(_) => Type::Bool,
            Operand::Unit => Type::Unit,
        }
    }
}

impl Rvalue {
    pub fn for_each_operand(&self, mut visit: impl FnMut(&Operand)) {
        match self {
            Rvalue::Use(operand) | Rvalue::Unary(_, operand) | Rvalue::Cast(operand, _) => visit(operand),
            Rvalue::Binary(_, left, right) | Rvalue::Overflows(_, left, right) => {
                visit(left);
                visit(right);
            }
        }
    }
}

impl TerminatorKind {
    pub fn for_each_operand(&self, mut visit: impl FnMut(&Operand)) {
        match self {
            TerminatorKind::If { cond, .. } | TerminatorKind::Assert { cond, .. } => visit(cond),
            TerminatorKind::Call { args, .. } => args.iter().for_each(visit),
            TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable => {}
        }
    }

    /// The blocks that can run next.
    pub fn targets(&self) -> impl Iterator<Item = BlockId> + use<> {
        let (first, second) = match *self {
            TerminatorKind::Goto(next)
            | TerminatorKind::Call { next, .. }
            | TerminatorKind::Assert { next, .. } => (Some(next), None),
            TerminatorKind::If { then, otherwise, .. } => (Some(then), Some(otherwise)),
            TerminatorKind::Return | TerminatorKind::Unreachable => (None, None),
        };
        first.into_iter().chain(second)
    }

    pub fn for_each_target_mut(&mut self, mut visit: impl FnMut(&mut BlockId)) {
        match self {
            TerminatorKind::Goto(next)
            | TerminatorKind::Call { next, .. }
            | TerminatorKind::Assert { next, .. } => visit(next),
            TerminatorKind::If { then, otherwise, .. } => {
                visit(then);
                visit(otherwise);
            }
            TerminatorKind::Return | TerminatorKind::Unreachable => {}
        }
    }
}
