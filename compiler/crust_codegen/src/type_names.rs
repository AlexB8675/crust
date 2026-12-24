//! What types and their parts are called in a debugger.
//!
//! The names look like those of C++, because debuggers take expressions such as `list.data[2]` apart as C++ does.

use crust_hir::Shape;
use crust_typeck::{Adt, Type, TypeId, Variant};

use crate::Input;

/// Types with longer names have a number instead. A tuple of two tuples and so on can have a name that is longer than
/// any computer can hold.
const LONGEST_NAME: usize = 400;

/// The name of a type.
pub fn type_name(input: &Input, ty: TypeId) -> String {
    let mut name = String::new();
    write_name(input, ty, &mut name);
    if name.len() <= LONGEST_NAME {
        return name;
    }
    let start = name.find('<').filter(|start| *start < LONGEST_NAME).unwrap_or(0);
    format!("{}<type {}>", &name[..start], crust_source::Id::index(ty))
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
        Type::Adt(adt) => *out += &types.adt(adt).path,
        Type::Unit => *out += "unit",
        // The others are called the same as in the source.
        _ => *out += &types.name(ty),
    }
}

/// The name of a field. Debuggers can't read `value.0`.
pub fn field_name(input: &Input, variant: &Variant, index: usize) -> String {
    match variant.fields[index].name {
        Some(name) => input.names.get(name.name).into(),
        None => part_name(index),
    }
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
