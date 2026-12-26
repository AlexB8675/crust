//! Checks the rules every MIR program follows, to catch mistakes in the compiler itself.

use crust_hir::{AdtKind, BinaryOp, UnaryOp};
use crust_source::{Id, IdVec};
use crust_typeck::{ConstValue, IntType, Type, TypeId, Types};
use rustc_hash::FxHashSet;

use crate::mir::*;

/// Checks a program, and describes the first broken rule it finds.
pub fn verify(program: &Program, types: &Types) -> Result<(), String> {
    let mut values = Values { program, types, seen: FxHashSet::default() };
    for (global, what) in program
        .consts
        .iter()
        .map(|global| (global, "constant"))
        .chain(program.statics.iter().map(|global| (global, "static")))
    {
        values.check(&global.value, global.ty).map_err(|problem| format!("{what}: {problem}"))?;
    }
    for (id, function) in program.fns.iter_enumerated() {
        if let Some(body) = &function.body {
            let verifier = Verifier { program, types, function, body };
            verifier.body().map_err(|problem| format!("function {}: {problem}", id.index()))?;
        }
    }
    Ok(())
}

/// Checks the values of constants and global variables.
struct Values<'a> {
    program: &'a Program,
    types: &'a Types,
    /// The parts that have been checked. The same one can be in several values.
    seen: FxHashSet<(*const ConstValue, TypeId)>,
}

impl Values<'_> {
    fn check(&mut self, value: &ConstValue, ty: TypeId) -> Result<(), String> {
        let known = self.types.get(ty);
        let fits = match (value, known) {
            (ConstValue::Int(value), Type::Int(ty)) => (ty.min()..=ty.max()).contains(value),
            (ConstValue::Int(value), Type::Pointer { .. }) => u64::try_from(*value).is_ok(),
            (ConstValue::Float(_), Type::Float(_))
            | (ConstValue::Bool(_), Type::Bool)
            | (ConstValue::Char(_), Type::Char)
            | (ConstValue::Str(_), Type::Str)
            | (ConstValue::CStr(_), Type::Pointer { .. })
            | (ConstValue::Unit, Type::Unit) => true,
            (ConstValue::Address(address), Type::Pointer { .. }) => {
                address.of.index() < self.program.statics.len()
            }
            (ConstValue::Slice { start, .. }, Type::Slice { .. }) => match &**start {
                ConstValue::Address(address) => address.of.index() < self.program.statics.len(),
                ConstValue::Int(address) => u64::try_from(*address).is_ok(),
                start => matches!(start, ConstValue::CStr(_)),
            },
            (ConstValue::Repeat { value, len }, Type::Array { of, len: needed }) => {
                self.part(value, of)?;
                *len == needed
            }
            (ConstValue::Aggregate { variant: 0, fields }, Type::Array { of, len }) => {
                fields.iter().try_for_each(|field| self.part(field, of))?;
                fields.len() as u64 == len
            }
            (ConstValue::Aggregate { variant: 0, fields }, Type::Tuple(parts)) => {
                let parts = self.types.list(parts);
                self.fields(fields, &mut parts.iter().copied())? == parts.len()
            }
            (ConstValue::Aggregate { variant, fields }, Type::Adt(adt)) => {
                let variant = self.types.adt(adt).variants.get(*variant as usize);
                let variant = variant.ok_or("has a variant that doesn't exist")?;
                self.fields(fields, &mut variant.fields.iter().map(|field| field.ty))? == variant.fields.len()
            }
            _ => false,
        };
        ensure(fits, || format!("the value doesn't fit in {known:?}"))
    }

    fn fields(
        &mut self,
        fields: &[ConstValue],
        types: &mut dyn Iterator<Item = TypeId>,
    ) -> Result<usize, String> {
        fields.iter().zip(types).try_for_each(|(field, ty)| self.part(field, ty))?;
        Ok(fields.len())
    }

    fn part(&mut self, value: &ConstValue, ty: TypeId) -> Result<(), String> {
        if self.seen.insert((value, ty)) { self.check(value, ty) } else { Ok(()) }
    }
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
    /// A slice of these values, or a text if they are bytes.
    SliceOf(TypeId),
    ArrayOf(TypeId, u64),
}

/// Fails with a message unless a rule holds.
fn ensure(holds: bool, problem: impl FnOnce() -> String) -> Result<(), String> {
    if holds { Ok(()) } else { Err(problem()) }
}

