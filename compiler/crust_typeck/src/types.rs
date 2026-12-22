//! The types of the language.

use std::fmt;

use crust_hir::TypeRefKind;
use crust_resolve::PrimitiveType;
use crust_source::IdVec;
use rustc_hash::FxHashMap;

crust_source::define_id!(
    /// A type in [`Types`]. Equal types have equal ids.
    pub struct TypeId
);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Type {
    Int(IntType),
    Float(FloatType),
    Bool,
    Unit,
    /// The type of an expression that never finishes, such as `return`. It fits every other type.
    Never,
    /// The type of something that has already been reported. It fits every other type.
    Error,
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

impl From<PrimitiveType> for Type {
    fn from(ty: PrimitiveType) -> Self {
        match ty {
            PrimitiveType::I8 => Type::Int(IntType::I8),
            PrimitiveType::I16 => Type::Int(IntType::I16),
            PrimitiveType::I32 => Type::Int(IntType::I32),
            PrimitiveType::I64 => Type::Int(IntType::I64),
            PrimitiveType::Isize => Type::Int(IntType::Isize),
            PrimitiveType::U8 => Type::Int(IntType::U8),
            PrimitiveType::U16 => Type::Int(IntType::U16),
            PrimitiveType::U32 => Type::Int(IntType::U32),
            PrimitiveType::U64 => Type::Int(IntType::U64),
            PrimitiveType::Usize => Type::Int(IntType::Usize),
            PrimitiveType::F32 => Type::Float(FloatType::F32),
            PrimitiveType::F64 => Type::Float(FloatType::F64),
            PrimitiveType::Bool => Type::Bool,
        }
    }
}

impl From<TypeRefKind> for Type {
    fn from(kind: TypeRefKind) -> Self {
        match kind {
            TypeRefKind::Primitive(ty) => ty.into(),
            TypeRefKind::Unit => Type::Unit,
            TypeRefKind::Error => Type::Error,
        }
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Type::Int(IntType::Isize) => "isize",
            Type::Int(IntType::Usize) => "usize",
            Type::Int(ty) => return write!(f, "{}{}", if ty.signed() { "i" } else { "u" }, ty.bits()),
            Type::Float(ty) => return write!(f, "f{}", ty.bits()),
            Type::Bool => "bool",
            Type::Unit => "()",
            Type::Never => "never",
            Type::Error => "error",
        };
        f.write_str(name)
    }
}

/// Every type of the program, stored once each.
#[derive(Default)]
pub struct Types {
    all: IdVec<TypeId, Type>,
    ids: FxHashMap<Type, TypeId>,
}

impl Types {
    pub fn get(&self, id: TypeId) -> Type {
        self.all[id]
    }

    /// Returns the id of a type, adding it if it is new.
    pub fn intern(&mut self, ty: Type) -> TypeId {
        *self.ids.entry(ty).or_insert_with(|| self.all.push(ty))
    }

    pub fn name(&self, id: TypeId) -> String {
        self.get(id).to_string()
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
        let (a, b) = (types.intern(Type::Bool), types.intern(Type::Int(IntType::U8)));
        assert_eq!(types.intern(Type::Bool), a);
        assert_ne!(a, b);
        assert_eq!((types.get(b), types.name(b).as_str()), (Type::Int(IntType::U8), "u8"));
    }
}
