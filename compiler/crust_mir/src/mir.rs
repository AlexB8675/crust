//! The data structures of the MIR.

use crust_hir::{AdtKind, BinaryOp, UnaryOp};
use crust_resolve::{ConstId, FnId, StaticId};
use crust_source::{Id, IdVec, Ident, Span, Symbol};
use crust_typeck::{ConstValue, Signature, Type, TypeId, Types};

crust_source::define_id!(
    /// The memory for one value in a [`Body`]. `_0` is the return value, then come the parameters.
    pub struct Slot
);

crust_source::define_id!(
    /// A block in a [`Body`]. `bb0` is where the function starts.
    pub struct BlockId
);

crust_source::define_id!(
    /// A scope in a [`Body`]. The first one is the whole function.
    pub struct ScopeId
);

impl Slot {
    pub const RETURN: Self = Self(0);
}

impl ScopeId {
    pub const FUNCTION: Self = Self(0);
}

impl BlockId {
    pub const ENTRY: Self = Self(0);
}

pub struct Program {
    pub fns: IdVec<FnId, Function>,
    pub consts: IdVec<ConstId, Global>,
    pub statics: IdVec<StaticId, Global>,
    pub main: Option<FnId>,
}

/// A constant or a global variable.
pub struct Global {
    pub name: Ident,
    /// Its unique name, like that of a [`Function`].
    pub path: String,
    /// Whether it is a `static mut`.
    pub mutable: bool,
    pub ty: TypeId,
    /// Its value when the program starts.
    pub value: ConstValue,
}

/// A [`Global`] that is in memory. Functions use simple constants as [`Operand`]s instead.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum GlobalId {
    Const(ConstId),
    Static(StaticId),
}

pub struct Function {
    pub name: Ident,
    /// Its unique name, with the program or library, the module and the type that it is in:
    /// `viewer::shapes::Circle::area`. In a single file, it starts with the type or the function.
    pub path: String,
    pub is_extern: bool,
    pub signature: Signature,
    /// `None` for `extern` functions.
    pub body: Option<Body>,
    pub span: Span,
}

pub struct Body {
    pub slots: IdVec<Slot, SlotDecl>,
    pub param_count: u32,
    /// Where the names of variables mean something. Each one comes after the one around it.
    pub scopes: IdVec<ScopeId, Scope>,
    /// In the order of the source, so that the code of each scope is in one piece.
    pub blocks: IdVec<BlockId, Block>,
    /// The steps of all places. Use [`Body::steps`].
    pub projections: Vec<Projection>,
}

/// A part of the source where a debugger shows the same variables. Every `let` opens one that ends with the block
/// around it, and so does every arm of a `match` with variables. So two variables with the same name are never in the
/// same scope.
pub struct Scope {
    /// `None` for the whole function, which has the parameters.
    pub parent: Option<ScopeId>,
    /// Where it starts.
    pub span: Span,
}

/// Memory that can be read, written or pointed to: a slot, or what some steps lead to from there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Place {
    pub slot: Slot,
    pub path: Path,
}

/// The steps from a slot to a place, as a part of [`Body::projections`].
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Path {
    pub start: u32,
    pub len: u32,
}

/// One step from a place to another.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Projection {
    /// To what the pointer in this place points to.
    Deref,
    /// To a field of a struct or tuple.
    Field(u32),
    /// To a field of an enum that is this variant.
    VariantField { variant: u32, field: u32 },
    /// To the value of an array with this number, which exists.
    Element(u32),
    /// To the value of an array whose number is in this slot. A check that it exists comes before.
    Index(Slot),
}

impl Program {
    pub fn global(&self, id: GlobalId) -> &Global {
        match id {
            GlobalId::Const(id) => &self.consts[id],
            GlobalId::Static(id) => &self.statics[id],
        }
    }
}

impl From<Slot> for Place {
    fn from(slot: Slot) -> Self {
        Self { slot, path: Path::default() }
    }
}

impl Path {
    pub fn is_empty(self) -> bool {
        self.len == 0
    }

    /// The steps of this path in `projections`.
    pub fn steps(self, projections: &[Projection]) -> &[Projection] {
        &projections[self.start as usize..][..self.len as usize]
    }

    /// Whether this leads out of the slot that it starts from.
    pub fn follows_pointer(self, projections: &[Projection]) -> bool {
        self.steps(projections).contains(&Projection::Deref)
    }
}

pub struct SlotDecl {
    pub ty: TypeId,
    /// `None` for the return value and for temporary values.
    pub name: Option<Ident>,
    pub mutable: bool,
    /// Whether the source takes the address of it or a part of it. If not, only this function can change it.
    pub address_taken: bool,
    /// Where its name means something. For a variable that the program never gets to, this is the whole function.
    pub scope: ScopeId,
}

