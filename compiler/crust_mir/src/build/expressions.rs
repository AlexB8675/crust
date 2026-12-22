//! Flattens expressions into steps.

use crust_hir::{ExprId, ExprKind, FloatValue, UnaryOp};
use crust_source::{Id, Span};
use crust_typeck::{FloatType, Type, TypeId};

use super::{Builder, LoopBlocks};
use crate::mir::*;

impl Builder<'_> {
    fn span(&self, id: ExprId) -> Span {
        self.body.exprs[id].span
    }

    fn type_of(&self, id: ExprId) -> TypeId {
        self.body_types.exprs[id]
    }

    /// Runs an expression and writes its value straight to `target`. Without a target, the value is dropped.
    pub(super) fn expr_into(&mut self, target: Option<Slot>, id: ExprId) {
        if self.current.is_none() {
            return;
        }
        let (body, span) = (self.body, self.span(id));
        if let Some(target) = target
            && self.slots[target].ty == self.common.unit
        {
            self.expr_into(None, id);
            self.assign(target, Rvalue::Use(Operand::Unit), span);
            return;
        }
        match &body.exprs[id].kind {
            ExprKind::Block { stmts, tail } => {
                for &stmt in stmts {
                    self.expr_into(None, stmt);
                }
                if let Some(tail) = tail {
                    self.expr_into(target, *tail);
                }
            }
            ExprKind::If { cond, then, otherwise } => self.if_into(target, *cond, *then, *otherwise, span),
            ExprKind::Loop { body } => {
                let blocks = LoopBlocks { start: self.new_block(), exit: self.new_block() };
                let LoopBlocks { start, exit } = blocks;
                self.goto(start, span);
                self.enter(start);
                self.loops.push(blocks);
                self.expr_into(None, *body);
                self.loops.pop();
                self.goto(start, span);
                self.enter(exit);
            }
            ExprKind::Call { callee, args } => self.call_into(target, *callee, args, self.type_of(id), span),
            ExprKind::Let { local, init } => {
                let slot = self.slot_of(*local);
                match init {
                    Some(init) => self.expr_into(Some(slot), *init),
                    None => self.statement(StatementKind::Declare(slot), span),
                }
            }
            ExprKind::Assign { place, value } => {
                let slot = self.place(*place);
                self.expr_into(Some(slot), *value);
                self.statement(StatementKind::Change(slot), span);
            }
            ExprKind::AssignOp { op, place, value } => {
                // The right side runs before the variable is read.
                let right = self.operand(*value);
                let slot = self.place(*place);
                self.statement(StatementKind::Read(slot), self.span(*place));
                let value = self.arithmetic(*op, Operand::Slot(slot), right, span);
                self.assign(slot, value, span);
                self.statement(StatementKind::Change(slot), span);
            }
            ExprKind::Break => self.goto(self.innermost_loop().exit, span),
            ExprKind::Continue => self.goto(self.innermost_loop().start, span),
            ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr_into(self.return_slot(), *value);
                }
                self.terminate(TerminatorKind::Return, span);
            }
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Bool(_)
            | ExprKind::Local(_)
            | ExprKind::Unary { .. }
            | ExprKind::Binary { .. }
            | ExprKind::Cast { .. } => {
                let value = self.rvalue(id);
                if let Some(target) = target {
                    self.assign(target, value, span);
                }
            }
            ExprKind::Fn(_) | ExprKind::Error => unreachable!("only programs without errors are built"),
        }
    }

    fn innermost_loop(&self) -> &LoopBlocks {
        self.loops.last().expect("lowering reports `break` and `continue` outside a loop")
    }

    fn place(&self, place: ExprId) -> Slot {
        match self.body.exprs[place].kind {
            ExprKind::Local(local) => self.slot_of(local),
            _ => unreachable!("lowering reports other places"),
        }
    }

    fn if_into(
        &mut self,
        target: Option<Slot>,
        cond: ExprId,
        then: ExprId,
        otherwise: Option<ExprId>,
        span: Span,
    ) {
        let then_block = self.new_block();
        let otherwise = otherwise.map(|branch| (branch, self.new_block()));
        let end = self.new_block();
        self.branch(cond, then_block, otherwise.map_or(end, |(_, block)| block));
        self.enter(then_block);
        self.expr_into(target, then);
        self.goto(end, span);
        if let Some((branch, block)) = otherwise {
            self.enter(block);
            self.expr_into(target, branch);
            self.goto(end, span);
        }
        self.enter(end);
    }

    /// Jumps to one of two blocks. `&&`, `||`, `!` and constants become jumps, without storing a `bool`.
    fn branch(&mut self, cond: ExprId, then: BlockId, otherwise: BlockId) {
        let (body, span) = (self.body, self.span(cond));
        match &body.exprs[cond].kind {
            ExprKind::Bool(value) => self.goto(if *value { then } else { otherwise }, span),
            ExprKind::Unary { op: UnaryOp::Not, operand } => self.branch(*operand, otherwise, then),
            ExprKind::If { cond: first, then: if_true, otherwise: Some(if_false) }
                if !(body.is_block(*if_true) && body.is_block(*if_false)) =>
            {
                let second = self.new_block();
                if matches!(body.exprs[*if_false].kind, ExprKind::Bool(false)) {
                    self.branch(*first, second, otherwise);
                    self.enter(second);
                    self.branch(*if_true, then, otherwise);
                } else {
                    self.branch(*first, then, second);
                    self.enter(second);
                    self.branch(*if_false, then, otherwise);
                }
            }
            _ => {
                let cond = self.operand(cond);
                self.terminate(TerminatorKind::If { cond, then, otherwise }, span);
            }
        }
    }

    fn call_into(&mut self, target: Option<Slot>, callee: ExprId, args: &[ExprId], ty: TypeId, span: Span) {
        let ExprKind::Fn(callee) = self.body.exprs[callee].kind else {
            unreachable!("type checking reports calls to anything else");
        };
        let last_assignment = args.iter().rposition(|arg| self.contains_assignment[arg.index()]);
        let operands = args.iter().enumerate().map(|(index, &arg)| {
            let may_change = last_assignment.is_some_and(|last| last > index);
            self.operand_before(arg, may_change)
        });
        let args = operands.collect();
        let target = target.unwrap_or_else(|| self.temporary(ty));
        let next = self.new_block();
        self.terminate(TerminatorKind::Call { callee, args, target, next }, span);
        self.enter(next);
    }

    /// Runs an expression and returns its value. Constants and variables are returned as they are.
    ///
    /// Where the code can't be reached, the result is meaningless and must not be stored.
    pub(super) fn operand(&mut self, id: ExprId) -> Operand {
        let (body, ty) = (self.body, self.type_of(id));
        if let Some(constant) = self.constant(id) {
            return constant;
        }
        match &body.exprs[id].kind {
            ExprKind::Local(local) => {
                let slot = self.slot_of(*local);
                self.statement(StatementKind::Read(slot), self.span(id));
                Operand::Slot(slot)
            }
            ExprKind::Block { stmts, tail: Some(tail) } => {
                for &stmt in stmts {
                    self.expr_into(None, stmt);
                }
                self.operand(*tail)
            }
            _ if matches!(self.types.get(ty), Type::Unit | Type::Never) => {
                self.expr_into(None, id);
                Operand::Unit
            }
            _ => {
                let slot = self.temporary(ty);
                self.expr_into(Some(slot), id);
                Operand::Slot(slot)
            }
        }
    }

    /// Like `operand`, for a value that is used only after something else has run. If that could change the
    /// variable the value comes from, the value is copied first.
    fn operand_before(&mut self, id: ExprId, may_change: bool) -> Operand {
        let operand = self.operand(id);
        match operand {
            Operand::Slot(slot) if may_change && self.slots[slot].mutable => {
                self.store(Rvalue::Use(operand), self.slots[slot].ty, self.span(id))
            }
            _ => operand,
        }
    }

    /// The value of a literal, with a `-` in front of it or not.
    fn constant(&self, id: ExprId) -> Option<Operand> {
        let ty = self.type_of(id);
        match self.body.exprs[id].kind {
            ExprKind::Bool(value) => Some(Operand::Bool(value)),
            ExprKind::Int { value, .. } => Some(Operand::Int(value as i128, ty)),
            ExprKind::Float { value, .. } => Some(Operand::Float(self.float(value, ty), ty)),
            ExprKind::Unary { op: UnaryOp::Neg, operand } => match self.body.exprs[operand].kind {
                ExprKind::Int { value, .. } => Some(Operand::Int(-(value as i128), ty)),
                ExprKind::Float { value, .. } => Some(Operand::Float(-self.float(value, ty), ty)),
                _ => None,
            },
            _ => None,
        }
    }

    fn float(&self, value: FloatValue, ty: TypeId) -> f64 {
        match self.types.get(ty) {
            Type::Float(FloatType::F32) => value.as_f32.into(),
            _ => value.as_f64,
        }
    }

    /// Runs the operands of an operator and returns the computation that is left.
    fn rvalue(&mut self, id: ExprId) -> Rvalue {
        let (body, span) = (self.body, self.span(id));
        if let Some(constant) = self.constant(id) {
            return Rvalue::Use(constant);
        }
        match &body.exprs[id].kind {
            ExprKind::Unary { op, operand } => {
                let operand = self.operand(*operand);
                if *op == UnaryOp::Neg {
                    self.check_negation(operand, span);
                }
                Rvalue::Unary(*op, operand)
            }
            ExprKind::Binary { op, left, right } => {
                let left = self.operand_before(*left, self.contains_assignment[right.index()]);
                let right = self.operand(*right);
                self.arithmetic(*op, left, right, span)
            }
            ExprKind::Cast { value, .. } => {
                let (from, to) = (self.type_of(*value), self.type_of(id));
                let value = self.operand(*value);
                if from == to { Rvalue::Use(value) } else { Rvalue::Cast(value, to) }
            }
            _ => Rvalue::Use(self.operand(id)),
        }
    }

    /// The type of a finished operand.
    pub(super) fn operand_type(&self, operand: Operand) -> TypeId {
        match operand {
            Operand::Slot(slot) => self.slots[slot].ty,
            Operand::Int(_, ty) | Operand::Float(_, ty) => ty,
            Operand::Bool(_) => self.common.bool,
            Operand::Unit => self.common.unit,
        }
    }
}
