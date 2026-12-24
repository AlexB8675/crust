//! Turns HIR into MIR.
//!
//! `expressions` flattens the tree into steps, `places` finds the memory that is read and written, `arithmetic`
//! adds the checks that operators need, and `arrays` those for values that lie next to each other. `matches` turns
//! patterns into tests.

mod arithmetic;
mod arrays;
mod expressions;
mod matches;
mod places;

use crust_hir as hir;
use crust_resolve::FnId;
use crust_source::{Id, IdVec, Interner, Span, parallel};
use crust_typeck::{Adjustment, BodyTypes, Builtin, Member, Type, TypeId, Typed, Types};

use crate::mir::*;

#[derive(Clone, Copy, Debug)]
pub struct BuildOptions {
    /// Whether `+`, `-`, `*`, negation and shifts panic when the result doesn't fit.
    pub overflow_checks: bool,
}

/// Builds every function and global variable of a program that has no errors.
///
/// The result still has marks for the checks, and one block per step of control flow. Run
/// [`check_initialized`](crate::check_initialized) on it, then [`simplify`](crate::simplify).
pub fn build(program: &hir::Program, typed: &Typed, names: &Interner, options: BuildOptions) -> Program {
    let functions = program.fns.iter_enumerated();
    let fns = parallel::map(
        functions,
        |(_, function)| function.span.length(),
        |(id, function)| Function {
            name: function.name,
            path: program.function_path(function, names),
            is_extern: function.is_extern,
            signature: typed.signatures[id].clone(),
            body: body(id, function, typed, options),
            span: function.span,
        },
    );
    let global = |(written, known): (&hir::Global, &crust_typeck::Global)| {
        let path = program.modules.full_path(written.body.module, names.get(written.name.name), names);
        let value = known.value.clone().expect("only programs without errors are built");
        Global { name: written.name, path, mutable: written.mutable, ty: known.ty, value }
    };
    let consts = program.consts.iter().zip(typed.consts.iter()).map(global).collect();
    let statics = program.statics.iter().zip(typed.statics.iter()).map(global).collect();
    Program { fns: fns.into_iter().collect(), consts, statics, main: program.main }
}

/// Builds the body of a function, if it has one.
fn body(id: FnId, function: &hir::Function, typed: &Typed, options: BuildOptions) -> Option<Body> {
    let (body, body_types) = (function.body.as_ref()?, typed.bodies[id].as_ref()?);
    let (types, signature) = (&typed.types, &typed.signatures[id]);
    let mut slots = IdVec::new();
    slots.push(SlotDecl { ty: signature.ret, name: None, mutable: false, address_taken: false });
    for (id, local) in body.locals.iter_enumerated() {
        let (ty, name) = (body_types.locals[id], Some(local.name));
        slots.push(SlotDecl { ty, name, mutable: local.mutable, address_taken: false });
    }
    for (id, _) in body.exprs.iter_enumerated() {
        if let Some(local) = variable_with_address(id, body, body_types, types) {
            slots[slot_of(local)].address_taken = true;
        }
    }
    let builder = Builder {
        body,
        body_types,
        types,
        typed,
        options,
        may_write: may_write(body, body_types),
        slots,
        projections: Vec::new(),
        blocks: IdVec::new(),
        current: None,
        loops: Vec::new(),
    };
    Some(builder.function(signature.params.len(), function.span))
}

fn slot_of(local: hir::LocalId) -> Slot {
    Slot::from_index(local.index() + 1)
}