impl Verifier<'_> {
    fn body(&self) -> Result<(), String> {
        self.signature()?;
        self.scopes()?;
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
        ensure(signature.restrict.len() == params, || "doesn't say which parameters are `restrict`".into())?;
        let expected = std::iter::once(&signature.ret).chain(&signature.params);
        for ((slot, decl), ty) in self.body.slots.iter_enumerated().zip(expected) {
            ensure(decl.ty == *ty, || format!("_{} doesn't have the type in the signature", slot.index()))?;
        }
        Ok(())
    }

    fn scopes(&self) -> Result<(), String> {
        let Body { scopes, slots, blocks, .. } = self.body;
        for (id, scope) in scopes.iter_enumerated() {
            let is_right = scope.parent.map_or(id == ScopeId::FUNCTION, |parent| parent < id);
            ensure(is_right, || format!("scope {} is in the wrong place", id.index()))?;
        }
        let steps = blocks.iter().flat_map(|block| {
            block.statements.iter().map(|statement| statement.scope).chain([block.terminator.scope])
        });
        let last = slots.iter().map(|slot| slot.scope).chain(steps).max();
        ensure(last < Some(scopes.next_id()), || "uses a scope that doesn't exist".into())
    }

    /// A called function may get a temporary slot itself instead of a copy, and may change it. So nothing else
    /// may read that slot.
    fn passed_temporaries(&self) -> Result<(), String> {
        let mut uses: IdVec<Slot, u32> = self.body.slots.iter().map(|_| 0).collect();
        let mut count = |place: Place, is_target: bool| {
            let steps = self.body.steps(place);
            // Writing through a pointer reads the slot that the pointer is in.
            uses[place.slot] += u32::from(!is_target || steps.contains(&Projection::Deref));
            for step in steps {
                if let Projection::Index(slot) = step {
                    uses[*slot] += 1;
                }
            }
        };
        for block in self.body.blocks.iter() {
            for statement in &block.statements {
                if let StatementKind::SetVariant { target, .. } = &statement.kind {
                    count(*target, true);
                }
                if let StatementKind::Assign { target, value } = &statement.kind {
                    count(*target, true);
                    value.for_each_operand(|operand| {
                        if let Operand::Copy(place) = operand {
                            count(*place, false);
                        }
                    });
                    if let Rvalue::AddressOf(place) | Rvalue::VariantOf(place) = value {
                        count(*place, false);
                    }
                }
            }
            let end = &block.terminator.kind;
            if let TerminatorKind::Call { target, .. } = end {
                count(*target, true);
            }
            end.for_each_operand(|operand| {
                if let Operand::Copy(place) = operand {
                    count(*place, false);
                }
            });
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
                    let found = self.rvalue(value)?;
                    self.fits(found, target)?;
                }
                StatementKind::SetVariant { target, variant } => {
                    let ty = self.place(*target)?;
                    ensure(self.variant_count(ty).is_some_and(|count| (*variant as usize) < count), || {
                        format!("uses variant {variant} of {:?}", self.types.get(ty))
                    })?;
                }
            }
        }
        self.terminator(&block.terminator.kind)
    }

    /// How many variants a type has, if it is an enum.
    fn variant_count(&self, ty: TypeId) -> Option<usize> {
        let Type::Adt(adt) = self.types.get(ty) else { return None };
        let adt = self.types.adt(adt);
        (adt.kind == AdtKind::Enum).then_some(adt.variants.len())
    }

    /// Whether a computed value has the type of its target.
    fn fits(&self, found: Found, target: TypeId) -> Result<(), String> {
        let wanted = self.types.get(target);
        match (found, wanted) {
            (Found::Type(value), _) => self.same(value, target),
            (Found::PointerTo(to), Type::Pointer { to: wanted, .. }) => self.leads_to(to, wanted),
            (Found::SliceOf(of), Type::Slice { of: wanted, .. }) => self.leads_to(of, wanted),
            (Found::SliceOf(of), Type::Str) => self.leads_to(of, TypeId::U8),
            (Found::ArrayOf(of, len), Type::Array { of: wanted, len: wanted_len }) if len == wanted_len => {
                self.same(of, wanted)
            }
            (Found::PointerTo(_), _) => Err(format!("found a pointer where {wanted:?} is needed")),
            (Found::SliceOf(_), _) => Err(format!("found a slice where {wanted:?} is needed")),
            (Found::ArrayOf(of, len), _) => {
                Err(format!("found {len} times {:?} where {wanted:?} is needed", self.types.get(of)))
            }
        }
    }

    /// Whether a pointer to one type can be used as a pointer to another: they are the same, or the first is an
    /// array of the second.
    fn leads_to(&self, found: TypeId, expected: TypeId) -> Result<(), String> {
        match self.types.get(found) {
            Type::Array { of, .. } if of == expected => Ok(()),
            _ => self.same(found, expected),
        }
    }

    /// Whether pointers and slices can change what they lead to makes no difference here: a `*T` is also a
    /// `*const T`.
    fn same(&self, found: TypeId, expected: TypeId) -> Result<(), String> {
        let (from, to) = (self.types.get(found), self.types.get(expected));
        let fits = match (from, to) {
            (Type::Pointer { to: from, .. }, Type::Pointer { to, .. })
            | (Type::Slice { of: from, .. }, Type::Slice { of: to, .. }) => from == to,
            _ => found == expected,
        };
        ensure(fits, || format!("found {from:?} where {to:?} is needed"))
    }

    fn pointed_to(&self, ty: TypeId) -> Result<TypeId, String> {
        match self.types.get(ty) {
            Type::Pointer { to, .. } => Ok(to),
            ty => Err(format!("found {ty:?} where a pointer is needed")),
        }
    }

    fn place(&self, place: Place) -> Result<TypeId, String> {
        let (Path { start, len }, slot) = (place.path, self.slot(place.slot)?);
        let end = start as usize + len as usize;
        ensure(end <= self.body.projections.len(), || {
            format!("a path from _{} doesn't exist", place.slot.index())
        })?;
        self.body.steps(place).iter().try_fold(slot, |ty, step| {
            if let Projection::Index(index) = step {
                self.same(self.slot(*index)?, TypeId::USIZE)?;
            }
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

    /// Checks that an operand is a slice or a text.
    fn slice(&self, operand: &Operand) -> Result<Type, String> {
        match self.types.get(self.operand(operand)?) {
            ty @ (Type::Slice { .. } | Type::Str) => Ok(ty),
            ty => Err(format!("found {ty:?} where a slice is needed")),
        }
    }

    fn rvalue(&self, value: &Rvalue) -> Result<Found, String> {
        let ty = match value {
            Rvalue::AddressOf(place) => return Ok(Found::PointerTo(self.place(*place)?)),
            Rvalue::AddressOfGlobal(id) => {
                let exists = match id {
                    GlobalId::Const(id) => id.index() < self.program.consts.len(),
                    GlobalId::Static(id) => id.index() < self.program.statics.len(),
                };
                ensure(exists, || format!("{id:?} doesn't exist"))?;
                return Ok(Found::PointerTo(self.program.global(*id).ty));
            }
            Rvalue::VariantOf(place) => {
                let ty = self.place(*place)?;
                ensure(self.variant_count(ty).is_some(), || {
                    format!("reads the variant of {:?}", self.types.get(ty))
                })?;
                Ok(TypeId::U32)
            }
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
            Rvalue::Slice { pointer, len } => {
                self.same(self.operand(len)?, TypeId::USIZE)?;
                return Ok(Found::SliceOf(self.pointed_to(self.operand(pointer)?)?));
            }
            Rvalue::Len(slice) => self.slice(slice).map(|_| TypeId::USIZE),
            Rvalue::Pointer(slice) => match self.slice(slice)? {
                Type::Slice { of, .. } => return Ok(Found::PointerTo(of)),
                _ => return Ok(Found::PointerTo(TypeId::U8)),
            },
            Rvalue::Repeat(value, len) => return Ok(Found::ArrayOf(self.operand(value)?, *len)),
            Rvalue::TextEqual(left, right) => {
                self.same(self.operand(left)?, TypeId::STR)?;
                self.same(self.operand(right)?, TypeId::STR)?;
                Ok(TypeId::BOOL)
            }
            Rvalue::IsCharStart { text, at } => {
                self.same(self.operand(text)?, TypeId::STR)?;
                self.same(self.operand(at)?, TypeId::USIZE)?;
                Ok(TypeId::BOOL)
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
            Rvalue::Next(operand) => {
                let id = self.operand(operand)?;
                let ty = self.types.get(id);
                ensure(matches!(ty, Type::Int(_)), || format!("counts on from {ty:?}"))?;
                Ok(id)
            }
            Rvalue::Binary(op, left, right) => {
                let id = self.operand(left)?;
                self.same(self.operand(right)?, id)?;
                let ty = self.types.get(id);
                let is_pointer = matches!(ty, Type::Pointer { .. });
                let has_order = ty.is_number() || is_pointer || ty == Type::Char;
                let works = match op {
                    BinaryOp::Eq | BinaryOp::Ne => has_order || ty == Type::Bool,
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => has_order,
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
                let works = match (from, to) {
                    (Type::Bool | Type::Char, Type::Int(_)) | (Type::Int(IntType::U8), Type::Char) => true,
                    (Type::Str, Type::Slice { of, .. }) => of == TypeId::U8,
                    (Type::Slice { of: from, .. }, Type::Slice { of: to, .. }) => from == to,
                    _ => (from.is_number() && to.is_number()) || (is_address(from) && is_address(to)),
                };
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
            TerminatorKind::If { cond, .. } => self.same(self.operand(cond)?, TypeId::BOOL),
            TerminatorKind::Switch { value, cases, .. } => {
                let known = match self.types.get(self.operand(value)?) {
                    Type::Int(ty) => ty.min()..=ty.max(),
                    Type::Bool => 0..=1,
                    Type::Char => 0..=u32::from(char::MAX).into(),
                    ty => return Err(format!("has a switch on {ty:?}")),
                };
                let mut seen = FxHashSet::default();
                for (case, _) in cases {
                    ensure(known.contains(case), || format!("has a case for {case}, which doesn't exist"))?;
                    ensure(seen.insert(*case), || format!("has two cases for {case}"))?;
                }
                Ok(())
            }
            TerminatorKind::Assert { cond, panic, .. } => {
                self.same(self.operand(cond)?, TypeId::BOOL)?;
                panic.operands().try_for_each(|number| self.same(self.operand(&number)?, TypeId::USIZE))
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
            TerminatorKind::Goto(_)
            | TerminatorKind::Return
            | TerminatorKind::Panic(_)
            | TerminatorKind::Unreachable => Ok(()),
        }
    }
}
