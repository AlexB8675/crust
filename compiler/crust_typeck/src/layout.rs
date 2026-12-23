//! Where the parts of each type lie in memory, and how its values are passed around.

use std::cmp::Reverse;

use crust_resolve::AdtId;
use crust_source::{Id, IdVec};

use crate::types::{Type, TypeId, Types};

/// The size of a pointer in bytes.
const POINTER: u64 = 8;

/// No type can have more bytes than this. Larger ones are errors.
pub const MAX_SIZE: u64 = i32::MAX as u64;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Layout {
    /// In bytes, and always a multiple of `align`. Never too small: for a size beyond what fits, it is the
    /// largest `u64`.
    pub size: u64,
    pub align: u64,
    pub value: ValueKind,
    /// For each variant, where its fields start, in the order of the source. A struct or tuple has one variant.
    pub variants: Vec<Vec<u64>>,
}

/// What a value consists of when it is passed around.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ValueKind {
    /// It has no content, like `()`.
    Nothing,
    /// One simple value at the start of its memory.
    Scalar(Scalar),
    /// Two simple values: one at the start, and one at this offset.
    Pair(Scalar, Scalar, u64),
    /// It stays in memory, and its address is passed around.
    Memory,
}

/// A value that fits in a register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scalar {
    /// With this number of bits.
    Int(u32),
    Float(u32),
    Bool,
    Pointer,
}

impl Scalar {
    /// The size and alignment in bytes.
    pub fn size(self) -> u64 {
        match self {
            Scalar::Int(bits) | Scalar::Float(bits) => u64::from(bits / 8),
            Scalar::Bool => 1,
            Scalar::Pointer => POINTER,
        }
    }
}

/// The layout of every type of a program.
pub struct Layouts {
    all: IdVec<TypeId, Layout>,
}

impl Layouts {
    /// Works out all layouts. In `structs`, each one comes after those inside it.
    pub(crate) fn compute(types: &Types, structs: &[AdtId]) -> Self {
        let count = types.table.types.len();
        let mut computer = Computer { types, done: (0..count).map(|_| None).collect() };
        for id in structs {
            computer.adt(*id);
        }
        for index in 0..count {
            computer.require(TypeId::from_index(index));
        }
        let all = computer.done.into_iter().map(|layout| layout.expect("every type has been looked at"));
        Self { all: all.collect() }
    }

    pub fn of(&self, ty: TypeId) -> &Layout {
        &self.all[ty]
    }

    pub(crate) fn is_too_large(&self, ty: TypeId) -> bool {
        self.of(ty).size > MAX_SIZE
    }

    pub(crate) fn any_too_large(&self) -> bool {
        self.all.iter().any(|layout| layout.size > MAX_SIZE)
    }
}

struct Computer<'a> {
    types: &'a Types,
    done: IdVec<TypeId, Option<Layout>>,
}

impl Computer<'_> {
    /// Returns the layout of a type, after working it out if necessary. Types are never nested too deeply for
    /// this, and structs that are inside others are finished before them.
    fn require(&mut self, ty: TypeId) -> &Layout {
        if self.done[ty].is_none() {
            let layout = self.layout(ty);
            self.done[ty] = Some(layout);
        }
        self.done[ty].as_ref().expect("it is there now")
    }

    fn adt(&mut self, id: AdtId) {
        let ty = self.types.adt_type(id);
        let fields: Vec<_> = self.types.adt(id).variants[0].fields.iter().map(|field| field.ty).collect();
        let layout = self.fields(&fields);
        self.done[ty] = Some(layout);
    }

    fn layout(&mut self, ty: TypeId) -> Layout {
        match self.types.get(ty) {
            Type::Int(ty) => scalar(Scalar::Int(ty.bits())),
            Type::Float(ty) => scalar(Scalar::Float(ty.bits())),
            Type::Bool => scalar(Scalar::Bool),
            Type::Char => scalar(Scalar::Int(32)),
            Type::Pointer { .. } => scalar(Scalar::Pointer),
            Type::Str | Type::Slice { .. } => Layout {
                size: 2 * POINTER,
                align: POINTER,
                value: ValueKind::Pair(Scalar::Pointer, Scalar::Int(64), POINTER),
                variants: Vec::new(),
            },
            Type::Array { of, len } => {
                let &Layout { size, align, value, .. } = self.require(of);
                let is_empty = len == 0 || value == ValueKind::Nothing;
                let value = if is_empty { ValueKind::Nothing } else { ValueKind::Memory };
                Layout { size: size.saturating_mul(len), align, value, variants: Vec::new() }
            }
            Type::Tuple(parts) => self.fields(self.types.list(parts)),
            // Only a struct that contains itself isn't finished yet, and that is an error.
            Type::Unit | Type::Never | Type::Error | Type::Adt(_) => {
                Layout { size: 0, align: 1, value: ValueKind::Nothing, variants: Vec::new() }
            }
            Type::Variable(_) => unreachable!("finished types have no variables"),
        }
    }

    /// Puts fields in order of falling alignment, so that there is no space between them, only at the end.
    /// Fields with the same alignment stay in the order of the source.
    fn fields(&mut self, fields: &[TypeId]) -> Layout {
        let mut order: Vec<usize> = (0..fields.len()).collect();
        order.sort_by_key(|&index| Reverse(self.require(fields[index]).align));
        let (mut size, mut align) = (0u64, 1);
        let mut offsets = vec![0; fields.len()];
        // The fields with content. The first one is always at the start.
        let mut values = Vec::new();
        for index in order {
            let field = self.require(fields[index]);
            offsets[index] = size;
            if field.value != ValueKind::Nothing {
                values.push((field.value, size));
            }
            size = size.saturating_add(field.size);
            align = align.max(field.align);
        }
        let value = match values[..] {
            [] => ValueKind::Nothing,
            [(only, _)] => only,
            [(ValueKind::Scalar(first), _), (ValueKind::Scalar(second), offset)] => {
                ValueKind::Pair(first, second, offset)
            }
            _ => ValueKind::Memory,
        };
        let size = size.checked_next_multiple_of(align).unwrap_or(u64::MAX);
        Layout { size, align, value, variants: vec![offsets] }
    }
}

