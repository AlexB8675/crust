//! Checks the rules every HIR program follows, to catch mistakes in the compiler itself.

use crust_resolve::AdtId;
use crust_source::Id;
use rustc_hash::FxHashSet;

use crate::hir::*;

/// Checks a program, and describes the first broken rule it finds.
pub fn verify(program: &Program) -> Result<(), String> {
    for (id, ty) in program.types.iter_enumerated() {
        let parts = match &ty.kind {
            TypeRefKind::Tuple(parts) if parts.is_empty() => {
                return Err(format!("type {} is a tuple without values", id.index()));
            }
            TypeRefKind::Array { of, len } => {
                length_exists(program, *len)?;
                std::slice::from_ref(of)
            }
            TypeRefKind::Pointer { to: part, .. } | TypeRefKind::Slice { of: part, .. } => {
                std::slice::from_ref(part)
            }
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
    let is_broken = |adt: &Adt| adt.kind == AdtKind::Struct && adt.variants.len() != 1;
    if let Some((id, adt)) = program.adts.iter_enumerated().find(|(_, adt)| is_broken(adt)) {
        return Err(format!("struct {} has {} variants", id.index(), adt.variants.len()));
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
        let params = function.params.iter().map(|param| &param.ty);
        for ty in params.chain(&function.ret) {
            type_exists(program, *ty).map_err(in_function)?;
        }
        function.body.as_ref().map_or(Ok(()), |body| verify_body(program, body)).map_err(in_function)?;
    }
    let consts = program.consts.iter_enumerated().map(|(id, global)| ("constant", id.index(), global));
    let statics = program.statics.iter_enumerated().map(|(id, global)| ("static", id.index(), global));
    for (what, id, global) in consts.chain(statics) {
        let result = type_exists(program, global.ty).and_then(|()| verify_body(program, &global.body));
        result.map_err(|problem| format!("{what} {id}: {problem}"))?;
    }
    for (id, body) in program.lengths.iter_enumerated() {
        verify_body(program, body).map_err(|problem| format!("length {}: {problem}", id.index()))?;
    }
    Ok(())
}

fn verify_body(program: &Program, body: &Body) -> Result<(), String> {
    let has_parent = vec![false; body.exprs.len()];
    Verifier { program, body, has_parent, loops: Vec::new(), known_loops: FxHashSet::default() }.body()
}

fn length_exists(program: &Program, len: Length) -> Result<(), String> {
    match len {
        Length::Calculated(id) if id.index() >= program.lengths.len() => {
            Err(format!("uses length {}, which doesn't exist", id.index()))
        }
        _ => Ok(()),
    }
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
        false => Err(format!("uses type definition {}, which doesn't exist", adt.index())),
    }
}

struct Verifier<'a> {
    program: &'a Program,
    body: &'a Body,
    has_parent: Vec<bool>,
    /// The loops around the current expression, and whether a `break` can give them a value.
    loops: Vec<(LoopId, bool)>,
    known_loops: FxHashSet<LoopId>,
}

