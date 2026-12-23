//! Checks the rules every MIR program follows, to catch mistakes in the compiler itself.

use crust_hir::{BinaryOp, UnaryOp};
use crust_source::{Id, IdVec};
use crust_typeck::{IntType, Type, TypeId, Types};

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

/// The type of a computed value.
enum Found {
    Type(TypeId),
    /// A pointer to this type.
    PointerTo(TypeId),
}

/// Fails with a message unless a rule holds.
fn ensure(holds: bool, problem: impl FnOnce() -> String) -> Result<(), String> {
    if holds { Ok(()) } else { Err(problem()) }
}

impl Verifier<'_> {
    fn body(&self) -> Result<(), String> {
        self.signature()?;
        ensure(!self.body.blocks.is_empty(), || "has no blocks".into())?;
        for (id, block) in self.body.blocks.iter_enumerated() {
            self.block(block).map_err(|problem| format!("bb{}: {problem}", id.index()))?;
        }
        self.passed_temporaries()
    }

    fn signature(&self) -> Result<(), String> {
        let signature = &self.function.signature;
        let params = self.body.param_count as usize;
        ensure(params == signature.params.len() && self.body.slots.len() > params, || {
            format!("has {params} parameter slots for {} parameters", signature.params.len())
        })?;
        let expected = std::iter::once(&signature.ret).chain(&signature.params);
        for ((slot, decl), ty) in self.body.slots.iter_enumerated().zip(expected) {
            ensure(decl.ty == *ty, || format!("_{} doesn't have the type in the signature", slot.index()))?;
        }
        Ok(())
    }

    /// A called function may get a temporary slot itself instead of a copy, and may change it. So nothing else
    /// may read that slot.
    fn passed_temporaries(&self) -> Result<(), String> {
        let mut uses: IdVec<Slot, u32> = self.body.slots.iter().map(|_| 0).collect();
        let mut count = |operand: &Operand| {
            if let Operand::Copy(place) = operand {
                uses[place.slot] += 1;
            }
        };
        // Writing through a pointer reads the slot that the pointer is in.
        let pointer_in = |target: Place| {
            target.path.follows_pointer(&self.body.projections).then_some(Operand::Copy(target))
        };
        for block in self.body.blocks.iter() {
            for statement in &block.statements {
                if let StatementKind::Assign { target, value } = &statement.kind {
                    pointer_in(*target).iter().for_each(&mut count);
                    value.for_each_operand(&mut count);
                    if let Rvalue::AddressOf(place) = value {
                        count(&Operand::Copy(*place));
                    }
                }
            }
            if let TerminatorKind::Call { target, .. } = &block.terminator.kind {
                pointer_in(*target).iter().for_each(&mut count);
            }
            block.terminator.kind.for_each_operand(&mut count);
        }
        for block in self.body.blocks.iter() {
            let TerminatorKind::Call { args, target, .. } = &block.terminator.kind else { continue };
            for slot in args.iter().filter_map(|arg| self.body.passed_temporary(arg)) {
                ensure(uses[slot] == 1 && target.slot != slot, || {
                    format!("_{} is passed to a function, but also used elsewhere", slot.index())
                })?;
            }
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
                    let target = self.place(*target)?;
                    match self.rvalue(value)? {
                        Found::Type(value) => self.same(value, target)?,
                        Found::PointerTo(to) => self.same(to, self.pointed_to(target)?)?,
                    }
                }
            }
        }
        self.terminator(&block.terminator.kind)
    }

    /// Whether pointers can change what they point to makes no difference here: a `*T` is also a `*const T`.
    fn same(&self, found: TypeId, expected: TypeId) -> Result<(), String> {
        let (from, to) = (self.types.get(found), self.types.get(expected));
        let fits = match (from, to) {
            (Type::Pointer { to: from, .. }, Type::Pointer { to, .. }) => from == to,
            _ => found == expected,
        };
        ensure(fits, || format!("found {from:?} where {to:?} is needed"))
    }

    fn pointed_to(&self, ty: TypeId) -> Result<TypeId, String> {
        match self.types.get(ty) {
            Type::Pointer { to, .. } => Ok(to),
            ty => Err(format!("found a pointer where {ty:?} is needed")),
        }
    }

    fn place(&self, place: Place) -> Result<TypeId, String> {
        let (Path { start, len }, slot) = (place.path, self.slot(place.slot)?);
        let end = start as usize + len as usize;
        ensure(end <= self.body.projections.len(), || {
            format!("a path from _{} doesn't exist", place.slot.index())
        })?;
        self.body.steps(place).iter().try_fold(slot, |ty, step| {
            let next = step.try_from_type(ty, self.types);
            next.ok_or_else(|| format!("takes the step {step:?} from {:?}", self.types.get(ty)))
        })
    }

    fn slot(&self, slot: Slot) -> Result<TypeId, String> {
        ensure(slot.index() < self.body.slots.len(), || format!("_{} doesn't exist", slot.index()))?;
        Ok(self.body.slots[slot].ty)
    }

    fn operand(&self, operand: &Operand) -> Result<TypeId, String> {
        if let Operand::Copy(place) = operand {
            return self.place(*place);
        }
        let ty = self.body.type_of(operand, self.types);
        let fits = match (operand, self.types.get(ty)) {
            (Operand::Int(value, _), Type::Int(ty)) => (ty.min()..=ty.max()).contains(value),
            (Operand::Int(..), _) => false,
            (Operand::Float(..), ty) => matches!(ty, Type::Float(_)),
            _ => true,
        };
        ensure(fits, || format!("{operand:?} doesn't fit in {:?}", self.types.get(ty)))?;
        Ok(ty)
    }

    fn rvalue(&self, value: &Rvalue) -> Result<Found, String> {
        let ty = match value {
            Rvalue::AddressOf(place) => return Ok(Found::PointerTo(self.place(*place)?)),
            Rvalue::Offset { pointer, by } => {
                let id = self.operand(pointer)?;
                self.pointed_to(id)?;
                let by = self.operand(by)?;
                ensure(matches!(by, TypeId::ISIZE | TypeId::USIZE), || {
                    format!("moves a pointer by {:?}", self.types.get(by))
                })?;
                Ok(id)
            }
            Rvalue::Distance(left, right) => {
                let id = self.operand(left)?;
                self.pointed_to(id)?;
                self.same(self.operand(right)?, id)?;
                Ok(TypeId::ISIZE)
            }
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
                let is_pointer = matches!(ty, Type::Pointer { .. });
                let works = match op {
                    BinaryOp::Eq | BinaryOp::Ne => ty.is_number() || is_pointer || ty == Type::Bool,
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => ty.is_number() || is_pointer,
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
                let is_address = |ty| matches!(ty, Type::Pointer { .. } | Type::Int(IntType::Usize));
                let works = (from.is_number() && to.is_number())
                    || (from == Type::Bool && matches!(to, Type::Int(_)))
                    || (is_address(from) && is_address(to));
                ensure(works, || format!("{from:?} converted to {to:?}"))?;
                Ok(*ty)
            }
        };
        ty.map(Found::Type)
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
                self.same(signature.ret, self.place(*target)?)?;
                ensure(!target.path.follows_pointer(&self.body.projections), || {
                    format!("the result of function {} goes through a pointer", callee.index())
                })
            }
            TerminatorKind::Goto(_) | TerminatorKind::Return | TerminatorKind::Unreachable => Ok(()),
        }
    }
}
