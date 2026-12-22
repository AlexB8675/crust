//! Turns HIR into MIR.
//!
//! `expressions` flattens the tree into steps, and `arithmetic` adds the checks that operators need.

mod arithmetic;
mod expressions;

use crust_hir as hir;
use crust_source::{Id, IdVec, Span};
use crust_typeck::{BodyTypes, IntType, Type, TypeId, Typed, Types};

use crate::mir::*;

#[derive(Clone, Copy, Debug)]
pub struct BuildOptions {
    /// Whether `+`, `-`, `*`, negation and shifts panic when the result doesn't fit.
    pub overflow_checks: bool,
}

/// Builds every function of a program that has no errors.
///
/// The result still has marks for the checks, and one block per step of control flow. Run
/// [`check_initialized`](crate::check_initialized) on it, then [`simplify`](crate::simplify).
pub fn build(program: &hir::Program, typed: &mut Typed, options: BuildOptions) -> Program {
    let common = CommonTypes {
        bool: typed.types.intern(Type::Bool),
        unit: typed.types.intern(Type::Unit),
        u64: typed.types.intern(Type::Int(IntType::U64)),
    };
    let mut fns = IdVec::new();
    for (id, function) in program.fns.iter_enumerated() {
        let signature = typed.signatures[id].clone();
        let body = function.body.as_ref().zip(typed.bodies[id].as_ref()).map(|(body, body_types)| {
            let mut slots = IdVec::new();
            slots.push(SlotDecl { ty: signature.ret, name: None, mutable: false });
            for (id, local) in body.locals.iter_enumerated() {
                slots.push(SlotDecl {
                    ty: body_types.locals[id],
                    name: Some(local.name),
                    mutable: local.mutable,
                });
            }
            let builder = Builder {
                body,
                body_types,
                types: &typed.types,
                common,
                options,
                contains_assignment: contains_assignment(body),
                slots,
                blocks: IdVec::new(),
                current: None,
                loops: Vec::new(),
            };
            builder.function(signature.params.len(), function.span)
        });
        fns.push(Function { name: function.name, is_extern: function.is_extern, signature, body });
    }
    Program { fns, main: program.main }
}

/// For each expression, whether it assigns to a variable. Children come before their parents in the array,
/// so one pass is enough.
fn contains_assignment(body: &hir::Body) -> Vec<bool> {
    let mut contains = Vec::with_capacity(body.exprs.len());
    for expr in body.exprs.iter() {
        let mut found = matches!(expr.kind, hir::ExprKind::Assign { .. } | hir::ExprKind::AssignOp { .. });
        expr.kind.for_each_child(|child| found |= contains[child.index()]);
        contains.push(found);
    }
    contains
}

/// Types that the builder needs whatever the program uses.
#[derive(Clone, Copy)]
struct CommonTypes {
    bool: TypeId,
    unit: TypeId,
    u64: TypeId,
}

/// A block that may not be finished yet.
#[derive(Default)]
struct PendingBlock {
    statements: Vec<Statement>,
    terminator: Option<Terminator>,
    /// Whether something jumps here.
    is_target: bool,
}

struct LoopBlocks {
    start: BlockId,
    exit: BlockId,
}

/// Builds one function.
struct Builder<'a> {
    body: &'a hir::Body,
    body_types: &'a BodyTypes,
    types: &'a Types,
    common: CommonTypes,
    options: BuildOptions,
    contains_assignment: Vec<bool>,
    slots: IdVec<Slot, SlotDecl>,
    blocks: IdVec<BlockId, PendingBlock>,
    /// The block being filled, or `None` where the code can't be reached. Nothing is built there.
    current: Option<BlockId>,
    loops: Vec<LoopBlocks>,
}

impl Builder<'_> {
    fn function(mut self, param_count: usize, span: Span) -> Body {
        self.current = Some(self.new_block());
        self.expr_into(self.return_slot(), self.body.root);
        self.terminate(TerminatorKind::Return, span);

        let finish = |block: PendingBlock| Block {
            statements: block.statements,
            terminator: block.terminator.unwrap_or(Terminator { kind: TerminatorKind::Unreachable, span }),
        };
        Body {
            slots: self.slots,
            param_count: param_count as u32,
            blocks: self.blocks.into_iter().map(finish).collect(),
        }
    }

    /// Where a returned value goes, or `None` when there is nothing to return.
    fn return_slot(&self) -> Option<Slot> {
        (self.slots[Slot::RETURN].ty != self.common.unit).then_some(Slot::RETURN)
    }

    fn slot_of(&self, local: hir::LocalId) -> Slot {
        Slot::from_index(local.index() + 1)
    }

    fn temporary(&mut self, ty: TypeId) -> Slot {
        self.slots.push(SlotDecl { ty, name: None, mutable: false })
    }

    fn new_block(&mut self) -> BlockId {
        self.blocks.push(PendingBlock::default())
    }

    /// Continues in `block`, or stops building if nothing jumps to it.
    fn enter(&mut self, block: BlockId) {
        self.current = self.blocks[block].is_target.then_some(block);
    }

    /// Ends the current block.
    fn terminate(&mut self, kind: TerminatorKind, span: Span) {
        if let Some(current) = self.current.take() {
            for target in kind.targets() {
                self.blocks[target].is_target = true;
            }
            self.blocks[current].terminator = Some(Terminator { kind, span });
        }
    }

    fn goto(&mut self, target: BlockId, span: Span) {
        self.terminate(TerminatorKind::Goto(target), span);
    }

    fn statement(&mut self, kind: StatementKind, span: Span) {
        if let Some(current) = self.current {
            self.blocks[current].statements.push(Statement { kind, span });
        }
    }

    fn assign(&mut self, target: Slot, value: Rvalue, span: Span) {
        self.statement(StatementKind::Assign { target, value }, span);
    }

    /// Stores a value in a new temporary slot.
    fn store(&mut self, value: Rvalue, ty: TypeId, span: Span) -> Operand {
        let slot = self.temporary(ty);
        self.assign(slot, value, span);
        Operand::Slot(slot)
    }

    /// Continues only if `cond` is false, and panics otherwise.
    fn panic_if(&mut self, cond: Operand, panic: PanicKind, span: Span) {
        let next = self.new_block();
        self.terminate(TerminatorKind::Assert { cond, expected: false, panic, next }, span);
        self.enter(next);
    }
}