/// Steps that run one after the other, and what happens after them.
pub struct Block {
    pub statements: Vec<Statement>,
    pub terminator: Terminator,
}

pub struct Statement {
    pub kind: StatementKind,
    pub span: Span,
    pub scope: ScopeId,
}

/// Only `Assign` and `SetVariant` do anything. The others mark what the source does to its variables, for the
/// checks, and `simplify` removes them.
pub enum StatementKind {
    Assign {
        target: Place,
        value: Rvalue,
    },
    /// Makes an enum this variant. The fields of the variant have their values by now.
    SetVariant {
        target: Place,
        variant: u32,
    },
    /// A `let` without a value: from here on, the variable has none.
    Declare(Slot),
    /// The source uses the value of a variable.
    Read(Slot),
    /// The source has just assigned to a variable. The first value in `let x = 1;` is not marked.
    Change(Slot),
}

impl StatementKind {
    /// Whether this does something in the program that is built. The others are only for the checks in the MIR.
    pub fn is_code(&self) -> bool {
        matches!(self, StatementKind::Assign { .. } | StatementKind::SetVariant { .. })
    }
}

/// A value that needs no computation.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Operand {
    Copy(Place),
    Int(i128, TypeId),
    Float(f64, TypeId),
    Bool(bool),
    Char(char),
    Str(Symbol),
    /// Text for C, and the type of a pointer to it. It ends with a zero byte that isn't in the text here.
    CStr(Symbol, TypeId),
    Unit,
}

/// A single computation. It never fails and has no effects.
pub enum Rvalue {
    Use(Operand),
    Unary(UnaryOp, Operand),
    /// An integer plus one. There must be a larger one of its type.
    Next(Operand),
    /// Both sides have the same type, shifts included. Integers wrap.
    Binary(BinaryOp, Operand, Operand),
    /// Whether an integer `+`, `-` or `*` gives a result that doesn't fit.
    Overflows(BinaryOp, Operand, Operand),
    Cast(Operand, TypeId),
    /// The address of an array can also be used as that of its first value.
    AddressOf(Place),
    AddressOfGlobal(GlobalId),
    /// The number of the variant that an enum is, as a `u32`.
    VariantOf(Place),
    /// Moves a pointer by a number of values, which is an `isize` or a `usize`.
    Offset {
        pointer: Operand,
        by: Operand,
    },
    /// How many values lie between two pointers: the first minus the second, as an `isize`.
    Distance(Operand, Operand),
    /// A slice or a text that starts where a pointer leads to. Like its address, the pointer to a whole array is
    /// also one to its first value.
    Slice {
        pointer: Operand,
        len: Operand,
    },
    /// The number of values in a slice, or of bytes in a text.
    Len(Operand),
    /// The pointer to the first value of a slice, or to the first byte of a text.
    Pointer(Operand),
    /// An array with the same value this many times.
    Repeat(Operand, u64),
    /// Whether two texts have the same bytes.
    TextEqual(Operand, Operand),
    /// Whether a character of a text starts at a byte. The end of the text counts as one. The byte must not come
    /// after it.
    IsCharStart {
        text: Operand,
        at: Operand,
    },
}

pub struct Terminator {
    pub kind: TerminatorKind,
    pub span: Span,
    pub scope: ScopeId,
}

pub enum TerminatorKind {
    Goto(BlockId),
    If {
        cond: Operand,
        then: BlockId,
        otherwise: BlockId,
    },
    /// Goes on in the block of the case that a whole number, a character or a `bool` is equal to. Characters count
    /// as their number, and `false` and `true` as 0 and 1.
    Switch {
        value: Operand,
        cases: Vec<(i128, BlockId)>,
        otherwise: BlockId,
    },
    Call {
        callee: FnId,
        args: Vec<Operand>,
        target: Place,
        next: BlockId,
    },
    /// Ends the program with a message unless `cond` is `expected`.
    Assert {
        cond: Operand,
        expected: bool,
        panic: PanicKind,
        next: BlockId,
    },
    Return,
    /// Ends the program with this message.
    Panic(Symbol),
    /// Stands where the program never gets to: at the end of blocks that nothing jumps to, and where a `match` goes
    /// on for values that don't exist.
    Unreachable,
}

/// Why a check ends the program. The numbers in the messages are operands of type `usize`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PanicKind {
    /// The operator is `+`, `-` or `*`.
    Overflow(BinaryOp),
    NegOverflow,
    ShiftTooLarge,
    DivideByZero,
    DivideOverflow,
    /// An array or a slice has no value with this number.
    Index {
        index: Operand,
        len: Operand,
    },
    /// A new slice would go on after the last value.
    SliceEnd {
        end: Operand,
        len: Operand,
    },
    SliceOrder {
        from: Operand,
        to: Operand,
    },
    /// A part of a text would start or end between the bytes of a character.
    InsideCharacter {
        at: Operand,
        len: Operand,
    },
    /// The condition after a pattern has changed the value, so that no pattern fits any more.
    MatchedValueChanged,
}

