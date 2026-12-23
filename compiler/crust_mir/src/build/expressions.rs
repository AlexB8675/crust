//! Flattens expressions into steps.

use crust_hir::{BinaryOp, ExprId, ExprKind, FloatValue, UnaryOp};
use crust_source::{Id, Span};
use crust_typeck::{Member, Type, TypeId};

use super::{Builder, LoopBlocks, slot_of};
use crate::mir::*;

impl Builder<'_> {
    pub(super) fn span(&self, id: ExprId) -> Span {
        self.body.exprs[id].span
    }

    pub(super) fn type_of(&self, id: ExprId) -> TypeId {
        self.body_types.exprs[id]
    }

    /// Runs an expression and writes its value straight to `target`. Without a target, the value is dropped.
    ///
    /// The target must not go through a pointer, since the expression could change where that leads.
    pub(super) fn expr_into(&mut self, target: Option<Place>, id: ExprId) {
        if self.current.is_none() {
            return;
        }
        let (body, span) = (self.body, self.span(id));
        if let Some(target) = target
            && self.place_type(target) == TypeId::UNIT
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
            ExprKind::Call { callee, args } => self.call_into(target, id, *callee, Vec::new(), args),
            ExprKind::MethodCall { base, args, .. } => {
                let may_write = args.iter().any(|arg| self.may_write[arg.index()]);
                let receiver = self.receiver(*base, may_write);
                self.call_into(target, id, id, vec![receiver], args);
            }
            ExprKind::Construct { fields, .. } => self.parts_into(target, fields.iter().copied()),
            ExprKind::Tuple(values) => self.parts_into(target, (0..).zip(values.iter().copied())),
            ExprKind::Let { local, init } => {
                let slot = slot_of(*local);
                match init {
                    Some(init) => self.expr_into(Some(slot.into()), *init),
                    None => self.statement(StatementKind::Declare(slot), span),
                }
            }
            ExprKind::Assign { place, value } => self.assignment(*place, *value, span),
            ExprKind::AssignOp { op, place, value } => {
                // The right side runs before the place is found and read.
                let right = self.operand_before(*value, self.may_write[place.index()]);
                let target = self.place(*place);
                self.mark_read(*place);
                let value = self.operator(*op, Operand::Copy(target), right, span);
                self.assign(target, value, span);
                self.mark_change(*place, span);
            }
            ExprKind::Break => self.goto(self.innermost_loop().exit, span),
            ExprKind::Continue => self.goto(self.innermost_loop().start, span),
            ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr_into(self.return_place(), *value);
                }
                self.terminate(TerminatorKind::Return, span);
            }
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Bool(_)
            | ExprKind::Local(_)
            | ExprKind::Unary { .. }
            | ExprKind::Binary { .. }
            | ExprKind::AddressOf(_)
            | ExprKind::Deref(_)
            | ExprKind::Index { .. }
            | ExprKind::Field { .. }
            | ExprKind::Cast { .. } => {
                let value = self.rvalue(id);
                if let Some(target) = target {
                    self.assign(target, value, span);
                }
            }
            ExprKind::Fn(_) | ExprKind::TypeMember { .. } | ExprKind::Error => {
                unreachable!("only programs without errors are built")
            }
        }
    }

    fn innermost_loop(&self) -> &LoopBlocks {
        self.loops.last().expect("lowering reports `break` and `continue` outside a loop")
    }

    fn assignment(&mut self, place: ExprId, value: ExprId, span: Span) {
        if let ExprKind::Local(local) = self.body.exprs[place].kind {
            let slot = slot_of(local);
            if self.writes_too_early(value, slot) {
                let value = self.operand(value);
                self.assign(slot.into(), Rvalue::Use(value), span);
            } else {
                self.expr_into(Some(slot.into()), value);
            }
            self.mark_change(place, span);
            return;
        }
        // The value comes first. It is stored if finding the place could change what it is calculated from.
        let value = match self.may_write[place.index()] {
            true => Rvalue::Use(self.operand_before(value, true)),
            false => self.rvalue(value),
        };
        let target = self.place(place);
        self.assign(target, value, span);
    }

    /// Whether `expr_into` would change a variable while the old value is still needed: when it builds a new
    /// value part by part, or when a function writes a large result that it could also reach through a pointer.
    fn writes_too_early(&self, value: ExprId, variable: Slot) -> bool {
        if !matches!(self.types.get(self.type_of(value)), Type::Adt(_) | Type::Tuple(_)) {
            return false;
        }
        match &self.body.exprs[value].kind {
            ExprKind::Construct { .. } | ExprKind::Tuple(_) => true,
            ExprKind::Call { .. } | ExprKind::MethodCall { .. } => self.slots[variable].address_taken,
            ExprKind::Block { tail: Some(tail), .. } => self.writes_too_early(*tail, variable),
            ExprKind::If { then, otherwise: Some(otherwise), .. } => {
                self.writes_too_early(*then, variable) || self.writes_too_early(*otherwise, variable)
            }
            _ => false,
        }
    }

    /// Runs the parts of a new struct or tuple in the order of the source, and writes each one to its place.
    fn parts_into(&mut self, target: Option<Place>, parts: impl Iterator<Item = (u32, ExprId)>) {
        for (index, value) in parts {
            let target = target.map(|target| self.project(target, Projection::Field(index)));
            self.expr_into(target, value);
        }
    }

    fn if_into(
        &mut self,
        target: Option<Place>,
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

    /// Runs the arguments and calls the function that `callee` names. `passed` has the arguments before those.
    fn call_into(
        &mut self,
        target: Option<Place>,
        id: ExprId,
        callee: ExprId,
        mut passed: Vec<Operand>,
        args: &[ExprId],
    ) {
        let last_write = args.iter().rposition(|arg| self.may_write[arg.index()]);
        for (index, &arg) in args.iter().enumerate() {
            passed.push(self.operand_before(arg, last_write.is_some_and(|last| last > index)));
        }
        if self.current.is_none() {
            // One of the arguments never finishes, and may not even have a type with the method.
            return;
        }
        let callee = match (&self.body.exprs[callee].kind, self.body_types.members.get(&callee)) {
            (ExprKind::Fn(function), _) | (_, Some(Member::Function(function))) => *function,
            _ => unreachable!("type checking reports calls to anything else"),
        };
        let (args, span) = (passed, self.span(id));
        let target = target.unwrap_or_else(|| self.temporary(self.type_of(id)).into());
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
                self.mark_read(id);
                Operand::Copy(slot_of(*local).into())
            }
            ExprKind::Deref(_) | ExprKind::Index { .. } | ExprKind::Field { .. } if ty != TypeId::NEVER => {
                Operand::Copy(self.place(id))
            }
            ExprKind::Block { stmts, tail: Some(tail) } => {
                for &stmt in stmts {
                    self.expr_into(None, stmt);
                }
                self.operand(*tail)
            }
            _ if matches!(ty, TypeId::UNIT | TypeId::NEVER) => {
                self.expr_into(None, id);
                Operand::Unit
            }
            _ => {
                let place = self.temporary(ty).into();
                self.expr_into(Some(place), id);
                Operand::Copy(place)
            }
        }
    }

    /// Like `operand`, for a value that is used only after something else has run. If that could change the
    /// memory the value comes from, the value is copied first.
    pub(super) fn operand_before(&mut self, id: ExprId, may_write: bool) -> Operand {
        let operand = self.operand(id);
        self.keep(operand, self.span(id), may_write)
    }

    /// Copies a value if something that runs before it is used could change the memory it comes from.
    pub(super) fn keep(&mut self, operand: Operand, span: Span, may_write: bool) -> Operand {
        let Operand::Copy(place) = operand else { return operand };
        let SlotDecl { mutable, address_taken, .. } = self.slots[place.slot];
        if may_write && (mutable || address_taken || place.path.follows_pointer(&self.projections)) {
            return self.store(Rvalue::Use(operand), self.place_type(place), span);
        }
        operand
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
        if ty == TypeId::F32 { value.as_f32.into() } else { value.as_f64 }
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
                let left = self.operand_before(*left, self.may_write[right.index()]);
                let right = self.operand(*right);
                self.operator(*op, left, right, span)
            }
            ExprKind::AddressOf(place) => self.address_of(*place),
            ExprKind::Deref(_) | ExprKind::Index { .. } | ExprKind::Field { .. } => {
                Rvalue::Use(Operand::Copy(self.place(id)))
            }
            ExprKind::Cast { value, .. } => {
                let (from, to) = (self.type_of(*value), self.type_of(id));
                let value = self.operand(*value);
                if from == to { Rvalue::Use(value) } else { Rvalue::Cast(value, to) }
            }
            _ => Rvalue::Use(self.operand(id)),
        }
    }

    fn operator(&mut self, op: BinaryOp, left: Operand, right: Operand, span: Span) -> Rvalue {
        if self.current.is_none() {
            // The operands can have the wrong types, because one of them never finishes.
            return Rvalue::Use(Operand::Unit);
        }
        match self.types.get(self.operand_type(left)) {
            Type::Pointer { .. } => self.pointer_arithmetic(op, left, right, span),
            _ => self.arithmetic(op, left, right, span),
        }
    }

    /// The type of a finished operand.
    pub(super) fn operand_type(&self, operand: Operand) -> TypeId {
        match operand {
            Operand::Copy(place) => self.place_type(place),
            Operand::Int(_, ty) | Operand::Float(_, ty) => ty,
            Operand::Bool(_) => TypeId::BOOL,
            Operand::Unit => TypeId::UNIT,
        }
    }
}
