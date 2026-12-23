//! Checks the rules every MIR program follows, to catch mistakes in the compiler itself.

use crust_hir::{BinaryOp, UnaryOp};
use crust_source::Id;
use crust_typeck::{Type, TypeId, TypeStore, Types};

use crate::mir::*;

/// Checks a program, and describes the first broken rule it finds.
pub fn verify(program: &Program, types: &Types) -> Result<(), String> {
    for (id, function) in program.fns.iter_enumerated() {
        if let Some(body) = &function.body {
            let verifier = Verifier { program, types, function, body };
            verifier.body().map_err(|problem| format!("function {}: {problem}", id.index()))?;
        }
    }
    Ok(())
}

struct Verifier<'a> {
    program: &'a Program,
    types: &'a Types,
    function: &'a Function,
    body: &'a Body,
}

/// Fails with a message unless a rule holds.
fn ensure(holds: bool, problem: impl FnOnce() -> String) -> Result<(), String> {
    if holds { Ok(()) } else { Err(problem()) }
}

impl Verifier<'_> {
    fn body(&self) -> Result<(), String> {
        let signature = &self.function.signature;
        let params = self.body.param_count as usize;
        ensure(params == signature.params.len() && self.body.slots.len() > params, || {
            format!("has {params} parameter slots for {} parameters", signature.params.len())
        })?;
        let expected = std::iter::once(&signature.ret).chain(&signature.params);
        for ((slot, decl), ty) in self.body.slots.iter_enumerated().zip(expected) {
            ensure(decl.ty == *ty, || format!("_{} doesn't have the type in the signature", slot.index()))?;
        }
        ensure(!self.body.blocks.is_empty(), || "has no blocks".into())?;
        for (id, block) in self.body.blocks.iter_enumerated() {
            self.block(block).map_err(|problem| format!("bb{}: {problem}", id.index()))?;
        }
        Ok(())
    }

    fn block(&self, block: &Block) -> Result<(), String> {
        for statement in &block.statements {
            match &statement.kind {
                StatementKind::Declare(slot) | StatementKind::Read(slot) | StatementKind::Change(slot) => {
                    self.slot(*slot)?;
                }
                StatementKind::Assign { target, value } => {
                    let (target, value) = (self.slot(*target)?, self.rvalue(value)?);
                    self.same(value, target)?;
                }
            }
        }
        self.terminator(&block.terminator.kind)
    }

    fn same(&self, found: TypeId, expected: TypeId) -> Result<(), String> {
        ensure(found == expected, || {
            format!("found {:?} where {:?} is needed", self.types.get(found), self.types.get(expected))
        })
    }

    fn slot(&self, slot: Slot) -> Result<TypeId, String> {
        ensure(slot.index() < self.body.slots.len(), || format!("_{} doesn't exist", slot.index()))?;
        Ok(self.body.slots[slot].ty)
    }

    fn operand(&self, operand: &Operand) -> Result<TypeId, String> {
        if let Operand::Slot(slot) = operand {
            return self.slot(*slot);
        }
        let ty = self.body.type_of(operand);
        let fits = match (operand, self.types.get(ty)) {
            (Operand::Int(value, _), Type::Int(ty)) => (ty.min()..=ty.max()).contains(value),
            (Operand::Int(..), _) => false,
            (Operand::Float(..), ty) => matches!(ty, Type::Float(_)),
            _ => true,
        };
        ensure(fits, || format!("{operand:?} doesn't fit in {:?}", self.types.get(ty)))?;
        Ok(ty)
    }

    fn rvalue(&self, value: &Rvalue) -> Result<TypeId, String> {
        match value {
            Rvalue::Use(operand) => self.operand(operand),
            Rvalue::Unary(op, operand) => {
                let id = self.operand(operand)?;
                let ty = self.types.get(id);
                let works = match op {
                    UnaryOp::Neg => ty.is_number(),
                    UnaryOp::Not => matches!(ty, Type::Int(_) | Type::Bool),
                };
                ensure(works, || format!("`{}` used on {ty:?}", op.symbol()))?;
                Ok(id)
            }
            Rvalue::Binary(op, left, right) => {
                let id = self.operand(left)?;
                self.same(self.operand(right)?, id)?;
                let ty = self.types.get(id);
                let works = match op {
                    BinaryOp::Eq | BinaryOp::Ne => ty.is_number() || ty == Type::Bool,
                    BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor => {
                        matches!(ty, Type::Int(_) | Type::Bool)
                    }
                    BinaryOp::Shl | BinaryOp::Shr => matches!(ty, Type::Int(_)),
                    _ => ty.is_number(),
                };
                ensure(works, || format!("`{}` used on {ty:?}", op.symbol()))?;
                Ok(if op.is_comparison() { TypeId::BOOL } else { id })
            }
            Rvalue::Overflows(op, left, right) => {
                let id = self.operand(left)?;
                self.same(self.operand(right)?, id)?;
                let ty = self.types.get(id);
                let works =
                    matches!(op, BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul) && matches!(ty, Type::Int(_));
                ensure(works, || format!("overflow of `{}` checked on {ty:?}", op.symbol()))?;
                Ok(TypeId::BOOL)
            }
            Rvalue::Cast(operand, ty) => {
                let (from, to) = (self.types.get(self.operand(operand)?), self.types.get(*ty));
                let works = (from.is_number() && to.is_number())
                    || (from == Type::Bool && matches!(to, Type::Int(_)));
                ensure(works, || format!("{from:?} converted to {to:?}"))?;
                Ok(*ty)
            }
        }
    }

    fn terminator(&self, kind: &TerminatorKind) -> Result<(), String> {
        for target in kind.targets() {
            ensure(target.index() < self.body.blocks.len(), || {
                format!("jumps to bb{}, which doesn't exist", target.index())
            })?;
        }
        match kind {
            TerminatorKind::If { cond, .. } | TerminatorKind::Assert { cond, .. } => {
                self.same(self.operand(cond)?, TypeId::BOOL)
            }
            TerminatorKind::Call { callee, args, target, .. } => {
                ensure(callee.index() < self.program.fns.len(), || {
                    format!("calls function {}, which doesn't exist", callee.index())
                })?;
                let signature = &self.program.fns[*callee].signature;
                ensure(args.len() == signature.params.len(), || {
                    format!("passes {} arguments to function {}", args.len(), callee.index())
                })?;
                for (arg, param) in args.iter().zip(&signature.params) {
                    self.same(self.operand(arg)?, *param)?;
                }
                self.same(signature.ret, self.slot(*target)?)
            }
            TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable => Ok(()),
        }
    }
}