/// The variable that an expression takes the address of, whole or in part.
fn variable_with_address(
    id: hir::ExprId,
    body: &hir::Body,
    body_types: &BodyTypes,
    types: &Types,
) -> Option<hir::LocalId> {
    let is_array = |id: hir::ExprId| matches!(types.get(body_types.exprs[id]), Type::Array { .. });
    let mut place = match body.exprs[id].kind {
        hir::ExprKind::AddressOf(place) => place,
        hir::ExprKind::Slice { base, .. } if is_array(base) => base,
        hir::ExprKind::MethodCall { base, .. } => {
            let Adjustment { derefs: 0, address } = body_types.adjustment(base) else { return None };
            let gives_pointer = matches!(
                body_types.members.get(&id),
                Some(Member::Builtin(Builtin::AsPtr | Builtin::GetUnchecked))
            );
            if address.is_none() && !(gives_pointer && is_array(base)) {
                return None;
            }
            base
        }
        _ => return None,
    };
    loop {
        place = match body.exprs[place].kind {
            hir::ExprKind::Local(local) => return Some(local),
            hir::ExprKind::Field { base, .. } if body_types.adjustment(base).derefs == 0 => base,
            hir::ExprKind::Index { base, .. } if is_array(base) => base,
            _ => return None,
        }
    }
}

/// For each expression, whether it can change memory that is used outside of it: by an assignment, or by a
/// call that does so through a pointer. Children come before their parents in the array, so one pass is enough.
fn may_write(body: &hir::Body, types: &BodyTypes) -> Vec<bool> {
    use hir::ExprKind::*;
    let mut writes = Vec::with_capacity(body.exprs.len());
    for (id, expr) in body.exprs.iter_enumerated() {
        let mut found = match expr.kind {
            Assign { .. } | AssignOp { .. } | Call { .. } => true,
            MethodCall { .. } => !matches!(types.members.get(&id), Some(Member::Builtin(_))),
            _ => false,
        };
        expr.kind.for_each_child(|child| found |= writes[child.index()]);
        writes.push(found);
    }
    writes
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
    typed: &'a Typed,
    options: BuildOptions,
    may_write: Vec<bool>,
    slots: IdVec<Slot, SlotDecl>,
    projections: Vec<Projection>,
    blocks: IdVec<BlockId, PendingBlock>,
    /// The block being filled, or `None` where the code can't be reached. Nothing is built there.
    current: Option<BlockId>,
    loops: Vec<LoopBlocks>,
}

impl Builder<'_> {
    fn function(mut self, param_count: usize, span: Span) -> Body {
        self.current = Some(self.new_block());
        self.expr_into(self.return_place(), self.body.root);
        self.terminate(TerminatorKind::Return, span);

        let finish = |block: PendingBlock| Block {
            statements: block.statements,
            terminator: block.terminator.unwrap_or(Terminator { kind: TerminatorKind::Unreachable, span }),
        };
        Body {
            slots: self.slots,
            param_count: param_count as u32,
            blocks: self.blocks.into_iter().map(finish).collect(),
            projections: self.projections,
        }
    }

    /// Where a returned value goes, or `None` when there is nothing to return.
    fn return_place(&self) -> Option<Place> {
        (self.slots[Slot::RETURN].ty != TypeId::UNIT).then_some(Slot::RETURN.into())
    }

    fn temporary(&mut self, ty: TypeId) -> Slot {
        self.slots.push(SlotDecl { ty, name: None, mutable: false, address_taken: false })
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

    fn assign(&mut self, target: Place, value: Rvalue, span: Span) {
        self.statement(StatementKind::Assign { target, value }, span);
    }

    /// A new temporary slot with a value.
    fn temporary_with(&mut self, value: Rvalue, ty: TypeId, span: Span) -> Slot {
        let slot = self.temporary(ty);
        self.assign(slot.into(), value, span);
        slot
    }

    /// Stores a value in a new temporary slot.
    fn store(&mut self, value: Rvalue, ty: TypeId, span: Span) -> Operand {
        Operand::Copy(self.temporary_with(value, ty, span).into())
    }

    /// Continues only if `cond` is false, and panics otherwise.
    fn panic_if(&mut self, cond: Operand, panic: PanicKind, span: Span) {
        self.check(cond, false, panic, span);
    }

    /// Continues only if `cond` is true, and panics otherwise.
    fn panic_unless(&mut self, cond: Operand, panic: PanicKind, span: Span) {
        self.check(cond, true, panic, span);
    }

    fn check(&mut self, cond: Operand, expected: bool, panic: PanicKind, span: Span) {
        let next = self.new_block();
        self.terminate(TerminatorKind::Assert { cond, expected, panic, next }, span);
        self.enter(next);
    }
}