impl Verifier<'_> {
    fn body(&mut self) -> Result<(), String> {
        self.expr(self.body.root)?;
        match self.has_parent.iter().position(|has_parent| !has_parent) {
            Some(orphan) => Err(format!("expression {orphan} has no parent")),
            None => Ok(()),
        }
    }

    fn expr(&mut self, id: ExprId) -> Result<(), String> {
        let index = id.index();
        let Some(has_parent) = self.has_parent.get_mut(index) else {
            return Err(format!("expression {index} doesn't exist"));
        };
        if std::mem::replace(has_parent, true) {
            return Err(format!("expression {index} has two parents"));
        }
        let kind = &self.body.exprs[id].kind;
        self.kind(kind).map_err(|problem| format!("expression {index} {problem}"))?;

        let repeated = kind.as_loop();
        if let Some((id, _)) = repeated
            && !self.known_loops.insert(id)
        {
            return Err(format!("expression {index} is loop {} twice", id.index()));
        }
        let has_value = matches!(kind, ExprKind::Loop { source: LoopSource::Loop, .. });
        let loops_outside = self.loops.len();
        let mut result = Ok(());
        kind.for_each_child(|child| {
            if result.is_ok() {
                let entered = repeated.filter(|(_, body)| *body == child);
                self.loops.extend(entered.map(|(id, _)| (id, has_value)));
                result = self.expr(child);
                self.loops.truncate(loops_outside);
            }
        });
        result
    }

    /// How many fields a variant has.
    fn field_count(&self, adt: AdtId, variant: u32) -> Result<usize, String> {
        adt_exists(self.program, adt)?;
        let variants = &self.program.adts[adt].variants;
        let found = variants.get(variant as usize).map(|variant| variant.fields.len());
        found.ok_or_else(|| format!("uses variant {variant}, which doesn't exist"))
    }

    fn construct(&self, adt: AdtId, variant: u32, fields: &[(u32, ExprId)]) -> Result<(), String> {
        let mut indexes: Vec<_> = fields.iter().map(|(index, _)| *index as usize).collect();
        indexes.sort_unstable();
        match indexes.into_iter().eq(0..self.field_count(adt, variant)?) {
            true => Ok(()),
            false => Err("doesn't have every field once".into()),
        }
    }

    /// Checks a pattern and those inside it. Its literals are checked as expressions, except for their kind.
    fn pattern(&self, pattern: &Pattern) -> Result<(), String> {
        match &pattern.kind {
            PatternKind::Bind(local) => self.local(*local)?,
            PatternKind::Adt { adt, variant, fields } => {
                let count = self.field_count(*adt, *variant)?;
                let mut seen = vec![false; count];
                let mut is_new = |index: u32| {
                    seen.get_mut(index as usize).is_some_and(|seen| !std::mem::replace(seen, true))
                };
                if !fields.iter().all(|(index, _)| is_new(*index)) {
                    return Err("has a pattern for a field that doesn't exist or is there twice".into());
                }
            }
            PatternKind::Or(alternatives) if alternatives.len() < 2 => {
                return Err("has a pattern with fewer than two alternatives".into());
            }
            PatternKind::Literal(literal) => self.literal(*literal)?,
            PatternKind::Range(from, to) => {
                self.literal(*from)?;
                self.literal(*to)?;
            }
            _ => {}
        }
        pattern.parts().try_for_each(|part| self.pattern(part))
    }

    fn literal(&self, id: ExprId) -> Result<(), String> {
        use ExprKind::*;
        let kind = |id: ExprId| (id.index() < self.body.exprs.len()).then(|| &self.body.exprs[id].kind);
        let is_literal = match kind(id) {
            Some(Unary { op: UnaryOp::Neg, operand }) => {
                matches!(kind(*operand), Some(Int { .. } | Float { .. }))
            }
            found => matches!(
                found,
                Some(Int { .. } | Float { .. } | Bool(_) | Char(_) | Str(_) | Const(_) | Error) | None
            ),
        };
        match is_literal {
            true => Ok(()),
            false => Err(format!("compares with expression {}, which isn't a literal", id.index())),
        }
    }

    fn local(&self, local: LocalId) -> Result<(), String> {
        match local.index() < self.body.locals.len() {
            true => Ok(()),
            false => Err(format!("uses _{}, which doesn't exist", local.index())),
        }
    }

    /// Checks everything about an expression except the ones inside it.
    fn kind(&self, kind: &ExprKind) -> Result<(), String> {
        match kind {
            ExprKind::Local(local) => self.local(*local),
            ExprKind::Let { pattern, ty, .. } => {
                ty.iter().try_for_each(|ty| type_exists(self.program, *ty))?;
                self.pattern(pattern)
            }
            ExprKind::For { pattern, .. } => self.pattern(pattern),
            ExprKind::Match { arms, source, .. } => {
                if *source == MatchSource::IfLet && !matches!(arms.len(), 1 | 2) {
                    return Err(format!("is an `if let` with {} arms", arms.len()));
                }
                arms.iter().try_for_each(|arm| self.pattern(&arm.pattern))
            }
            ExprKind::Cast { ty, .. } | ExprKind::TypeMember { ty, .. } => type_exists(self.program, *ty),
            ExprKind::Construct { adt, variant, fields } => self.construct(*adt, *variant, fields),
            ExprKind::Repeat { len, .. } => length_exists(self.program, *len),
            ExprKind::Fn(id) if id.index() >= self.program.fns.len() => {
                Err(format!("uses function {}, which doesn't exist", id.index()))
            }
            ExprKind::Const(id) if id.index() >= self.program.consts.len() => {
                Err(format!("uses constant {}, which doesn't exist", id.index()))
            }
            ExprKind::Static(id) if id.index() >= self.program.statics.len() => {
                Err(format!("uses static {}, which doesn't exist", id.index()))
            }
            ExprKind::Break { target, .. } | ExprKind::Continue { target } => {
                let found = self.loops.iter().find(|(id, _)| id == target);
                match (found, kind) {
                    (None, _) => Err(format!("uses loop {}, which isn't around it", target.index())),
                    (Some((_, false)), ExprKind::Break { value: Some(_), .. }) => {
                        Err("gives a value to a loop without one".into())
                    }
                    _ => Ok(()),
                }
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
