//! How Visual Studio shows the values of a program.
//!
//! These rules are stored in the `.pdb`, so nobody has to install them. The format is described at
//! <https://learn.microsoft.com/visualstudio/debugger/create-custom-views-of-native-objects>.

use crust_hir::{AdtKind, Shape};
use crust_resolve::AdtId;
use crust_typeck::{Tag, Type, TypeId, Variant};

use crate::Input;
use crate::type_names::{field_name, is_plain, part_name, tag_name, type_name, variant_name};

/// How many fields of a variant are shown in one line.
const MOST_FIELDS: usize = 4;

/// How deep inside of an enum the pointer can be that tells its variants apart. If each of many structs has the last one
/// inside, the rules would grow with the square of the source.
const MOST_STEPS: usize = 50;

const START: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<AutoVisualizer xmlns="http://schemas.microsoft.com/vstudio/debugger/natvis/2010">
  <Type Name="str">
    <DisplayString>{(const char*)data,[len]s8}</DisplayString>
    <StringView>(const char*)data,[len]s8</StringView>
  </Type>
  <Type Name="slice&lt;*&gt;">
    <AlternativeType Name="const_slice&lt;*&gt;" />
    <DisplayString>{len} elements</DisplayString>
    <Expand>
      <ArrayItems>
        <Size>len</Size>
        <ValuePointer>data</ValuePointer>
      </ArrayItems>
    </Expand>
  </Type>
"#;

/// The text of a `.natvis` file, with rules for texts, slices and all enums of the program.
pub fn visualizers(input: &Input) -> String {
    let mut out = String::from(START);
    for (id, ty) in input.types.definitions() {
        let adt = input.types.adt(id);
        // Debuggers know the others.
        if adt.kind == AdtKind::Enum && !is_plain(adt) {
            write_enum(input, id, ty, &mut out);
        }
    }
    out + "</AutoVisualizer>\n"
}

fn write_enum(input: &Input, id: AdtId, ty: TypeId, out: &mut String) {
    let adt = input.types.adt(id);
    let what = match input.layouts.of(ty).tag {
        None => String::new(),
        Some(Tag::Number(_)) => format!("(int){}", tag_name(input, adt)),
        Some(Tag::NullPointer { offset, empty }) => {
            // Without rules, the debugger shows the enum as a struct.
            let Some(pointer) = pointer(input, ty, usize::from(empty == 0), offset) else { return };
            pointer
        }
    };
    *out += &format!("  <Type Name=\"{}\">\n", escaped(&type_name(input, ty)));
    let mut contents = String::new();
    for (index, variant) in adt.variants.iter().enumerate() {
        let condition = match input.layouts.of(ty).tag {
            None => String::new(),
            Some(Tag::Number(_)) => format!(" Condition=\"{what} == {index}\""),
            Some(Tag::NullPointer { empty, .. }) => {
                let operator = if index == empty as usize { "==" } else { "!=" };
                format!(" Condition=\"{what} {operator} 0\"")
            }
        };
        let name = variant_name(input, variant);
        let shown = escaped(&display(input, variant, &name));
        *out += &format!("    <DisplayString{condition}>{shown}</DisplayString>\n");
        if !variant.fields.is_empty() {
            contents += &format!("      <ExpandedItem{condition}>{name}</ExpandedItem>\n");
        }
    }
    *out += &format!("    <Expand>\n{contents}    </Expand>\n  </Type>\n");
}

/// A variant as it is written in the source. The debugger puts the values of the expressions in braces there, which
/// start at `part`, the struct with the fields.
fn display(input: &Input, variant: &Variant, part: &str) -> String {
    let name = input.names.get(variant.name.name);
    let named = matches!(variant.shape, Shape::Named);
    let mut fields: Vec<_> = (0..variant.fields.len().min(MOST_FIELDS))
        .map(|index| {
            let label = variant.fields[index].name.filter(|_| named);
            let label = label.map(|name| format!("{}: ", input.names.get(name.name)));
            format!("{}{{{part}.{}}}", label.unwrap_or_default(), field_name(input, variant, index))
        })
        .collect();
    if variant.fields.len() > MOST_FIELDS {
        fields.push("...".into());
    }
    match fields.join(", ") {
        fields if fields.is_empty() => name.into(),
        fields if named => format!("{name} {{{{ {fields} }}}}"),
        fields => format!("{name}({fields})"),
    }
}

/// The expression for the pointer in a variant that lies this many bytes after the start of the value, if it isn't too
/// deep inside.
fn pointer(input: &Input, ty: TypeId, variant: usize, offset: u64) -> Option<String> {
    let (mut out, mut ty, mut variant, mut offset) = (String::new(), ty, variant, offset);
    for _ in 0..MOST_STEPS {
        let part = |ty| part_at(input, ty, variant, offset);
        (ty, offset) = match input.types.get(ty) {
            Type::Str | Type::Slice { .. } => return Some(out + ".data"),
            Type::Array { of, .. } => {
                let size = input.layouts.of(of).size;
                out += &format!("[{}]", offset / size);
                (of, offset % size)
            }
            Type::Tuple(_) => {
                let (index, ty, offset) = part(ty);
                out += &format!(".{}", part_name(index));
                (ty, offset)
            }
            Type::Adt(adt) => {
                let (index, ty, offset) = part(ty);
                let (adt, own) = (input.types.adt(adt), &input.types.adt(adt).variants[variant]);
                if adt.kind == AdtKind::Enum {
                    out += if out.is_empty() { "" } else { "." };
                    out += &variant_name(input, own);
                }
                out += &format!(".{}", field_name(input, own, index));
                (ty, offset)
            }
            _ => return Some(out),
        };
        // Another enum on the way has only one variant. If it had two, its pointer could be null.
        variant = 0;
    }
    None
}

/// The part of a struct, a tuple or a variant that has the byte at `offset`: its number, its type, and where the byte
/// is in it.
fn part_at(input: &Input, ty: TypeId, variant: usize, offset: u64) -> (usize, TypeId, u64) {
    let types: Vec<TypeId> = match input.types.get(ty) {
        Type::Tuple(parts) => input.types.list(parts).into(),
        Type::Adt(adt) => {
            input.types.adt(adt).variants[variant].fields.iter().map(|field| field.ty).collect()
        }
        _ => unreachable!("it has no parts"),
    };
    let starts = &input.layouts.of(ty).variants[variant];
    let mut parts = types.into_iter().zip(starts).enumerate();
    let found = parts.find_map(|(index, (ty, start))| {
        let inside = offset.checked_sub(*start).filter(|inside| *inside < input.layouts.of(ty).size)?;
        Some((index, ty, inside))
    });
    found.expect("the byte is in one of the parts")
}

/// Text for XML.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