/// What a panic says.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PanicMessage<'a> {
    Text(&'a str),
    /// Three texts with two numbers between them.
    Numbers([&'a str; 3], [Operand; 2]),
}

impl PanicKind {
    pub fn message(self) -> PanicMessage<'static> {
        use PanicMessage::{Numbers, Text};
        match self {
            PanicKind::Overflow(BinaryOp::Sub) => Text("overflow in subtraction"),
            PanicKind::Overflow(BinaryOp::Mul) => Text("overflow in multiplication"),
            PanicKind::Overflow(_) => Text("overflow in addition"),
            PanicKind::NegOverflow => Text("overflow in negation"),
            PanicKind::ShiftTooLarge => Text("shift amount too large"),
            PanicKind::DivideByZero => Text("division by zero"),
            PanicKind::DivideOverflow => Text("overflow in division"),
            PanicKind::Index { index, len } => {
                Numbers(["index ", " is out of bounds for length ", ""], [index, len])
            }
            PanicKind::SliceEnd { end, len } => {
                Numbers(["range end ", " is out of bounds for length ", ""], [end, len])
            }
            PanicKind::SliceOrder { from, to } => {
                Numbers(["range start ", " is after its end ", ""], [from, to])
            }
            PanicKind::InsideCharacter { at, len } => {
                Numbers(["byte ", " is inside a character of a text with ", " bytes"], [at, len])
            }
            PanicKind::MatchedValueChanged => Text("the matched value changed during the match"),
        }
    }

    /// The numbers in the message.
    pub fn operands(self) -> impl Iterator<Item = Operand> {
        let numbers = match self.message() {
            PanicMessage::Text(_) => None,
            PanicMessage::Numbers(_, numbers) => Some(numbers),
        };
        numbers.into_iter().flatten()
    }
}

impl Body {
    /// The blocks that can be reached, in an order where each one comes before the blocks it leads to,
    /// except where a loop jumps back.
    pub fn reverse_postorder(&self) -> Vec<BlockId> {
        let mut seen = vec![false; self.blocks.len()];
        seen[BlockId::ENTRY.index()] = true;
        let mut order = Vec::new();
        let mut path = vec![(BlockId::ENTRY, self.blocks[BlockId::ENTRY].terminator.kind.targets())];
        while let Some((block, targets)) = path.last_mut() {
            match targets.next() {
                Some(target) if !std::mem::replace(&mut seen[target.index()], true) => {
                    path.push((target, self.blocks[target].terminator.kind.targets()));
                }
                Some(_) => {}
                None => {
                    order.push(*block);
                    path.pop();
                }
            }
        }
        order.reverse();
        order
    }

    /// The steps from the slot of a place to the place itself.
    pub fn steps(&self, place: Place) -> &[Projection] {
        place.path.steps(&self.projections)
    }

    /// The slots of the return value and the parameters.
    pub fn passed_slots(&self) -> impl Iterator<Item = (Slot, &SlotDecl)> {
        self.slots.iter_enumerated().take(self.param_count as usize + 1)
    }

    /// The slot of an argument that is a whole temporary value. The function that is called may use this memory
    /// as its own.
    pub fn passed_temporary(&self, arg: &Operand) -> Option<Slot> {
        let Operand::Copy(Place { slot, path }) = *arg else { return None };
        let decl = &self.slots[slot];
        let is_temporary = decl.name.is_none() && !decl.address_taken && slot != Slot::RETURN;
        (is_temporary && path.is_empty()).then_some(slot)
    }

    pub fn place_type(&self, place: Place, types: &Types) -> TypeId {
        self.steps(place).iter().fold(self.slots[place.slot].ty, |ty, step| step.leads_to(ty, types))
    }

    pub fn type_of(&self, operand: &Operand, types: &Types) -> TypeId {
        match operand {
            Operand::Copy(place) => self.place_type(*place, types),
            constant => constant.constant_type(),
        }
    }
}

impl Operand {
    /// The type of a constant.
    pub(crate) fn constant_type(&self) -> TypeId {
        match self {
            Operand::Int(_, ty) | Operand::Float(_, ty) | Operand::CStr(_, ty) => *ty,
            Operand::Bool(_) => TypeId::BOOL,
            Operand::Char(_) => TypeId::CHAR,
            Operand::Str(_) => TypeId::STR,
            Operand::Unit => TypeId::UNIT,
            Operand::Copy(_) => unreachable!("the type of a place is that of its memory"),
        }
    }
}

impl Projection {
    /// The type after this step from a place with type `ty`.
    pub fn leads_to(self, ty: TypeId, types: &Types) -> TypeId {
        self.try_from_type(ty, types).unwrap_or_else(|| unreachable!("{self:?} from {:?}", types.get(ty)))
    }

    /// Like `leads_to`, but returns `None` if this step isn't possible.
    pub(crate) fn try_from_type(self, ty: TypeId, types: &Types) -> Option<TypeId> {
        match (self, types.get(ty)) {
            (Projection::Deref, Type::Pointer { to, .. }) => Some(to),
            (Projection::Field(index), Type::Tuple(parts)) => types.list(parts).get(index as usize).copied(),
            (Projection::Field(index), Type::Adt(adt)) => {
                let adt = types.adt(adt);
                let fields = &adt.variants.first().filter(|_| adt.kind == AdtKind::Struct)?.fields;
                fields.get(index as usize).map(|field| field.ty)
            }
            (Projection::VariantField { variant, field }, Type::Adt(adt)) => {
                let adt = types.adt(adt);
                let fields =
                    &adt.variants.get(variant as usize).filter(|_| adt.kind == AdtKind::Enum)?.fields;
                fields.get(field as usize).map(|field| field.ty)
            }
            (Projection::Element(index), Type::Array { of, len }) if u64::from(index) < len => Some(of),
            (Projection::Index(_), Type::Array { of, .. }) => Some(of),
            _ => None,
        }
    }
}

impl Rvalue {
    pub fn for_each_operand(&self, mut visit: impl FnMut(&Operand)) {
        match self {
            Rvalue::Use(operand)
            | Rvalue::Unary(_, operand)
            | Rvalue::Next(operand)
            | Rvalue::Cast(operand, _)
            | Rvalue::Len(operand)
            | Rvalue::Pointer(operand)
            | Rvalue::Repeat(operand, _) => visit(operand),
            Rvalue::Binary(_, left, right)
            | Rvalue::Overflows(_, left, right)
            | Rvalue::Offset { pointer: left, by: right }
            | Rvalue::Distance(left, right)
            | Rvalue::Slice { pointer: left, len: right }
            | Rvalue::TextEqual(left, right)
            | Rvalue::IsCharStart { text: left, at: right } => {
                visit(left);
                visit(right);
            }
            Rvalue::AddressOf(_) | Rvalue::AddressOfGlobal(_) | Rvalue::VariantOf(_) => {}
        }
    }
}

impl TerminatorKind {
    pub fn for_each_operand(&self, mut visit: impl FnMut(&Operand)) {
        match self {
            TerminatorKind::If { cond: value, .. } | TerminatorKind::Switch { value, .. } => visit(value),
            TerminatorKind::Assert { cond, panic, .. } => {
                visit(cond);
                panic.operands().for_each(|operand| visit(&operand));
            }
            TerminatorKind::Call { args, .. } => args.iter().for_each(visit),
            TerminatorKind::Goto(_)
            | TerminatorKind::Return
            | TerminatorKind::Panic(_)
            | TerminatorKind::Unreachable => {}
        }
    }

    /// The blocks that can run next. Several cases of a `Switch` can go to the same one.
    pub fn targets(&self) -> impl Iterator<Item = BlockId> {
        let (cases, first, second): (&[_], _, _) = match self {
            TerminatorKind::Goto(next)
            | TerminatorKind::Call { next, .. }
            | TerminatorKind::Assert { next, .. } => (&[], Some(*next), None),
            TerminatorKind::If { then, otherwise, .. } => (&[], Some(*then), Some(*otherwise)),
            TerminatorKind::Switch { cases, otherwise, .. } => (cases, None, Some(*otherwise)),
            TerminatorKind::Return | TerminatorKind::Panic(_) | TerminatorKind::Unreachable => {
                (&[], None, None)
            }
        };
        cases.iter().map(|(_, block)| *block).chain(first).chain(second)
    }

    pub fn for_each_target_mut(&mut self, mut visit: impl FnMut(&mut BlockId)) {
        match self {
            TerminatorKind::Goto(next)
            | TerminatorKind::Call { next, .. }
            | TerminatorKind::Assert { next, .. } => visit(next),
            TerminatorKind::If { then, otherwise, .. } => {
                visit(then);
                visit(otherwise);
            }
            TerminatorKind::Switch { cases, otherwise, .. } => {
                cases.iter_mut().for_each(|(_, block)| visit(block));
                visit(otherwise);
            }
            TerminatorKind::Return | TerminatorKind::Panic(_) | TerminatorKind::Unreachable => {}
        }
    }
}
