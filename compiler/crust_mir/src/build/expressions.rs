//! Flattens expressions into steps.
//!
//! `expr_into`, `operand` and `rvalue` run an expression and differ in where its value goes. Where a slice is needed
//! and the expression gives a pointer to an array, they turn it into one. What the expression gives by itself comes
//! from `own_value_into`, `own_operand` and `own_rvalue`.

use crust_hir::{AdtKind, BinaryOp, ExprId, ExprKind, FloatValue, PatternKind, UnaryOp};
use crust_source::{Id, Span};
use crust_typeck::{Builtin, ConstValue, Member, Type, TypeId};

use super::loops::LoopBlocks;
use super::{Builder, slot_of};
use crate::mir::*;

impl Builder<'_> {
    pub(super) fn span(&self, id: ExprId) -> Span {
        self.body.exprs[id].span
    }

    /// The type of the value that an expression gives. If that is a pointer to an array that becomes a slice, this
    /// is the type of the pointer.
    pub(super) fn type_of(&self, id: ExprId) -> TypeId {
        self.body_types.array_pointers.get(&id).copied().unwrap_or(self.body_types.exprs[id])
    }

    /// Whether an expression gives a pointer to an array, but is used as a slice.
    fn becomes_slice(&self, id: ExprId) -> bool {
        self.body_types.array_pointers.contains_key(&id)
    }

    /// The function that the language gives to a type, if `call` calls one.
    fn called_builtin(&self, call: ExprId) -> Option<Builtin> {
        match self.body_types.members.get(&call) {
            Some(Member::Builtin(builtin)) => Some(*builtin),
            _ => None,
        }
    }

    /// Runs an expression and writes its value straight to `target`. Without a target, the value is dropped.
    ///
    /// The target must not go through a pointer, since the expression could change where that leads.
    pub(super) fn expr_into(&mut self, target: Option<Place>, id: ExprId) {
        match target {
            Some(target) if self.becomes_slice(id) => {
                let slice = self.rvalue(id);
                self.assign(target, slice, self.span(id));
            }
            _ => self.own_value_into(target, id),
        }
    }

    fn own_value_into(&mut self, target: Option<Place>, id: ExprId) {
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
                let outer = self.scope;
                for &stmt in stmts {
                    self.expr_into(None, stmt);
                    if let ExprKind::Let { pattern, .. } = &body.exprs[stmt].kind {
                        self.open_scope(pattern);
                    }
                }
                if let Some(tail) = tail {
                    self.expr_into(target, *tail);
                }
                // The closing brace of a function belongs to it, so that debuggers show all variables there.
                if id != body.root {
                    self.scope = outer;
                }
            }
            ExprKind::If { cond, then, otherwise } => self.if_into(target, *cond, *then, *otherwise, span),
            ExprKind::Match { value, arms, source } => self.match_into(target, id, *value, arms, *source),
            ExprKind::Loop { id, body, .. } => self.loop_into(target, *id, *body, span),
            ExprKind::For { id: loop_id, pattern, values, body } => {
                self.for_loop(id, *loop_id, pattern, *values, *body);
            }
            ExprKind::Call { callee, args } => self.call_into(target, id, *callee, Vec::new(), args),
            ExprKind::MethodCall { base, args, .. } if self.called_builtin(id).is_none() => {
                let may_write = args.iter().any(|arg| self.may_write[arg.index()]);
                let receiver = self.receiver(*base, may_write);
                self.call_into(target, id, id, vec![receiver], args);
            }
            ExprKind::Construct { adt, variant, fields } => {
                let (variant, is_enum) = (*variant, self.types.adt(*adt).kind == AdtKind::Enum);
                let fields = fields.iter().map(|(field, value)| match is_enum {
                    true => (Projection::VariantField { variant, field: *field }, *value),
                    false => (Projection::Field(*field), *value),
                });
                self.parts_into(target, fields);
                if let Some(target) = target.filter(|_| is_enum) {
                    self.statement(StatementKind::SetVariant { target, variant }, span);
                }
            }
            ExprKind::Tuple(values) => {
                self.parts_into(target, (0..).map(Projection::Field).zip(values.iter().copied()));
            }
            ExprKind::Array(values) => {
                self.parts_into(target, (0..).map(Projection::Element).zip(values.iter().copied()));
            }
            ExprKind::Repeat { value, .. } => {
                let value = self.operand(*value);
                if let Some(target) = target
                    && let Type::Array { len, .. } = self.types.get(self.type_of(id))
                {
                    self.assign(target, Rvalue::Repeat(value, len), span);
                }
            }
            ExprKind::Let { pattern, init, .. } => match (&pattern.kind, init) {
                (PatternKind::Bind(local), Some(init)) => {
                    self.expr_into(Some(slot_of(*local).into()), *init);
                }
                (PatternKind::Bind(local), None) => {
                    self.statement(StatementKind::Declare(slot_of(*local)), span);
                }
                (PatternKind::Any, Some(init)) => self.expr_into(None, *init),
                (_, Some(init)) => self.let_pattern(id, *init, span),
                (_, None) => {}
            },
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
            ExprKind::Break { target, value } => {
                let LoopBlocks { exit, target, .. } = *self.blocks_of(*target);
                if let Some(value) = value {
                    self.expr_into(target, *value);
                }
                self.goto(exit, span);
            }
            ExprKind::Continue { target } => self.goto(self.blocks_of(*target).next_round, span),
            ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr_into(self.return_place(), *value);
                }
                self.terminate(TerminatorKind::Return, span);
            }
            ExprKind::Panic(message) => self.terminate(TerminatorKind::Panic(*message), span),
            // Nothing runs to find these.
            ExprKind::Const(_) | ExprKind::Static(_) if target.is_none() => {}
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::CStr(_)
            | ExprKind::Local(_)
            | ExprKind::Const(_)
            | ExprKind::Static(_)
            | ExprKind::Unary { .. }
            | ExprKind::Binary { .. }
            | ExprKind::AddressOf(_)
            | ExprKind::Deref(_)
            | ExprKind::Index { .. }
            | ExprKind::Slice { .. }
            | ExprKind::Field { .. }
            | ExprKind::MethodCall { .. }
            | ExprKind::Cast { .. } => {
                let value = self.own_rvalue(id);
                if let Some(target) = target {
                    self.assign(target, value, span);
                }
            }
            ExprKind::Fn(_) | ExprKind::TypeMember { .. } | ExprKind::Error => {
                unreachable!("only programs without errors are built")
            }
        }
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
        let ty = self.types.get(self.type_of(value));
        if !matches!(ty, Type::Adt(_) | Type::Tuple(_) | Type::Array { .. }) {
            return false;
        }
        match &self.body.exprs[value].kind {
            ExprKind::Construct { fields, .. } => !fields.is_empty(),
            ExprKind::Tuple(_) | ExprKind::Array(_) => true,
            ExprKind::Repeat { value, .. } => self.constant(*value).is_none(),
            ExprKind::Call { .. } | ExprKind::MethodCall { .. } => self.slots[variable].address_taken,
            ExprKind::Block { tail: Some(tail), .. } => self.writes_too_early(*tail, variable),
            ExprKind::If { then, otherwise: Some(otherwise), .. } => {
                self.writes_too_early(*then, variable) || self.writes_too_early(*otherwise, variable)
            }
            ExprKind::Match { arms, .. } => arms.iter().any(|arm| self.writes_too_early(arm.body, variable)),
            // The values can be anywhere in the body, so nothing looks for them.
            ExprKind::Loop { .. } => true,
            _ => false,
        }
    }

    /// Runs the parts of a new struct, tuple or array in the order of the source, and writes each one to its place.
    fn parts_into(&mut self, target: Option<Place>, parts: impl Iterator<Item = (Projection, ExprId)>) {
        for (step, value) in parts {
            let target = target.map(|target| self.project(target, step));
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
    pub(super) fn branch(&mut self, cond: ExprId, then: BlockId, otherwise: BlockId) {
        let (body, span) = (self.body, self.span(cond));
        if let Some(Operand::Bool(value)) = self.constant(cond) {
            return self.goto(if value { then } else { otherwise }, span);
        }
        match &body.exprs[cond].kind {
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
        if self.becomes_slice(id) {
            let slice = self.rvalue(id);
            return self.store(slice, self.body_types.exprs[id], self.span(id));
        }
        self.own_operand(id)
    }

    fn own_operand(&mut self, id: ExprId) -> Operand {
        let (body, ty) = (self.body, self.type_of(id));
        if let Some(constant) = self.constant(id) {
            return constant;
        }
        match &body.exprs[id].kind {
            ExprKind::Local(local) => {
                self.mark_read(id);
                Operand::Copy(slot_of(*local).into())
            }
            ExprKind::Const(_) | ExprKind::Static(_) => Operand::Copy(self.place(id)),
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
                self.own_value_into(Some(place), id);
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
        match operand {
            Operand::Copy(place) if may_write && self.can_change(place) => {
                self.store(Rvalue::Use(operand), self.place_type(place), span)
            }
            _ => operand,
        }
    }

    /// Whether an assignment or a call could change the memory at a place.
    pub(super) fn can_change(&self, place: Place) -> bool {
        let SlotDecl { mutable, address_taken, .. } = self.slots[place.slot];
        mutable || address_taken || place.path.follows_pointer(&self.projections)
    }

    /// The value of a literal, with a `-` in front of it or not, or that of a simple constant. All other constants
    /// are in memory.
    pub(super) fn constant(&self, id: ExprId) -> Option<Operand> {
        let ty = self.type_of(id);
        match self.body.exprs[id].kind {
            ExprKind::Bool(value) => Some(Operand::Bool(value)),
            ExprKind::Char(value) => Some(Operand::Char(value)),
            ExprKind::Str(text) => Some(Operand::Str(text)),
            ExprKind::CStr(text) => Some(Operand::CStr(text, ty)),
            ExprKind::Int { value, .. } => Some(Operand::Int(value as i128, ty)),
            ExprKind::Float { value, .. } => Some(Operand::Float(self.float(value, ty), ty)),
            ExprKind::Unary { op: UnaryOp::Neg, operand } => match self.body.exprs[operand].kind {
                ExprKind::Int { value, .. } => Some(Operand::Int(-(value as i128), ty)),
                ExprKind::Float { value, .. } => Some(Operand::Float(-self.float(value, ty), ty)),
                _ => None,
            },
            ExprKind::Const(id) => match (self.typed.consts[id].value.as_ref()?, self.types.get(ty)) {
                (ConstValue::Int(value), Type::Int(_)) => Some(Operand::Int(*value, ty)),
                (ConstValue::Float(value), _) => Some(Operand::Float(*value, ty)),
                (ConstValue::Bool(value), _) => Some(Operand::Bool(*value)),
                (ConstValue::Char(value), _) => Some(Operand::Char(*value)),
                (ConstValue::Str(text), _) => Some(Operand::Str(*text)),
                (ConstValue::CStr(text), _) => Some(Operand::CStr(*text, ty)),
                (ConstValue::Unit, _) => Some(Operand::Unit),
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
        if self.becomes_slice(id) {
            let pointer = self.own_operand(id);
            return self.whole_array(pointer, self.type_of(id));
        }
        self.own_rvalue(id)
    }

    fn own_rvalue(&mut self, id: ExprId) -> Rvalue {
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
                match (self.types.get(from), self.types.get(to)) {
                    _ if from == to => Rvalue::Use(value),
                    (Type::Pointer { .. }, Type::Slice { .. }) => self.whole_array(value, from),
                    (Type::Adt(_), _) => {
                        let number = self.variant_number(value, span);
                        if to == TypeId::U32 { Rvalue::Use(number) } else { Rvalue::Cast(number, to) }
                    }
                    _ => Rvalue::Cast(value, to),
                }
            }
            // Nothing is built after something that never finishes, so any value will do.
            ExprKind::Slice { base, from, to } => {
                self.slice(id, *base, *from, *to).unwrap_or(Rvalue::Use(Operand::Unit))
            }
            ExprKind::MethodCall { base, args, .. } if let Some(builtin) = self.called_builtin(id) => {
                self.builtin(id, builtin, *base, args).unwrap_or(Rvalue::Use(Operand::Unit))
            }
            _ => Rvalue::Use(self.own_operand(id)),
        }
    }

    fn operator(&mut self, op: BinaryOp, left: Operand, right: Operand, span: Span) -> Rvalue {
        if self.current.is_none() {
            // The operands can have the wrong types, because one of them never finishes.
            return Rvalue::Use(Operand::Unit);
        }
        match self.types.get(self.operand_type(left)) {
            Type::Pointer { .. } => self.pointer_arithmetic(op, left, right, span),
            Type::Str => {
                let equal = Rvalue::TextEqual(left, right);
                match op {
                    BinaryOp::Ne => Rvalue::Unary(UnaryOp::Not, self.store(equal, TypeId::BOOL, span)),
                    _ => equal,
                }
            }
            Type::Adt(_) => {
                let (left, right) = (self.variant_number(left, span), self.variant_number(right, span));
                Rvalue::Binary(op, left, right)
            }
            _ => self.arithmetic(op, left, right, span),
        }
    }

    /// The number of the variant that a finished enum is.
    fn variant_number(&mut self, value: Operand, span: Span) -> Operand {
        match value {
            Operand::Copy(place) => self.store(Rvalue::VariantOf(place), TypeId::U32, span),
            // Nothing is built after something that never finishes, so any number will do.
            _ => Operand::Int(0, TypeId::U32),
        }
    }

    /// The type of a finished operand.
    pub(super) fn operand_type(&self, operand: Operand) -> TypeId {
        match operand {
            Operand::Copy(place) => self.place_type(place),
            constant => constant.constant_type(),
        }
    }
}
