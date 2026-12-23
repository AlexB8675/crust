//! Checks the rules every HIR program follows, to catch mistakes in the compiler itself.

use crust_source::Id;

use crate::hir::*;

/// Checks a program, and describes the first broken rule it finds.
pub fn verify(program: &Program) -> Result<(), String> {
    for (id, ty) in program.types.iter_enumerated() {
        if let TypeRefKind::Pointer { to, .. } = ty.kind
            && to >= id
        {
            return Err(format!(
                "type {} comes before type {}, which is a part of it",
                id.index(),
                to.index()
            ));
        }
    }
    for (id, function) in program.fns.iter_enumerated() {
        let in_function = |problem| format!("function {}: {problem}", id.index());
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

    fn can_be_assigned(&self, place: ExprId) -> bool {
        use ExprKind::*;
        matches!(self.body.exprs[place].kind, Local(_) | Deref(_) | Index { .. } | Error)
    }

    /// Checks everything about an expression except the ones inside it.
    fn kind(&self, kind: &ExprKind, in_loop: bool) -> Result<(), String> {
        match kind {
            ExprKind::Local(local) | ExprKind::Let { local, .. }
                if local.index() >= self.body.locals.len() =>
            {
                Err(format!("uses _{}, which doesn't exist", local.index()))
            }
            ExprKind::Cast { ty, .. } => type_exists(self.program, *ty),
            ExprKind::Fn(id) if id.index() >= self.program.fns.len() => {
                Err(format!("uses function {}, which doesn't exist", id.index()))
            }
            ExprKind::Break | ExprKind::Continue if !in_loop => {
                Err("leaves or repeats a loop outside a loop".into())
            }
            ExprKind::Assign { place, .. } | ExprKind::AssignOp { place, .. }
                if place.index() < self.body.exprs.len() && !self.can_be_assigned(*place) =>
            {
                Err("assigns to something that can't be assigned to".into())
            }
            _ => Ok(()),
        }
    }
}
