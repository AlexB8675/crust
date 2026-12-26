//! Checks the rules that the result of type checking follows, to catch mistakes in the compiler itself.

use crust_hir::{Body, ExprId, ExprKind, PatternKind, Program};
use crust_source::Id;

use crate::check::{BodyTypes, Typed};
use crate::members::Member;
use crate::types::{Type, TypeId, Types};

/// Checks the result for a program without errors, and describes the first broken rule it finds.
pub fn verify(program: &Program, typed: &Typed) -> Result<(), String> {
    let value_types = ValueTypes::new(&typed.types);
    for (id, ty) in typed.types.definitions() {
        let mut fields = typed.types.adt(id).variants.iter().flat_map(|variant| &variant.fields);
        if !fields.all(|field| value_types.contains(field.ty)) {
            return Err(format!("a field of {} has no type, but there is no error", typed.types.name(ty)));
        }
    }
    for (what, globals) in [("constant", typed.consts.iter()), ("global variable", typed.statics.iter())] {
        for (index, global) in globals.enumerate() {
            if !value_types.contains(global.ty)
                || !value_types.contains(global.pointer)
                || global.value.is_none()
            {
                return Err(format!("{what} {index} has no type or no value, but there is no error"));
            }
        }
    }
    for (id, signature) in typed.signatures.iter_enumerated() {
        if !signature.params.iter().chain([&signature.ret]).all(|ty| value_types.contains(*ty)) {
            return Err(format!("the signature of function {} has an unknown type", id.index()));
        }
    }
    for (id, function) in program.fns.iter_enumerated() {
        if let (Some(body), Some(types)) = (&function.body, &typed.bodies[id]) {
            verify_body(&value_types, body, types)
                .map_err(|problem| format!("function {}: {problem}", id.index()))?;
        }
    }
    Ok(())
}

/// For each type, whether values can have it: there is no error and no variable in it, and it has no part that never
/// arrives.
struct ValueTypes(Vec<bool>);

impl ValueTypes {
    fn new(types: &Types) -> Self {
        let mut found = Self(Vec::new());
        for ty in types.all() {
            // The parts of a type come before it.
            let has_values = match ty {
                Type::Error | Type::Variable(_) | Type::Never => false,
                Type::Pointer { to: part, .. }
                | Type::Slice { of: part, .. }
                | Type::Array { of: part, .. } => found.contains(part),
                Type::Tuple(parts) => types.list(parts).iter().all(|part| found.contains(*part)),
                _ => true,
            };
            found.0.push(has_values);
        }
        found
    }

    fn contains(&self, ty: TypeId) -> bool {
        self.0[ty.index()]
    }
}

fn verify_body(value_types: &ValueTypes, body: &Body, types: &BodyTypes) -> Result<(), String> {
    if let Some((id, _)) = types.locals.iter_enumerated().find(|(_, ty)| !value_types.contains(**ty)) {
        return Err(format!("variable {} has no type, but there is no error", id.index()));
    }
    // Functions can only be called, so their names have no type.
    let is_function = |id: ExprId| match body.exprs[id].kind {
        ExprKind::Fn(_) => true,
        ExprKind::TypeMember { .. } => matches!(types.members.get(&id), Some(Member::Function(_))),
        _ => false,
    };
    let is_known = |ty: TypeId| ty == TypeId::NEVER || value_types.contains(ty);
    for (id, expr) in body.exprs.iter_enumerated().filter(|(id, _)| !is_function(*id)) {
        let address = types.adjustment(id).address;
        let more = [types.array_pointers.get(&id).copied(), types.for_values.get(&id).copied(), address];
        if !more.into_iter().flatten().all(|ty| value_types.contains(ty)) || !is_known(types.exprs[id]) {
            return Err(format!("expression {} has no type, but there is no error", id.index()));
        }
        let patterns = match &expr.kind {
            ExprKind::Match { arms, .. } => Some(arms.len()),
            ExprKind::Let { pattern, .. } | ExprKind::For { pattern, .. }
                if !matches!(pattern.kind, PatternKind::Bind(_)) =>
            {
                Some(1)
            }
            _ => None,
        };
        if types.patterns.get(&id).map(Vec::len) != patterns {
            return Err(format!(
                "the patterns of expression {} are wrong, but there is no error",
                id.index()
            ));
        }
        if let ExprKind::Call { callee, .. } = expr.kind
            && !is_function(callee)
        {
            return Err(format!("expression {} calls something that isn't a function", id.index()));
        }
    }
    Ok(())
}
