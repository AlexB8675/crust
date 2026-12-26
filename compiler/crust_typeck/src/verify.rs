//! Checks the rules that the result of type checking follows, to catch mistakes in the compiler itself.

use crust_hir::{Body, ExprId, ExprKind, Program};
use crust_source::Id;

use crate::check::{BodyTypes, Typed};
use crate::members::Member;
use crate::types::{Type, TypeId};

/// Checks the result for a program without errors, and describes the first broken rule it finds.
pub fn verify(program: &Program, typed: &Typed) -> Result<(), String> {
    for (id, function) in program.fns.iter_enumerated() {
        if let (Some(body), Some(types)) = (&function.body, &typed.bodies[id]) {
            verify_body(typed, body, types)
                .map_err(|problem| format!("function {}: {problem}", id.index()))?;
        }
    }
    Ok(())
}

fn verify_body(typed: &Typed, body: &Body, types: &BodyTypes) -> Result<(), String> {
    let is_known = |ty: TypeId| match typed.types.get(ty) {
        Type::Error | Type::Variable(_) => false,
        Type::Pointer { to: part, .. } | Type::Slice { of: part, .. } | Type::Array { of: part, .. } => {
            part != TypeId::ERROR
        }
        Type::Tuple(parts) => !typed.types.list(parts).contains(&TypeId::ERROR),
        _ => true,
    };
    if let Some((id, _)) = types.locals.iter_enumerated().find(|(_, ty)| !is_known(**ty)) {
        return Err(format!("variable {} has no type, but there is no error", id.index()));
    }
    // Functions can only be called, so their names have no type.
    let is_function = |id: ExprId| match body.exprs[id].kind {
        ExprKind::Fn(_) => true,
        ExprKind::TypeMember { .. } => matches!(types.members.get(&id), Some(Member::Function(_))),
        _ => false,
    };
    for (id, expr) in body.exprs.iter_enumerated().filter(|(id, _)| !is_function(*id)) {
        let more = [types.array_pointers.get(&id), types.for_values.get(&id)];
        if !more.into_iter().flatten().chain([&types.exprs[id]]).all(|ty| is_known(*ty)) {
            return Err(format!("expression {} has no type, but there is no error", id.index()));
        }
        if let ExprKind::Call { callee, .. } = expr.kind
            && !is_function(callee)
        {
            return Err(format!("expression {} calls something that isn't a function", id.index()));
        }
    }
    Ok(())
}
