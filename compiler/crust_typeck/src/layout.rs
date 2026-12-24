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
    /// What tells the variants of an enum apart. `None` if there is at most one variant.
    pub tag: Option<Tag>,
    /// Where in the value a pointer lies that is never null.
    pub never_null: Option<u64>,
    /// Whether a pointer can be in the value.
    pub has_pointers: bool,
    /// Whether an `alias struct` can be in the value, so that every pointer to it counts as one with an `alias`.
    pub is_alias: bool,
}

/// What tells the variants of an enum apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tag {
    /// The index of the variant, a number with this many bits at the start of the value.
    Number(u32),
    /// The pointer at this offset. It is null for the variant `empty`, which has no content, and never null for the
    /// other one.
    NullPointer { offset: u64, empty: u32 },
}

/// What a value consists of when it is passed around.
///
/// If one part of a pair is a `NullablePointer`, the other one may have no value.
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
    /// Never null.
    Pointer,
    /// Null for the empty variant of an enum.
    NullablePointer,
}

impl Scalar {
    /// The size and alignment in bytes.
    pub fn size(self) -> u64 {
        match self {
            Scalar::Int(bits) | Scalar::Float(bits) => u64::from(bits / 8),
            Scalar::Bool => 1,
            Scalar::Pointer | Scalar::NullablePointer => POINTER,
        }
    }
}

/// The layout of every type of a program.
pub struct Layouts {
    all: IdVec<TypeId, Layout>,
}

