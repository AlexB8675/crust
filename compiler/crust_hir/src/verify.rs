//! Checks the rules every HIR program follows, to catch mistakes in the compiler itself.

use crust_resolve::AdtId;
use crust_source::Id;

use crate::hir::*;

/// Checks a program, and describes the first broken rule it finds.
pub fn verify(program: &Program) -> Result<(), String> {
    for (id, ty) in program.types.iter_enumerated() {
        let parts = match &ty.kind {
            TypeRefKind::Tuple(parts) if parts.is_empty() => {
                return Err(format!("type {} is a tuple without values", id.index()));
            }
            TypeRefKind::Pointer { to: part, .. }
            | TypeRefKind::Slice { of: part, .. }
            | TypeRefKind::Array { of: part, .. } => std::slice::from_ref(part),
            TypeRefKind::Tuple(parts) => parts,
            TypeRefKind::Adt(adt) => {
                adt_exists(program, *adt)?;
                &[]
            }
            _ => &[],
        };
        if let Some(part) = parts.iter().find(|part| **part >= id) {
            let (id, part) = (id.index(), part.index());
            return Err(format!("type {id} comes before type {part}, which is a part of it"));
        }
    }
    if let Some((id, _)) = program.adts.iter_enumerated().find(|(_, adt)| adt.variants.is_empty()) {
        return Err(format!("struct {} has no variant", id.index()));
    }
    let variants = program.adts.iter().flat_map(|adt| &adt.variants);
    for field in variants.flat_map(|variant| &variant.fields) {
        type_exists(program, field.ty)?;
    }
    for (id, function) in program.fns.iter_enumerated() {
        let in_function = |problem| format!("function {}: {problem}", id.index());
        if let Some(owner) = function.owner {
            adt_exists(program, owner).map_err(in_function)?;
        }
        if function.has_receiver && function.params.is_empty() {
            return Err(in_function("has no parameter for `self`".into()));
        }
        let params = function.params.iter().map(|(_, ty)| ty);
        let locals =
            function.body.iter().flat_map(|body| body.locals.iter().filter_map(|local| local.ty.as_ref()));
        for ty in params.chain(&function.ret).chain(locals) {
            type_exists(program, *ty).map_err(in_function)?;
        }
        let Some(body) = &function.body else { continue };
        let mut verifier = Verifier { program, body, has_parent: vec![false; body.exprs.len()] };
        verifier.body().map_err(in_function)?;
    }
    Ok(())
}

fn type_exists(program: &Program, ty: TypeRefId) -> Result<(), String> {
    match ty.index() < program.types.len() {
        true => Ok(()),
        false => Err(format!("uses type {}, which doesn't exist", ty.index())),
    }
}

fn adt_exists(program: &Program, adt: AdtId) -> Result<(), String> {
    match adt.index() < program.adts.len() {
        true => Ok(()),
        false => Err(format!("uses struct {}, which doesn't exist", adt.index())),
    }
}

struct Verifier<'a> {
    program: &'a Program,
    body: &'a Body,
    has_parent: Vec<bool>,
}

impl Verifier<'_> {
    fn body(&mut self) -> Result<(), String> {
        self.expr(self.body.root, false)?;
        match self.has_parent.iter().position(|has_parent| !has_parent) {
            Some(orphan) => Err(format!("expression {orphan} has no parent")),
            None => Ok(()),
        }
    }

    fn expr(&mut self, id: ExprId, in_loop: bool) -> Result<(), String> {
        let index = id.index();
        let Some(has_parent) = self.has_parent.get_mut(index) else {
            return Err(format!("expression {index} doesn't exist"));
        };
        if std::mem::replace(has_parent, true) {
            return Err(format!("expression {index} has two parents"));
        }
        let kind = &self.body.exprs[id].kind;
        self.kind(kind, in_loop).map_err(|problem| format!("expression {index} {problem}"))?;

        let in_loop = in_loop || matches!(kind, ExprKind::Loop { .. });
        let mut result = Ok(());
        kind.for_each_child(|child| {
            if result.is_ok() {
                result = self.expr(child, in_loop);
            }
        });
        result
    }

    fn construct(&self, adt: AdtId, variant: u32, fields: &[(u32, ExprId)]) -> Result<(), String> {
        adt_exists(self.program, adt)?;
        let Some(variant) = self.program.adts[adt].variants.get(variant as usize) else {
            return Err(format!("makes variant {variant}, which doesn't exist"));
        };
        let mut indexes: Vec<_> = fields.iter().map(|(index, _)| *index as usize).collect();
        indexes.sort_unstable();
        match indexes.into_iter().eq(0..variant.fields.len()) {
            true => Ok(()),
            false => Err("doesn't have every field once".into()),
        }
    }

    /// Checks everything about an expression except the ones inside it.
    fn kind(&self, kind: &ExprKind, in_loop: bool) -> Result<(), String> {
        match kind {
            ExprKind::Local(local) | ExprKind::Let { local, .. }
                if local.index() >= self.body.locals.len() =>
            {
                Err(format!("uses _{}, which doesn't exist", local.index()))
            }
            ExprKind::Cast { ty, .. } | ExprKind::TypeMember { ty, .. } => type_exists(self.program, *ty),
            ExprKind::Construct { adt, variant, fields } => self.construct(*adt, *variant, fields),
            ExprKind::Fn(id) if id.index() >= self.program.fns.len() => {
                Err(format!("uses function {}, which doesn't exist", id.index()))
            }
            ExprKind::Break | ExprKind::Continue if !in_loop => {
                Err("leaves or repeats a loop outside a loop".into())
            }
            ExprKind::Assign { place, .. } | ExprKind::AssignOp { place, .. }
                if place.index() < self.body.exprs.len() && !self.body.exprs[*place].kind.is_place() =>
            {
                Err("assigns to something that can't be assigned to".into())
            }
            _ => Ok(()),
        }
    }
}
