//! The types of the language.

use crust_hir::{AdtKind, Length, Program, Shape, TypeRefId, TypeRefKind};
use crust_resolve::{AdtId, PrimitiveType};
use crust_source::{Id, IdVec, Ident};
use rustc_hash::FxHashMap;

use crate::constants::Lengths;
use crate::overlay::{Added, Remap};

crust_source::define_id!(
    /// A type in [`Types`]. Equal types have equal ids.
    pub struct TypeId
);

crust_source::define_id!(
    /// The types in a tuple. Equal lists have equal ids.
    pub struct ListId
);

crust_source::define_id!(
    /// A type that isn't known yet, while a function body is checked.
    pub struct VariableId
);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Type {
    Int(IntType),
    Float(FloatType),
    Bool,
    Char,
    /// Text that can't be changed: a pointer and a length.
    Str,
    Unit,
    /// The type of an expression that never finishes, such as `return`. It fits every other type.
    Never,
    /// The type of something that has already been reported. It fits every other type.
    Error,
    Pointer {
        to: TypeId,
        mutable: bool,
    },
    /// A pointer to several values, and their number.
    Slice {
        of: TypeId,
        mutable: bool,
    },
    Array {
        of: TypeId,
        len: u64,
    },
    Tuple(ListId),
    /// A struct or an enum.
    Adt(AdtId),
    /// Only while a body is checked.
    Variable(VariableId),
}

/// A type that the program defines.
#[derive(Clone, Debug)]
pub struct Adt {
    pub kind: AdtKind,
    pub name: Ident,
    /// Its name in messages, with the module that it is in: `shapes::Circle`
    pub path: String,
    /// A struct has exactly one.
    pub variants: Vec<Variant>,
}

#[derive(Clone, Debug)]
pub struct Variant {
    pub name: Ident,
    pub shape: Shape,
    pub fields: Vec<Field>,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    /// `None` in a [`Shape::Tuple`].
    pub name: Option<Ident>,
    pub ty: TypeId,
}

macro_rules! known_types {
    ($($name:ident $ty:expr;)*) => {
        #[allow(clippy::upper_case_acronyms)]
        enum Known { $($name),* }

        /// Types without parts have the same id everywhere.
        impl TypeId {
            $(pub const $name: TypeId = TypeId(Known::$name as u32);)*
        }

        const KNOWN: &[Type] = &[$($ty),*];
    };
}