impl Layouts {
    /// Works out all layouts. In `adts`, each type comes after those inside it.
    pub(crate) fn compute(types: &Types, adts: &[AdtId]) -> Self {
        let count = types.table.types.len();
        let mut computer = Computer { types, done: (0..count).map(|_| None).collect() };
        for id in adts {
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

    /// The pointer, slice or text that a parameter with this type is, for the aliasing rule: the type itself, or
    /// what is in an enum that is a pointer or null.
    pub fn pointer(&self, ty: TypeId, types: &Types) -> Option<TypeId> {
        match types.get(ty) {
            Type::Pointer { .. } | Type::Slice { .. } | Type::Str => Some(ty),
            _ => self.nullable_pointer(ty, types),
        }
    }

    /// The pointer, slice or text in an enum that is null for the empty variant, if the other variant has no other
    /// content.
    pub fn nullable_pointer(&self, ty: TypeId, types: &Types) -> Option<TypeId> {
        let Some(Tag::NullPointer { empty, .. }) = self.of(ty).tag else { return None };
        let Type::Adt(adt) = types.get(ty) else { return None };
        let fields = types.adt(adt).variants[1 - empty as usize].fields.iter().map(|field| field.ty);
        let mut content = fields.filter(|ty| self.of(*ty).value != ValueKind::Nothing);
        let only = content.next().filter(|_| content.next().is_none())?;
        matches!(types.get(only), Type::Pointer { .. } | Type::Slice { .. } | Type::Str).then_some(only)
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
    /// this, and structs and enums that are inside others are finished before them.
    fn require(&mut self, ty: TypeId) -> &Layout {
        if self.done[ty].is_none() {
            let layout = self.layout(ty);
            self.done[ty] = Some(layout);
        }
        self.done[ty].as_ref().expect("it is there now")
    }

    fn adt(&mut self, id: AdtId) {
        let ty = self.types.adt_type(id);
        let variants = self.types.adt(id).variants.iter();
        let variants: Vec<Vec<TypeId>> =
            variants.map(|variant| variant.fields.iter().map(|field| field.ty).collect()).collect();
        let layout = match &variants[..] {
            [] => nothing(),
            [only] => self.fields(only),
            [first, second] => {
                self.with_null_pointer(first, second).unwrap_or_else(|| self.with_tag(&variants))
            }
            _ => self.with_tag(&variants),
        };
        let is_alias = layout.is_alias || self.types.adt(id).is_alias;
        self.done[ty] = Some(Layout { is_alias, ..layout });
    }

    fn layout(&mut self, ty: TypeId) -> Layout {
        match self.types.get(ty) {
            Type::Int(ty) => scalar(Scalar::Int(ty.bits())),
            Type::Float(ty) => scalar(Scalar::Float(ty.bits())),
            Type::Bool => scalar(Scalar::Bool),
            Type::Char => scalar(Scalar::Int(32)),
            Type::Pointer { .. } => {
                Layout { never_null: Some(0), has_pointers: true, ..scalar(Scalar::Pointer) }
            }
            Type::Str | Type::Slice { .. } => Layout {
                size: 2 * POINTER,
                align: POINTER,
                value: ValueKind::Pair(Scalar::Pointer, Scalar::Int(64), POINTER),
                never_null: Some(0),
                has_pointers: true,
                ..nothing()
            },
            Type::Array { of, len } => {
                let &Layout { size, align, value, never_null, has_pointers, is_alias, .. } = self.require(of);
                let is_empty = len == 0 || value == ValueKind::Nothing;
                let value = if is_empty { ValueKind::Nothing } else { ValueKind::Memory };
                let never_null = never_null.filter(|_| !is_empty);
                let size = size.saturating_mul(len);
                Layout { size, align, value, never_null, has_pointers, is_alias, ..nothing() }
            }
            Type::Tuple(parts) => self.fields(self.types.list(parts)),
            // Only a type that contains itself isn't finished yet, and that is an error.
            Type::Unit | Type::Never | Type::Error | Type::Adt(_) => nothing(),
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
        let mut never_null = None;
        let (mut has_pointers, mut is_alias) = (false, false);
        for index in order {
            let field = self.require(fields[index]);
            has_pointers |= field.has_pointers;
            is_alias |= field.is_alias;
            offsets[index] = size;
            if field.value != ValueKind::Nothing {
                values.push((field.value, size));
            }
            never_null = never_null.or(field.never_null.map(|offset| size.saturating_add(offset)));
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
        Layout { size, align, value, variants: vec![offsets], tag: None, never_null, has_pointers, is_alias }
    }

    /// Lets null stand for a variant without content, if the other one has a pointer that is never null.
    ///
    /// The enum itself can then be null, so an enum around this one needs a tag.
    fn with_null_pointer(&mut self, first: &[TypeId], second: &[TypeId]) -> Option<Layout> {
        let (first, second) = (self.fields(first), self.fields(second));
        let (empty, content, index) = match (first.value, second.value) {
            (ValueKind::Nothing, _) => (first, second, 0),
            (_, ValueKind::Nothing) => (second, first, 1),
            _ => return None,
        };
        let offset = content.never_null?;
        let tag = Some(Tag::NullPointer { offset, empty: index });
        let value = match content.value {
            ValueKind::Scalar(_) => ValueKind::Scalar(Scalar::NullablePointer),
            ValueKind::Pair(_, second, at) if offset == 0 => {
                ValueKind::Pair(Scalar::NullablePointer, second, at)
            }
            ValueKind::Pair(first, _, at) => ValueKind::Pair(first, Scalar::NullablePointer, at),
            kind => kind,
        };
        let align = content.align.max(empty.align);
        // Even fields without content can't be outside of the value.
        let size = content.size.max(empty.size).checked_next_multiple_of(align).unwrap_or(u64::MAX);
        let is_alias = content.is_alias || empty.is_alias;
        let mut variants = [content.variants, empty.variants].concat();
        if index == 0 {
            variants.reverse();
        }
        Some(Layout { size, align, value, variants, tag, never_null: None, has_pointers: true, is_alias })
    }

    /// Puts a number for the variant first, and then the fields of each variant in order of rising alignment, so that
    /// small ones fill the space behind the number.
    fn with_tag(&mut self, variants: &[Vec<TypeId>]) -> Layout {
        let bits = match variants.len() {
            0..=0x100 => 8,
            0x101..=0x1_0000 => 16,
            _ => 32,
        };
        let tag = Scalar::Int(bits);
        let (mut largest, mut align) = (tag.size(), tag.size());
        let (mut has_content, mut has_pointers, mut is_alias) = (false, false, false);
        let mut all = Vec::with_capacity(variants.len());
        for fields in variants {
            let mut order: Vec<usize> = (0..fields.len()).collect();
            order.sort_by_key(|&index| self.require(fields[index]).align);
            let mut size = tag.size();
            let mut offsets = vec![0; fields.len()];
            for index in order {
                let field = self.require(fields[index]);
                size = size.checked_next_multiple_of(field.align).unwrap_or(u64::MAX);
                offsets[index] = size;
                size = size.saturating_add(field.size);
                align = align.max(field.align);
                has_content |= field.value != ValueKind::Nothing;
                has_pointers |= field.has_pointers;
                is_alias |= field.is_alias;
            }
            largest = largest.max(size);
            all.push(offsets);
        }
        Layout {
            size: largest.checked_next_multiple_of(align).unwrap_or(u64::MAX),
            align,
            value: if has_content { ValueKind::Memory } else { ValueKind::Scalar(tag) },
            variants: all,
            tag: Some(Tag::Number(bits)),
            never_null: None,
            has_pointers,
            is_alias,
        }
    }
}

fn nothing() -> Layout {
    Layout {
        size: 0,
        align: 1,
        value: ValueKind::Nothing,
        variants: Vec::new(),
        tag: None,
        never_null: None,
        has_pointers: false,
        is_alias: false,
    }
}

fn scalar(scalar: Scalar) -> Layout {
    let size = scalar.size();
    Layout { size, align: size, value: ValueKind::Scalar(scalar), ..nothing() }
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

    #[test]
    fn what_is_in_a_value() {
        let items =
            "struct P(i32, *i32); enum E { A, B(str), C(i32) } enum M { No, Yes(*i32) } alias struct A(i32);
            struct Holder(*A);";
        for (ty, want) in [
            ("i32", (false, false)),
            ("str", (true, false)),
            ("P", (true, false)),
            ("(i32, [P; 2])", (true, false)),
            ("E", (true, false)),
            ("M", (true, false)),
            ("A", (false, true)),
            ("[(A, P); 2]", (true, true)),
            ("Holder", (true, false)),
        ] {
            let found = layout(items, ty);
            assert_eq!((found.has_pointers, found.is_alias), want, "{ty}");
        }
    }

    #[test]
    fn enum_layout() {
        let v = "enum V { Null, Number(f64), Pair { a: i32, b: i32 } }";
        let found = layout(v, "V");
        assert_eq!((found.size, found.align, found.value, found.tag), (16, 8, Memory, Some(Tag::Number(8))));
        assert_eq!(found.variants, [vec![], vec![8], vec![4, 8]]);
        assert_eq!(found.never_null, None);

        let found = layout("enum E { A, B }", "E");
        assert_eq!(
            (found.size, found.value, found.tag),
            (1, ValueKind::Scalar(Scalar::Int(8)), Some(Tag::Number(8)))
        );
        let found = layout("enum E { A(()), B([i64; 0]) }", "E");
        assert_eq!((found.size, found.align, found.value), (8, 8, ValueKind::Scalar(Scalar::Int(8))));
        let found = layout("enum E { }", "E");
        assert_eq!((found.size, found.align, found.value, found.tag), (0, 1, Nothing, None));
        let names: Vec<_> = (0..300).map(|index| format!("A{index}")).collect();
        let found = layout(&format!("enum E {{ {} }}", names.join(", ")), "E");
        assert_eq!((found.size, found.tag), (2, Some(Tag::Number(16))));

        let found = layout("enum E { Only(i32) }", "E");
        assert_eq!((found.size, found.value, found.tag), (4, ValueKind::Scalar(Scalar::Int(32)), None));
        assert_eq!(
            layout("enum E { A, B { a: u8, b: u64, c: u16 } }", "E").variants,
            [vec![], vec![1, 8, 2]]
        );
    }

    #[test]
    fn null_stands_for_an_empty_variant() {
        let items =
            "enum Maybe { None, Some(*i32) } struct S { n: i64, p: (u8, *const S) } enum One { Only(*u8) }";
        for (item, ty, want) in [
            ("", "Maybe", Some((8, 0, 0))),
            ("enum E { Some(*i32), None }", "E", Some((8, 0, 1))),
            ("enum E { None(()), Some(str) }", "E", Some((16, 0, 0))),
            ("enum E { None, Some(*const [i32]) }", "E", Some((16, 0, 0))),
            ("enum E { None, Some(S) }", "E", Some((24, 8, 0))),
            ("enum E { None, Some { n: i32, p: *u8 } }", "E", Some((16, 0, 0))),
            ("enum E { None([i64; 0]), Some(*u8) }", "E", Some((8, 0, 0))),
            ("enum E { None, Some([(u8, *u8); 3]) }", "E", Some((48, 0, 0))),
            ("enum E { None, Some(One) }", "E", Some((8, 0, 0))),
            ("enum E { A, B([*i32; 0]) }", "E", None),
            ("enum E { A, B(Maybe) }", "E", None),
            ("enum E { A, B, C(*i32) }", "E", None),
            ("enum E { A(i32), B(*i32) }", "E", None),
        ] {
            let found = layout(&format!("{items} {item}"), ty);
            let null = match found.tag {
                Some(Tag::NullPointer { offset, empty }) => Some((found.size, offset, empty)),
                _ => None,
            };
            assert_eq!(null, want, "{item}");
            assert_eq!(found.never_null, None, "{item}");
        }
        use Scalar::{Int, NullablePointer, Pointer};
        for (item, want) in [
            ("enum E { None, Some(*i32) }", ValueKind::Scalar(NullablePointer)),
            ("enum E { None, Some(str) }", Pair(NullablePointer, Int(64), 8)),
            ("enum E { None, Some(*i32, *i32) }", Pair(NullablePointer, Pointer, 8)),
            ("enum E { None, Some(Maybe, *i32) }", Pair(NullablePointer, NullablePointer, 8)),
            ("struct E { p: *i32, maybe: Maybe }", Pair(Pointer, NullablePointer, 8)),
            ("enum E { None, Some(S) }", Memory),
        ] {
            assert_eq!(layout(&format!("{items} {item}"), "E").value, want, "{item}");
        }
        assert_eq!(layout(items, "S").never_null, Some(8));
        assert_eq!(layout(items, "One").never_null, Some(0));
    }
}