fn scalar(scalar: Scalar) -> Layout {
    let size = scalar.size();
    Layout { size, align: size, value: ValueKind::Scalar(scalar), variants: Vec::new() }
}

#[cfg(test)]
mod tests {
    use super::ValueKind::{Memory, Nothing, Pair};
    use super::*;
    use crate::tests::typed;

    /// The layout of a type, in a program that starts with `items`.
    fn layout(items: &str, ty: &str) -> Layout {
        let typed = typed(&format!("{items} fn f(p: *const {ty}) {{ }}"));
        let pointer = typed.signatures.iter().last().unwrap().params[0];
        let Type::Pointer { to, .. } = typed.types.get(pointer) else { unreachable!() };
        typed.layouts.of(to).clone()
    }

    /// The size, the alignment, and where the fields start.
    fn places(items: &str, ty: &str) -> (u64, u64, Vec<u64>) {
        let layout = layout(items, ty);
        (layout.size, layout.align, layout.variants[0].clone())
    }

    #[test]
    fn fields_are_ordered_by_alignment() {
        assert_eq!(places("struct S { a: u8, b: u64, c: u16 }", "S"), (16, 8, vec![10, 0, 8]));
        assert_eq!(places("struct S { a: u8, b: u8, c: (), d: u8 }", "S"), (3, 1, vec![0, 1, 2, 2]));
        assert_eq!(places("struct S(u8, I, u8); struct I(u8, u32);", "S"), (12, 4, vec![8, 0, 9]));
        assert_eq!(places("", "(u8, u32)"), (8, 4, vec![4, 0]));
        assert_eq!(places("struct S;", "S"), (0, 1, vec![]));
        assert_eq!(places("struct S { p: *S, q: *const (S, S), n: i16 }", "S"), (24, 8, vec![0, 8, 16]));
    }

    #[test]
    fn how_values_are_passed() {
        use Scalar::{Bool, Float, Int, Pointer};
        let items = "struct Meters(f64); struct Point { x: f64, y: f64 } struct Marker; struct Empty { m: Marker, e: () }
            struct Held { p: Meters, e: () } struct Flag { on: bool, at: *Flag } struct Around(Marker, Flag);
            struct Three(u8, u8, u8); struct Nested(Point, u8);";
        for (ty, want) in [
            ("()", Nothing),
            ("Marker", Nothing),
            ("Empty", Nothing),
            ("(Marker, ())", Nothing),
            ("i16", ValueKind::Scalar(Int(16))),
            ("bool", ValueKind::Scalar(Bool)),
            ("*Point", ValueKind::Scalar(Pointer)),
            ("Meters", ValueKind::Scalar(Float(64))),
            ("Held", ValueKind::Scalar(Float(64))),
            ("Point", Pair(Float(64), Float(64), 8)),
            ("Flag", Pair(Pointer, Bool, 8)),
            ("Around", Pair(Pointer, Bool, 8)),
            ("(u8, u32)", Pair(Int(32), Int(8), 4)),
            ("(Meters, Marker, f32)", Pair(Float(64), Float(32), 8)),
            ("Three", Memory),
            ("Nested", Memory),
            ("(Point, Point)", Memory),
            ("(Three,)", Memory),
        ] {
            assert_eq!(layout(items, ty).value, want, "{ty}");
        }
    }
}
