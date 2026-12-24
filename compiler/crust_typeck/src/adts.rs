//! Finds the types of the fields of every struct and enum, and those that contain themselves.

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_hir::{self as hir, Program};
use crust_resolve::AdtId;
use crust_source::{IdVec, Interner, Span};
use rustc_hash::FxHashSet;

use crate::constants::Lengths;
use crate::types::{Adt, Field, Type, TypeId, TypeStore, Types, Variant, written_type};

/// Adds the structs and enums of a program to its types. The types of their fields are errors until `define` is
/// called for each of them.
pub(crate) fn declare(program: &Program, types: &mut Types) {
    for (id, adt) in program.adts.iter_enumerated() {
        types.intern(Type::Adt(id));
        let variants = adt.variants.iter().map(|variant| {
            let field = |field: &hir::Field| Field { name: field.name, ty: TypeId::ERROR };
            Variant {
                name: variant.name,
                shape: variant.shape,
                fields: variant.fields.iter().map(field).collect(),
            }
        });
        types.adts.push(Adt {
            kind: adt.kind,
            is_alias: adt.is_alias,
            name: adt.name,
            variants: variants.collect(),
        });
    }
}

/// Finds the types of the fields of a struct or an enum. The lengths in them must be known.
pub(crate) fn define(program: &Program, lengths: &Lengths, id: AdtId, types: &mut Types) {
    for (index, variant) in program.adts[id].variants.iter().enumerate() {
        for (field, written) in variant.fields.iter().enumerate() {
            let ty = written_type(program, lengths, written.ty, types);
            types.adts[id].variants[index].fields[field].ty = ty;
        }
    }
}

/// Reports the structs and enums that contain themselves.
///
/// Returns all of them in an order in which each one comes after those inside it.
pub(crate) fn sorted(
    program: &Program,
    types: &Types,
    names: &Interner,
    out: &mut Diagnostics,
) -> Vec<AdtId> {
    let insides = program.adts.iter_enumerated().map(|(id, _)| types_inside(program, types, id)).collect();
    sort(&insides, |outer, inner, field| out.push(contains_itself(types, names, outer, inner, field)))
}

/// A struct or enum that is inside another one, and the type of the field it is in.
type Inside = (AdtId, Span);

/// Those that one holds directly, also as a part of a tuple or an array. Each is listed once.
fn types_inside(program: &Program, types: &Types, id: AdtId) -> Vec<Inside> {
    let (mut seen, mut found) = (FxHashSet::default(), Vec::new());
    for (variant, written) in types.adt(id).variants.iter().zip(&program.adts[id].variants) {
        for (field, written) in variant.fields.iter().zip(&written.fields) {
            let mut todo = vec![field.ty];
            while let Some(ty) = todo.pop() {
                match types.get(ty) {
                    Type::Adt(inner) if seen.insert(inner) => {
                        found.push((inner, program.type_span(written.ty)));
                    }
                    Type::Tuple(parts) => todo.extend(types.list(parts).iter().rev()),
                    Type::Array { of, .. } => todo.push(of),
                    _ => {}
                }
            }
        }
    }
    found
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    New,
    /// What is inside it is being looked at.
    Open,
    Done,
}

/// Sorts structs and enums so that each comes after those inside it. Calls `report` with the outer one, the inner
/// one and the field wherever that is impossible, because the outer one is already inside the inner one.
///
/// This is a depth-first search with its own stack, since they can be nested as deep as a file is long.
fn sort(insides: &IdVec<AdtId, Vec<Inside>>, mut report: impl FnMut(AdtId, AdtId, Span)) -> Vec<AdtId> {
    let mut states: IdVec<AdtId, State> = insides.iter().map(|_| State::New).collect();
    let mut order = Vec::with_capacity(insides.len());
    for (first, _) in insides.iter_enumerated() {
        if states[first] != State::New {
            continue;
        }
        states[first] = State::Open;
        // The ones that are open, each with how many of those inside it have been looked at.
        let mut open = vec![(first, 0)];
        while let Some((outer, next)) = open.last_mut() {
            let outer = *outer;
            let Some(&(inner, field)) = insides[outer].get(*next) else {
                states[outer] = State::Done;
                order.push(outer);
                open.pop();
                continue;
            };
            *next += 1;
            match states[inner] {
                State::New => {
                    states[inner] = State::Open;
                    open.push((inner, 0));
                }
                State::Open => report(outer, inner, field),
                State::Done => {}
            }
        }
    }
    order
}

fn contains_itself(types: &Types, names: &Interner, outer: AdtId, inner: AdtId, field: Span) -> Diagnostic {
    let (outer_name, name) = (types.adt(outer).name, types.adt(inner).name);
    let (kind, shown) = (types.adt(inner).kind.name(), names.get(name.name));
    let message = format!("the {kind} `{shown}` contains itself, so it would never end");
    let mut error =
        Diagnostic::error(Code::E0312, field, message).label(format!("another `{shown}` is in here"));
    error = error.also(name.span, format!("`{shown}` starts here"));
    if outer != inner {
        error =
            error.also(outer_name.span, format!("`{}` is a part of `{shown}`", names.get(outer_name.name)));
    }
    error.help(format!("a pointer always has the same size: write `*{shown}`"))
}
