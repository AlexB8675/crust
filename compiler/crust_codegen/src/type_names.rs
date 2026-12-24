//! What types and their parts are called in a debugger.
//!
//! The names look like those of C++, because debuggers take expressions such as `list.data[2]` apart as C++ does.

use crust_hir::Shape;
use crust_typeck::{Adt, Type, TypeId, Variant};

use crate::Input;

/// Types with longer names have a number instead. A tuple of two tuples and so on can have a name that is longer than
/// any computer can hold.
const LONGEST_NAME: usize = 400;

/// Words that can be names in Crust, but have a meaning in C++. Visual Studio can't read expressions and types with such
/// a name, and then ignores all display rules of the type. So they get a `_` at the end.
const WORDS_OF_CPP: &[&str] = &[
    "alignas",
    "alignof",
    "and",
    "and_eq",
    "asm",
    "auto",
    "bitand",
    "bitor",
    "case",
    "catch",
    "char8_t",
    "char16_t",
    "char32_t",
    "class",
    "co_await",
    "co_return",
    "co_yield",
    "compl",
    "concept",
    "const_cast",
    "consteval",
    "constexpr",
    "constinit",
    "decltype",
    "default",
    "delete",
    "do",
    "double",
    "dynamic_cast",
    "explicit",
    "export",
    "float",
    "for",
    "friend",
    "goto",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "not",
    "not_eq",
    "nullptr",
    "operator",
    "or",
    "or_eq",
    "private",
    "protected",
    "public",
    "register",
    "reinterpret_cast",
    "requires",
    "short",
    "signed",
    "sizeof",
    "static_assert",
    "static_cast",
    "switch",
    "template",
    "this",
    "thread_local",
    "throw",
    "try",
    "typedef",
    "typeid",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "wchar_t",
    "xor",
    "xor_eq",
];

/// The name of a type. If it is too long, it only has the start, and the number of the type.
pub fn type_name(input: &Input, ty: TypeId) -> String {
    let mut name = String::new();
    write_name(input, ty, &mut name);
    if name.len() <= LONGEST_NAME {
        return name;
    }
    // Visual Studio can read it if it looks like `tuple<5>`.
    let start = name.split('<').next().unwrap_or_default().rsplit("::").next().unwrap_or_default();
    format!("{}<{}>", &start[..start.floor_char_boundary(100)], crust_source::Id::index(ty))
}

fn write_name(input: &Input, ty: TypeId, out: &mut String) {
    // The caller replaces this one.
    if out.len() > LONGEST_NAME {
        return;
    }
    let types = input.types;
    match types.get(ty) {
        Type::Pointer { to, mutable } => {
            *out += if mutable { "" } else { "const " };
            write_name(input, to, out);
            *out += "*";
        }
        Type::Slice { of, mutable } => {
            *out += if mutable { "slice<" } else { "const_slice<" };
            write_name(input, of, out);
            *out += ">";
        }
        Type::Array { of, len } => {
            write_name(input, of, out);
            *out += &format!("[{len}]");
        }
        Type::Tuple(parts) => {
            *out += "tuple<";
            for (index, part) in types.list(parts).iter().enumerate() {
                *out += if index > 0 { ", " } else { "" };
                write_name(input, *part, out);
            }
            *out += ">";
        }
        Type::Adt(adt) => {
            let path: Vec<_> = types.adt(adt).path.split("::").map(readable).collect();
            *out += &path.join("::");
        }
        // No struct can have this name.
        Type::Unit => *out += "tuple<>",
        // The others are called the same as in the source.
        _ => *out += &types.name(ty),
    }
}

/// The name of a field. Debuggers can't read `value.0`.
pub fn field_name(input: &Input, variant: &Variant, index: usize) -> String {
    variant.fields[index].name.map_or_else(|| part_name(index), |name| readable(input.names.get(name.name)))
}

/// The name of the struct with the fields of a variant.
pub fn variant_name(input: &Input, variant: &Variant) -> String {
    readable(input.names.get(variant.name.name))
}

/// A name in Crust as debuggers can read it. Two names never become the same.
fn readable(name: &str) -> String {
    let is_word = WORDS_OF_CPP.contains(&name.trim_end_matches('_'));
    name.to_string() + if is_word { "_" } else { "" }
}

/// The name of a part of a tuple.
pub fn part_name(index: usize) -> String {
    format!("_{index}")
}

/// The name of the number that says which variant an enum is. No variant has the same one.
pub fn tag_name(input: &Input, adt: &Adt) -> String {
    let mut name = String::from("tag");
    while adt.variants.iter().any(|variant| input.names.get(variant.name.name) == name) {
        name.push('_');
    }
    name
}

/// Whether an enum is only a number in a debugger, since no variant has fields.
pub fn is_plain(adt: &Adt) -> bool {
    adt.variants.iter().all(|variant| matches!(variant.shape, Shape::Unit))
}
