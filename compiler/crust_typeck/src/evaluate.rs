//! Calculates the values of expressions while the program is compiled.
//!
//! This is used for constants, whose values must be known, and for functions, where it finds calculations that
//! always fail. It looks at each expression once, and not at the branches that a known condition leaves out.

use crust_diagnostics::Diagnostics;
use crust_hir::{BinaryOp, Body, ExprId, ExprKind, Program, UnaryOp};
use crust_source::Interner;

use crate::calculate::{compare, convert, fits, float, whole, wrap};
use crate::check::BodyTypes;
use crate::constants::{Address, ConstValue, Constants, Step};
use crate::members::{Builtin, Member};
use crate::types::{FloatType, IntType, Type, TypeId, Types};

/// Calculates the values in one body whose types are known.
///
/// A value is `None` if it isn't known. In a constant, there is always an error then: here, in another constant, or
/// in the types.
pub(crate) struct Evaluator<'a> {
    pub program: &'a Program,
    pub names: &'a Interner,
    pub types: &'a Types,
    pub constants: &'a Constants,
    pub body: &'a Body,
    pub known: &'a BodyTypes,
    pub out: &'a mut Diagnostics,
    /// Whether the value has to be known.
    pub is_constant: bool,
    /// The last calculation that is converted as a whole, and the type it is converted to.
    pub cast: Option<(ExprId, TypeId)>,
}

/// What an expression stands for.
enum Place {
    /// A global variable or a part of it. Its address is known, but not its value.
    Global(Address),
    Value(ConstValue),
}

impl ConstValue {
    /// A field, or a value in an array.
    fn part(&self, index: u64) -> Option<ConstValue> {
        match self {
            ConstValue::Aggregate { fields, .. } => fields.get(usize::try_from(index).ok()?).cloned(),
            ConstValue::Repeat { value, .. } => Some((**value).clone()),
            _ => None,
        }
    }
}

impl Place {
    /// Goes on to a part of this one.
    fn part(self, step: Step) -> Option<Self> {
        match (self, step) {
            (Place::Global(address), step) => Some(Place::Global(address.after(step))),
            (Place::Value(value), Step::Field(_, index)) => value.part(index.into()).map(Place::Value),
            (Place::Value(value), Step::Values(_, index)) => value.part(index).map(Place::Value),
        }
    }
}

impl Address {
    fn after(mut self, step: Step) -> Self {
        self.path.push(step);
        self
    }
}

