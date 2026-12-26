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
    /// Whether the program panics when a calculation has no result or one that doesn't fit, when an index or a range
    /// isn't inside its array, slice or text, when a range cuts a character in half, and when a matched value changes
    /// to one without an arm. Otherwise, integers wrap, and everything else must not happen.
    pub checks: bool,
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
    let scope = ScopeId::FUNCTION;
    slots.push(SlotDecl { ty: signature.ret, name: None, mutable: false, address_taken: false, scope });
    for (id, local) in body.locals.iter_enumerated() {
        let (ty, name) = (body_types.locals[id], Some(local.name));
        slots.push(SlotDecl { ty, name, mutable: local.mutable, address_taken: false, scope });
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
        scopes: IdVec::from_iter([Scope { parent: None, span: function.span }]),
        scope,
        blocks: IdVec::new(),
        last: BlockId::ENTRY,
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
    /// The next one in the finished function.
    next: Option<BlockId>,
    /// For the body of an arm, the last block that tests its pattern or condition. The two belong together, but the
    /// body is only built after the tests for all arms.
    test: Option<BlockId>,
}

struct LoopBlocks {
    id: hir::LoopId,
    /// Where the next round starts.
    start: BlockId,
    exit: BlockId,
    /// Where the value of the loop goes.
    target: Option<Place>,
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
    scopes: IdVec<ScopeId, Scope>,
    /// The scope of what is being built.
    scope: ScopeId,
    blocks: IdVec<BlockId, PendingBlock>,
    /// The next block that is entered comes after this one in the finished function.
    last: BlockId,
    /// The block being filled, or `None` where the code can't be reached. Nothing is built there.
    current: Option<BlockId>,
    loops: Vec<LoopBlocks>,
}

impl Builder<'_> {
    fn function(mut self, param_count: usize, span: Span) -> Body {
        self.current = Some(self.new_block());
        self.expr_into(self.return_place(), self.body.root);
        // This happens at the closing brace.
        self.terminate(TerminatorKind::Return, Span { start: span.end - 1, ..span });
        Body {
            slots: self.slots,
            param_count: param_count as u32,
            scopes: self.scopes,
            blocks: in_order(self.blocks, span),
            projections: self.projections,
        }
    }

    /// Opens a scope for the variables of a pattern, if it has any. It lasts until the caller sets the old one again.
    fn open_scope(&mut self, pattern: &hir::Pattern) {
        if pattern.has_variables() && self.current.is_some() {
            self.scope = self.scopes.push(Scope { parent: Some(self.scope), span: pattern.span });
            self.declare(pattern);
        }
    }

    /// Puts the variables of a pattern into the current scope.
    fn declare(&mut self, pattern: &hir::Pattern) {
        if let hir::PatternKind::Bind(local) = pattern.kind {
            self.slots[slot_of(local)].scope = self.scope;
        }
        pattern.parts().for_each(|part| self.declare(part));
    }

    /// Where a returned value goes, or `None` when there is nothing to return.
    fn return_place(&self) -> Option<Place> {
        (self.slots[Slot::RETURN].ty != TypeId::UNIT).then_some(Slot::RETURN.into())
    }

    fn temporary(&mut self, ty: TypeId) -> Slot {
        let scope = self.scope;
        self.slots.push(SlotDecl { ty, name: None, mutable: false, address_taken: false, scope })
    }

    fn new_block(&mut self) -> BlockId {
        self.blocks.push(PendingBlock::default())
    }

    /// Continues in `block`, or stops building if nothing jumps to it.
    fn enter(&mut self, block: BlockId) {
        self.current = self.blocks[block].is_target.then_some(block);
        if self.current.is_some() {
            self.blocks[block].next = self.blocks[self.last].next.replace(block);
            self.last = block;
        }
    }

    /// Ends the current block.
    fn terminate(&mut self, kind: TerminatorKind, span: Span) {
        if let Some(current) = self.current.take() {
            for target in kind.targets() {
                self.blocks[target].is_target = true;
            }
            self.blocks[current].terminator = Some(Terminator { kind, span, scope: self.scope });
        }
    }

    fn goto(&mut self, target: BlockId, span: Span) {
        self.terminate(TerminatorKind::Goto(target), span);
    }

    fn statement(&mut self, kind: StatementKind, span: Span) {
        if let Some(current) = self.current {
            self.blocks[current].statements.push(Statement { kind, span, scope: self.scope });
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

/// The finished blocks in their order, without those that nothing jumps to. Only `Unreachable` ends a block that isn't
/// finished.
fn in_order(mut blocks: IdVec<BlockId, PendingBlock>, span: Span) -> IdVec<BlockId, Block> {
    let mut new_ids = vec![None; blocks.len()];
    let order: Vec<_> = std::iter::successors(Some(BlockId::ENTRY), |block| blocks[*block].next).collect();
    let is_left = |id: &BlockId| blocks[*id].is_target && blocks[*id].terminator.is_none();
    let order: Vec<_> = order.iter().copied().chain(blocks.ids().filter(is_left)).collect();
    for (index, block) in order.iter().enumerate() {
        new_ids[block.index()] = Some(BlockId::from_index(index));
    }
    let finish = |id: &BlockId| {
        let block = std::mem::take(&mut blocks[*id]);
        let (kind, scope) = (TerminatorKind::Unreachable, ScopeId::FUNCTION);
        let mut terminator = block.terminator.unwrap_or(Terminator { kind, span, scope });
        let new_id = |id: BlockId| new_ids[id.index()].expect("something jumps to it");
        terminator.kind.for_each_target_mut(|target| *target = new_id(*target));
        Block { statements: block.statements, terminator }
    };
    order.iter().map(finish).collect()
}