known_types! {
    ERROR Type::Error;
    NEVER Type::Never;
    UNIT Type::Unit;
    BOOL Type::Bool;
    CHAR Type::Char;
    STR Type::Str;
    I8 Type::Int(IntType::I8);
    I16 Type::Int(IntType::I16);
    I32 Type::Int(IntType::I32);
    I64 Type::Int(IntType::I64);
    ISIZE Type::Int(IntType::Isize);
    U8 Type::Int(IntType::U8);
    U16 Type::Int(IntType::U16);
    U32 Type::Int(IntType::U32);
    U64 Type::Int(IntType::U64);
    USIZE Type::Int(IntType::Usize);
    F32 Type::Float(FloatType::F32);
    F64 Type::Float(FloatType::F64);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IntType {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FloatType {
    F32,
    F64,
}

impl IntType {
    pub fn bits(self) -> u32 {
        match self {
            IntType::I8 | IntType::U8 => 8,
            IntType::I16 | IntType::U16 => 16,
            IntType::I32 | IntType::U32 => 32,
            IntType::I64 | IntType::U64 | IntType::Isize | IntType::Usize => 64,
        }
    }

    pub fn signed(self) -> bool {
        matches!(self, IntType::I8 | IntType::I16 | IntType::I32 | IntType::I64 | IntType::Isize)
    }

    pub fn min(self) -> i128 {
        if self.signed() { -(1 << (self.bits() - 1)) } else { 0 }
    }

    pub fn max(self) -> i128 {
        (1 << (self.bits() - u32::from(self.signed()))) - 1
    }
}

impl FloatType {
    pub fn bits(self) -> u32 {
        match self {
            FloatType::F32 => 32,
            FloatType::F64 => 64,
        }
    }
}

impl Type {
    pub fn is_number(self) -> bool {
        matches!(self, Type::Int(_) | Type::Float(_))
    }
}

impl From<IntType> for TypeId {
    fn from(ty: IntType) -> Self {
        match ty {
            IntType::I8 => TypeId::I8,
            IntType::I16 => TypeId::I16,
            IntType::I32 => TypeId::I32,
            IntType::I64 => TypeId::I64,
            IntType::Isize => TypeId::ISIZE,
            IntType::U8 => TypeId::U8,
            IntType::U16 => TypeId::U16,
            IntType::U32 => TypeId::U32,
            IntType::U64 => TypeId::U64,
            IntType::Usize => TypeId::USIZE,
        }
    }
}

impl From<PrimitiveType> for TypeId {
    fn from(ty: PrimitiveType) -> Self {
        match ty {
            PrimitiveType::I8 => TypeId::I8,
            PrimitiveType::I16 => TypeId::I16,
            PrimitiveType::I32 => TypeId::I32,
            PrimitiveType::I64 => TypeId::I64,
            PrimitiveType::Isize => TypeId::ISIZE,
            PrimitiveType::U8 => TypeId::U8,
            PrimitiveType::U16 => TypeId::U16,
            PrimitiveType::U32 => TypeId::U32,
            PrimitiveType::U64 => TypeId::U64,
            PrimitiveType::Usize => TypeId::USIZE,
            PrimitiveType::F32 => TypeId::F32,
            PrimitiveType::F64 => TypeId::F64,
            PrimitiveType::Bool => TypeId::BOOL,
            PrimitiveType::Char => TypeId::CHAR,
            PrimitiveType::Str => TypeId::STR,
        }
    }
}

/// The type that a type written in the source stands for. An array whose length isn't known has an error.
pub(crate) fn written_type(
    program: &Program,
    lengths: &Lengths,
    id: TypeRefId,
    types: &mut impl TypeStore,
) -> TypeId {
    let mut part = |id| written_type(program, lengths, id, types);
    let ty = match &program.types[id].kind {
        TypeRefKind::Primitive(ty) => return (*ty).into(),
        TypeRefKind::Unit => return TypeId::UNIT,
        TypeRefKind::Error => return TypeId::ERROR,
        TypeRefKind::Adt(adt) => Type::Adt(*adt),
        TypeRefKind::Pointer { mutable, to } => Type::Pointer { to: part(*to), mutable: *mutable },
        TypeRefKind::Slice { mutable, of } => Type::Slice { of: part(*of), mutable: *mutable },
        TypeRefKind::Array { of, len } => {
            let of = part(*of);
            let Some(len) = known_length(lengths, *len) else { return TypeId::ERROR };
            Type::Array { of, len }
        }
        TypeRefKind::Tuple(parts) => {
            let parts: Vec<_> = parts.iter().map(|id| part(*id)).collect();
            Type::Tuple(types.intern_list(&parts))
        }
    };
    let ty = types.intern(ty);
    // The parser has reported those that are deeper.
    if types.depth(ty) > MAX_TYPE_DEPTH { TypeId::ERROR } else { ty }
}

/// The number that a length stands for. `None` after an error.
pub(crate) fn known_length(lengths: &Lengths, len: Length) -> Option<u64> {
    match len {
        Length::Known(len) => Some(len),
        Length::Calculated(id) => lengths[id],
    }
}

/// How many types can be inside each other. Later stages walk through them recursively.
pub(crate) const MAX_TYPE_DEPTH: u32 = 2_000;

/// A place that stores each type once: [`Types`], or an [`Overlay`](crate::overlay::Overlay) on top of it.
pub(crate) trait TypeStore {
    fn get(&self, id: TypeId) -> Type;

    /// Returns the id of a type, adding it if it is new.
    fn intern(&mut self, ty: Type) -> TypeId;

    fn list(&self, id: ListId) -> &[TypeId];

    fn intern_list(&mut self, items: &[TypeId]) -> ListId;

    fn adt(&self, id: AdtId) -> &Adt;

    /// How many types are inside each other, this one included. A variable counts as one.
    fn depth(&self, id: TypeId) -> u32;

    /// Works out the depth of a type from those of its parts, for `intern`.
    fn new_depth(&self, ty: Type) -> u32 {
        1 + match ty {
            Type::Pointer { to: part, .. } | Type::Slice { of: part, .. } | Type::Array { of: part, .. } => {
                self.depth(part)
            }
            Type::Tuple(parts) => self.list(parts).iter().map(|part| self.depth(*part)).max().unwrap_or(0),
            _ => 0,
        }
    }
}

/// Names longer than this end with `…`. Without a limit, `(a, a)` in `(b, b)` in `(c, c)` … would never end.
const LONGEST_NAME: usize = 160;

/// The type as it is written in the source. Very long names are cut.
///
/// `known` replaces a type that isn't decided yet by what is known about it. A variable is written `_`.
pub(crate) fn type_name(store: &impl TypeStore, id: TypeId, known: &impl Fn(TypeId) -> TypeId) -> String {
    let mut out = String::new();
    write_name(store, id, known, &mut out);
    out
}

fn write_name(store: &impl TypeStore, id: TypeId, known: &impl Fn(TypeId) -> TypeId, out: &mut String) {
    if out.len() > LONGEST_NAME {
        if !out.ends_with('…') {
            out.push('…');
        }
        return;
    }
    let pointer = |mutable| if mutable { "*" } else { "*const " };
    match store.get(known(id)) {
        Type::Int(IntType::Isize) => out.push_str("isize"),
        Type::Int(IntType::Usize) => out.push_str("usize"),
        Type::Int(ty) => {
            out.push(if ty.signed() { 'i' } else { 'u' });
            out.push_str(&ty.bits().to_string());
        }
        Type::Float(ty) => {
            out.push('f');
            out.push_str(&ty.bits().to_string());
        }
        Type::Bool => out.push_str("bool"),
        Type::Char => out.push_str("char"),
        Type::Str => out.push_str("str"),
        Type::Unit => out.push_str("()"),
        Type::Never => out.push_str("never"),
        Type::Error => out.push_str("error"),
        Type::Pointer { to, mutable } => {
            out.push_str(pointer(mutable));
            write_name(store, to, known, out);
        }
        Type::Slice { of, mutable } => {
            out.push_str(pointer(mutable));
            out.push('[');
            write_name(store, of, known, out);
            close(out, "]");
        }
        Type::Array { of, len } => {
            out.push('[');
            write_name(store, of, known, out);
            close(out, &format!("; {len}]"));
        }
        Type::Tuple(items) => {
            out.push('(');
            let items = store.list(items);
            for (index, item) in items.iter().enumerate() {
                if out.ends_with('…') {
                    break;
                }
                out.push_str(if index > 0 { ", " } else { "" });
                write_name(store, *item, known, out);
            }
            close(out, if items.len() == 1 { ",)" } else { ")" });
        }
        Type::Adt(adt) => out.push_str(&store.adt(adt).path),
        Type::Variable(_) => out.push('_'),
    }
}

/// Adds the text after a part of a type, unless the name was cut inside it.
fn close(out: &mut String, text: &str) {
    if !out.ends_with('…') {
        out.push_str(text);
    }
}

/// Types and lists stored once each, with ids that count from some start.
#[derive(Default)]
pub(crate) struct Table {
    pub types: Vec<Type>,
    pub depths: Vec<u32>,
    pub lists: Vec<Box<[TypeId]>>,
    pub type_ids: FxHashMap<Type, TypeId>,
    pub list_ids: FxHashMap<Box<[TypeId]>, ListId>,
}

/// The type of a pointer to the first value of a slice, or to the first byte of a text.
fn start_of(slice: Type) -> Option<Type> {
    match slice {
        Type::Slice { of, mutable } => Some(Type::Pointer { to: of, mutable }),
        Type::Str => Some(Type::Pointer { to: TypeId::U8, mutable: false }),
        _ => None,
    }
}

/// Every type of the program, stored once each. With each slice, there is also the pointer to its first value.
pub struct Types {
    pub(crate) table: Table,
    pub(crate) adts: IdVec<AdtId, Adt>,
}

impl Default for Types {
    fn default() -> Self {
        let mut types = Self { table: Table::default(), adts: IdVec::new() };
        // Those that belong to others come after all that have a fixed id.
        for (index, ty) in KNOWN.iter().enumerate() {
            types.add(*ty);
            debug_assert_eq!(types.table.types.len(), index + 1);
        }
        types.intern(start_of(Type::Str).expect("a text has one"));
        types
    }
}

impl Types {
    pub fn get(&self, id: TypeId) -> Type {
        self.table.types[id.index()]
    }

    /// The types in a tuple.
    pub fn list(&self, id: ListId) -> &[TypeId] {
        &self.table.lists[id.index()]
    }

    pub fn adt(&self, id: AdtId) -> &Adt {
        &self.adts[id]
    }

    /// Every type, in the order of the ids. The parts of a type come before it.
    pub fn all(&self) -> impl Iterator<Item = Type> {
        self.table.types.iter().copied()
    }

    /// All types that the program and its libraries define.
    pub fn definitions(&self) -> impl Iterator<Item = (AdtId, TypeId)> {
        self.adts.iter_enumerated().map(|(id, _)| (id, self.adt_type(id)))
    }

    /// The type that a definition makes.
    pub(crate) fn adt_type(&self, id: AdtId) -> TypeId {
        self.table.type_ids[&Type::Adt(id)]
    }

    /// The type of a pointer to the first value of a slice, or to the first byte of a text.
    pub fn pointer_in(&self, slice: TypeId) -> TypeId {
        let pointer = start_of(self.get(slice)).expect("only slices and text have one");
        self.table.type_ids[&pointer]
    }

    /// The type as it is written in the source.
    pub fn name(&self, id: TypeId) -> String {
        type_name(self, id, &|id| id)
    }

    fn add(&mut self, ty: Type) -> TypeId {
        let depth = self.new_depth(ty);
        let id = TypeId::from_index(self.table.types.len());
        self.table.types.push(ty);
        self.table.depths.push(depth);
        self.table.type_ids.insert(ty, id);
        id
    }

    /// Takes in the types that an overlay has added. Types with variables in them are left behind.
    pub(crate) fn absorb(&mut self, added: Added) -> Remap {
        added.move_into(self)
    }
}

impl TypeStore for Types {
    fn get(&self, id: TypeId) -> Type {
        self.get(id)
    }

    fn intern(&mut self, ty: Type) -> TypeId {
        debug_assert!(!matches!(ty, Type::Variable(_)), "variables belong to an overlay");
        if let Some(id) = self.table.type_ids.get(&ty) {
            return *id;
        }
        let id = self.add(ty);
        if let Some(pointer) = start_of(ty) {
            self.intern(pointer);
        }
        id
    }

    fn depth(&self, id: TypeId) -> u32 {
        self.table.depths[id.index()]
    }

    fn list(&self, id: ListId) -> &[TypeId] {
        self.list(id)
    }

    fn adt(&self, id: AdtId) -> &Adt {
        self.adt(id)
    }

    fn intern_list(&mut self, items: &[TypeId]) -> ListId {
        let Table { lists, list_ids, .. } = &mut self.table;
        if let Some(id) = list_ids.get(items) {
            return *id;
        }
        lists.push(items.into());
        let id = ListId::from_index(lists.len() - 1);
        list_ids.insert(items.into(), id);
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_ranges() {
        assert_eq!((IntType::I8.min(), IntType::I8.max()), (-128, 127));
        assert_eq!((IntType::U64.min(), IntType::U64.max()), (0, u64::MAX.into()));
        assert_eq!((IntType::Isize.min(), IntType::Usize.max()), (i64::MIN.into(), u64::MAX.into()));
    }

    #[test]
    fn equal_types_have_equal_ids() {
        let mut types = Types::default();
        assert_eq!(types.intern(Type::Int(IntType::U8)), TypeId::U8);
        assert_eq!(types.get(TypeId::F64), Type::Float(FloatType::F64));
        let to_u8 = types.intern(Type::Pointer { to: TypeId::U8, mutable: true });
        assert_eq!(types.intern(Type::Pointer { to: TypeId::U8, mutable: true }), to_u8);
        assert_ne!(types.intern(Type::Pointer { to: TypeId::U8, mutable: false }), to_u8);
        assert_eq!(types.intern_list(&[TypeId::U8, to_u8]), types.intern_list(&[TypeId::U8, to_u8]));
    }

    #[test]
    fn every_slice_has_the_type_of_a_pointer_to_its_start() {
        let mut types = Types::default();
        for (of, mutable) in [(TypeId::I32, true), (TypeId::I32, false), (TypeId::STR, true)] {
            let slice = types.intern(Type::Slice { of, mutable });
            assert_eq!(types.get(types.pointer_in(slice)), Type::Pointer { to: of, mutable });
        }
        let in_text = types.pointer_in(TypeId::STR);
        assert_eq!(types.get(in_text), Type::Pointer { to: TypeId::U8, mutable: false });
    }

    #[test]
    fn types_are_named_as_they_are_written() {
        let mut types = Types::default();
        let slice = types.intern(Type::Slice { of: TypeId::U8, mutable: false });
        let array = types.intern(Type::Array { of: slice, len: 3 });
        let pointer = types.intern(Type::Pointer { to: array, mutable: true });
        assert_eq!(types.name(pointer), "*[*const [u8]; 3]");
        let (one, two) =
            (types.intern_list(&[TypeId::CHAR]), types.intern_list(&[TypeId::STR, TypeId::ISIZE]));
        let (one, two) = (types.intern(Type::Tuple(one)), types.intern(Type::Tuple(two)));
        assert_eq!((types.name(one), types.name(two)), ("(char,)".into(), "(str, isize)".into()));
    }
}