impl Evaluator<'_> {
    pub fn value(&mut self, id: ExprId) -> Option<ConstValue> {
        let value = self.unconverted(id)?;
        // A value of the wrong type has been reported, and would only lead to more errors.
        if self.known.exprs[id] == TypeId::ERROR {
            return None;
        }
        match self.known.array_pointers.get(&id) {
            Some(pointer) => self.slice_of_array(value, *pointer),
            None => Some(value),
        }
    }

    fn type_of(&self, id: ExprId) -> Type {
        self.types.get(self.known.exprs[id])
    }

    /// Turns a pointer to an array into a slice.
    fn slice_of_array(&self, pointer: ConstValue, ty: TypeId) -> Option<ConstValue> {
        let Type::Pointer { to, .. } = self.types.get(ty) else { return None };
        let Type::Array { len, .. } = self.types.get(to) else { return None };
        Some(ConstValue::Slice { start: pointer.into(), len })
    }

    /// The value of an expression, before a pointer to an array becomes a slice by itself.
    fn unconverted(&mut self, id: ExprId) -> Option<ConstValue> {
        let body = self.body;
        let kind = &body.exprs[id].kind;
        match kind {
            // Only constants need these. In a function, it is enough to look at their parts.
            ExprKind::Array(_) | ExprKind::Construct { .. } | ExprKind::Repeat { .. }
                if !self.is_constant =>
            {
                self.parts(kind)
            }
            ExprKind::Tuple(values) if !self.is_constant && !values.is_empty() => self.parts(kind),
            ExprKind::Int { value, .. } => {
                let value = i128::try_from(*value).ok()?;
                matches!(self.type_of(id), Type::Int(ty) if fits(value, ty)).then_some(ConstValue::Int(value))
            }
            ExprKind::Float { value, .. } => {
                let value = match self.type_of(id) {
                    Type::Float(FloatType::F32) => value.as_f32.into(),
                    _ => value.as_f64,
                };
                value.is_finite().then_some(ConstValue::Float(value))
            }
            ExprKind::Bool(value) => Some(ConstValue::Bool(*value)),
            ExprKind::Char(value) => Some(ConstValue::Char(*value)),
            ExprKind::Str(text) => Some(ConstValue::Str(*text)),
            ExprKind::CStr(text) => Some(ConstValue::CStr(*text)),
            ExprKind::Const(constant) => self.constants.consts[*constant].value.clone(),
            ExprKind::Static(_) | ExprKind::Field { .. } | ExprKind::Index { .. } => match self.place(id)? {
                Place::Value(value) => Some(value),
                Place::Global(address) => {
                    if self.is_constant && self.known.exprs[id] != TypeId::ERROR {
                        self.reads_static(id, address.of);
                    }
                    None
                }
            },
            ExprKind::AddressOf(place) => match self.place(*place)? {
                Place::Global(address) => Some(ConstValue::Address(address)),
                Place::Value(_) => {
                    if self.is_constant {
                        self.address_of_value(id);
                    }
                    None
                }
            },
            ExprKind::Slice { base, from, to } => self.slice(id, *base, *from, *to),
            ExprKind::Tuple(values) if values.is_empty() => Some(ConstValue::Unit),
            ExprKind::Tuple(values) | ExprKind::Array(values) => {
                // All of them are looked at, even after a mistake.
                let values: Vec<_> = values.iter().map(|value| self.value(*value)).collect();
                let fields = values.into_iter().collect::<Option<_>>()?;
                Some(ConstValue::Aggregate { variant: 0, fields })
            }
            ExprKind::Construct { variant, fields, .. } => {
                let mut values: Vec<_> = fields.iter().map(|(at, value)| (*at, self.value(*value))).collect();
                values.sort_by_key(|(at, _)| *at);
                let fields = values.into_iter().map(|(_, value)| value).collect::<Option<_>>()?;
                Some(ConstValue::Aggregate { variant: *variant, fields })
            }
            ExprKind::Repeat { value, .. } => {
                let value = self.value(*value)?;
                let Type::Array { len, .. } = self.type_of(id) else { return None };
                Some(ConstValue::Repeat { value: value.into(), len })
            }
            ExprKind::MethodCall { base, .. }
                if self.known.members.get(&id) == Some(&Member::Builtin(Builtin::Len)) =>
            {
                self.len(*base).map(|len| ConstValue::Int(len.into()))
            }
            ExprKind::Unary { op, operand } => self.unary(id, *op, *operand),
            ExprKind::Binary { op, left, right } => {
                let values = (self.value(*left), self.value(*right));
                self.binary((id, *op), (*left, *right), values)
            }
            ExprKind::AssignOp { op, place, value } => {
                let value_known = self.value(*value);
                self.place(*place);
                self.binary((id, *op), (*place, *value), (None, value_known))
            }
            ExprKind::Cast { value, .. } => self.cast(id, *value),
            ExprKind::If { cond, then, otherwise } => {
                let branch = match self.value(*cond) {
                    Some(ConstValue::Bool(true)) => Some(*then),
                    Some(ConstValue::Bool(false)) => *otherwise,
                    _ => {
                        self.value(*then);
                        otherwise.iter().for_each(|otherwise| _ = self.value(*otherwise));
                        return None;
                    }
                };
                match (branch, otherwise) {
                    (Some(branch), Some(_)) => self.value(branch),
                    (branch, _) => {
                        branch.iter().for_each(|branch| _ = self.value(*branch));
                        Some(ConstValue::Unit)
                    }
                }
            }
            ExprKind::Block { stmts, tail } => {
                stmts.iter().for_each(|stmt| _ = self.value(*stmt));
                match tail {
                    Some(tail) => self.value(*tail),
                    None => Some(ConstValue::Unit),
                }
            }
            _ => self.parts(kind),
        }
    }

    /// Looks for mistakes in the parts of an expression whose value isn't known.
    fn parts(&mut self, kind: &ExprKind) -> Option<ConstValue> {
        kind.for_each_child(|child| _ = self.value(child));
        None
    }

    /// Follows fields and indexes to a global variable or a value.
    fn place(&mut self, id: ExprId) -> Option<Place> {
        let body = self.body;
        match &body.exprs[id].kind {
            ExprKind::Static(of) => Some(Place::Global(Address { of: *of, path: Vec::new() })),
            ExprKind::Field { base, .. } => {
                let place = self.place(*base);
                match self.known.members.get(&id) {
                    Some(Member::Field(index)) if self.known.adjustment(*base).derefs == 0 => {
                        place?.part(Step::Field(self.known.exprs[*base], *index))
                    }
                    _ => None,
                }
            }
            ExprKind::Index { base, index } => {
                let (place, value) = (self.place(*base), self.value(*index));
                let len = self.count(*base, place.as_ref());
                let ConstValue::Int(value) = value? else { return None };
                if let Some(len) = len
                    && value >= len.into()
                    && self.known.exprs[id] != TypeId::ERROR
                {
                    self.out_of_bounds(*index, "index", value, len);
                    return None;
                }
                match self.type_of(*base) {
                    Type::Array { of, .. } => place?.part(Step::Values(of, u64::try_from(value).ok()?)),
                    _ => None,
                }
            }
            _ => self.value(id).map(Place::Value),
        }
    }

    /// How many values `base[…]` can stand for, if that is known.
    fn count(&self, base: ExprId, place: Option<&Place>) -> Option<u64> {
        let array = match self.type_of(base) {
            Type::Pointer { to, .. } => self.types.get(to),
            other => other,
        };
        match (array, place) {
            (Type::Array { len, .. }, _) => Some(len),
            (_, Some(Place::Value(value))) => self.stored_len(value),
            _ => None,
        }
    }

    /// The length that a slice or a text has.
    fn stored_len(&self, value: &ConstValue) -> Option<u64> {
        match value {
            ConstValue::Slice { len, .. } => Some(*len),
            ConstValue::Str(text) => Some(self.names.get(*text).len() as u64),
            _ => None,
        }
    }

    /// The result of `base.len()`. For an array, this doesn't need its value.
    fn len(&mut self, base: ExprId) -> Option<u64> {
        let place = self.place(base);
        let mut owner = self.type_of(base);
        for _ in 0..self.known.adjustment(base).derefs {
            let Type::Pointer { to, .. } = owner else { return None };
            owner = self.types.get(to);
        }
        match (owner, place) {
            (Type::Array { len, .. }, _) => Some(len),
            (Type::Error, _) => None,
            (_, Some(Place::Value(value))) => self.stored_len(&value),
            (_, Some(Place::Global(address))) => {
                if self.is_constant {
                    self.reads_static(base, address.of);
                }
                None
            }
            _ => None,
        }
    }

    /// Calculates `&base[from..to]`.
    fn slice(
        &mut self,
        id: ExprId,
        base: ExprId,
        from: Option<ExprId>,
        to: Option<ExprId>,
    ) -> Option<ConstValue> {
        let place = self.place(base);
        let count = self.count(base, place.as_ref());
        let mut end = |id: Option<ExprId>| {
            let Some(id) = id else { return Some(None) };
            match self.value(id) {
                Some(ConstValue::Int(value)) => Some(Some((id, value))),
                _ => None,
            }
        };
        let (from, to) = (end(from), end(to));
        if let (Some(Some((at, value))), Some(count)) = (to, count)
            && value > count.into()
        {
            self.out_of_bounds(at, "range end", value, count);
            return None;
        }
        if let Some(Some((at, value))) = from {
            match (to, count) {
                (Some(Some((_, to))), _) if value > to => {
                    self.wrong_order(at, value, to);
                    return None;
                }
                (_, Some(count)) if value > count.into() => {
                    self.out_of_bounds(at, "range start", value, count);
                    return None;
                }
                _ => {}
            }
        }
        let start = self.start_of_values(id, base, place?)?;
        let from = from?.map_or(0, |(_, value)| value);
        let len = to?.map_or(count.map(i128::from), |(_, value)| Some(value))? - from;
        let (from, len) = (u64::try_from(from).ok()?, u64::try_from(len).ok()?);
        let Type::Slice { of, .. } = self.type_of(id) else { return None };
        let start = ConstValue::Address(start.after(Step::Values(of, from)));
        Some(ConstValue::Slice { start: start.into(), len })
    }

    /// The address of the first value that `base[…]` stands for, where `&base[from..to]` is the expression `id`.
    fn start_of_values(&mut self, id: ExprId, base: ExprId, place: Place) -> Option<Address> {
        let place = match place {
            Place::Value(ConstValue::Slice { start, .. }) => Place::Value((*start).clone()),
            place => place,
        };
        match (self.type_of(base), place) {
            (Type::Array { .. }, Place::Global(address))
            | (Type::Pointer { .. } | Type::Slice { .. }, Place::Value(ConstValue::Address(address))) => {
                return Some(address);
            }
            _ if !self.is_constant => {}
            (_, Place::Global(address)) => self.reads_static(base, address.of),
            (Type::Array { .. }, Place::Value(_)) => self.address_of_value(id),
            (Type::Str, Place::Value(_)) => self.part_of_text(id),
            _ => self.calculates_with_address(id),
        }
        None
    }

    /// Reports a calculation with an address in a constant.
    fn unknown_address(&mut self, id: ExprId) -> Option<ConstValue> {
        if self.is_constant {
            self.calculates_with_address(id);
        }
        None
    }

    fn unary(&mut self, id: ExprId, op: UnaryOp, operand: ExprId) -> Option<ConstValue> {
        // The smallest number of a type only fits together with its sign.
        if let (UnaryOp::Neg, ExprKind::Int { value, .. }) = (op, &self.body.exprs[operand].kind) {
            let value = -i128::try_from(*value).ok()?;
            let fits = matches!(self.type_of(id), Type::Int(ty) if ty.signed() && fits(value, ty));
            return fits.then_some(ConstValue::Int(value));
        }
        match (op, self.value(operand)?, self.type_of(id)) {
            (UnaryOp::Neg, ConstValue::Int(value), Type::Int(ty)) if ty.signed() => {
                if !fits(-value, ty) {
                    self.overflows(id, format!("-({value})"), ty, None);
                    return None;
                }
                Some(ConstValue::Int(-value))
            }
            (UnaryOp::Neg, ConstValue::Float(value), _) => Some(ConstValue::Float(-value)),
            (UnaryOp::Not, ConstValue::Int(value), Type::Int(ty)) => Some(ConstValue::Int(wrap(!value, ty))),
            (UnaryOp::Not, ConstValue::Bool(value), _) => Some(ConstValue::Bool(!value)),
            _ => None,
        }
    }

    /// Calculates `left op right` or `left op= right`. Some calculations fail whatever is on the left side.
    fn binary(
        &mut self,
        (id, op): (ExprId, BinaryOp),
        (left, right): (ExprId, ExprId),
        (first, second): (Option<ConstValue>, Option<ConstValue>),
    ) -> Option<ConstValue> {
        let ty = self.type_of(left);
        if let (Type::Int(ty), Some(ConstValue::Int(second))) = (ty, &second) {
            if matches!(op, BinaryOp::Div | BinaryOp::Rem) && *second == 0 {
                self.divides_by_zero(id, right);
                return None;
            }
            if op.is_shift() && !(0..ty.bits().into()).contains(second) {
                // A shift can lose bits, but the number shouldn't become negative.
                let shifted = |ty: IntType| match (&first, u32::try_from(*second)) {
                    (Some(ConstValue::Int(first)), Ok(amount)) if amount < ty.bits() => {
                        op == BinaryOp::Shr || fits(first << amount, ty)
                    }
                    _ => false,
                };
                let help = self.in_larger_type((id, op), (left, right), shifted);
                self.shifts_too_far(id, *second, ty, help);
                return None;
            }
        }
        use ConstValue::{Aggregate, Bool, Char, Float, Int, Str};
        let (first, second) = (first?, second?);
        if matches!(ty, Type::Pointer { .. }) {
            return self.unknown_address(id);
        }
        let ordering = match (&first, &second) {
            (Int(first), Int(second)) => first.partial_cmp(second),
            (Float(first), Float(second)) => first.partial_cmp(second),
            (Bool(first), Bool(second)) => first.partial_cmp(second),
            (Char(first), Char(second)) => first.partial_cmp(second),
            (Str(first), Str(second)) => self.names.get(*first).partial_cmp(self.names.get(*second)),
            (Aggregate { variant: first, .. }, Aggregate { variant: second, .. }) => {
                first.partial_cmp(second)
            }
            _ => return None,
        };
        if op.is_comparison() {
            return Some(Bool(compare(op, ordering)));
        }
        match (first, second, ty) {
            (Int(first), Int(second), Type::Int(ty)) => {
                let result = whole(op, first, second, ty);
                if result.is_none() {
                    let help = self
                        .in_larger_type((id, op), (left, right), |ty| whole(op, first, second, ty).is_some());
                    self.overflows(id, format!("{first} {} {second}", op.symbol()), ty, help);
                }
                result.map(Int)
            }
            (Float(first), Float(second), Type::Float(ty)) => float(op, first, second, ty).map(Float),
            (Bool(first), Bool(second), _) => Some(Bool(match op {
                BinaryOp::BitAnd => first & second,
                BinaryOp::BitOr => first | second,
                BinaryOp::BitXor => first ^ second,
                _ => return None,
            })),
            _ => None,
        }
    }

    fn cast(&mut self, id: ExprId, value: ExprId) -> Option<ConstValue> {
        let (from, to) = (self.known.exprs[value], self.known.exprs[id]);
        let outer = self.cast.replace((value, to));
        let known = self.value(value);
        self.cast = outer;
        let known = known?;
        if from == to {
            return Some(known);
        }
        match (self.types.get(from), self.types.get(to), &known) {
            (Type::Pointer { .. }, Type::Slice { .. }, _) => self.slice_of_array(known, from),
            (Type::Slice { .. }, Type::Slice { .. }, _) => Some(known),
            (Type::Pointer { .. }, Type::Pointer { .. }, _) => Some(known),
            (Type::Pointer { .. }, Type::Int(_), ConstValue::Address(_) | ConstValue::CStr(_)) => {
                self.unknown_address(id)
            }
            (_, to, known) => convert(known, to),
        }
    }
}
