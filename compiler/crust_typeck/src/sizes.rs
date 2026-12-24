//! Reports types that are too large.

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_hir::{Body, ExprKind, PatternKind, Program};
use crust_source::{Interner, Span};
use rustc_hash::FxHashSet;

use crate::check::{BodyTypes, Typed};
use crate::constants::CheckedBody;
use crate::layout::MAX_SIZE;
use crate::types::{Type, TypeId};

/// Reports every type that is too large, once each, where it is first used. A type that is only too large
/// because of another one inside it isn't reported.
///
/// `values` are those of constants and global variables, and the lengths of arrays.
pub(crate) fn check_sizes(
    program: &Program,
    typed: &Typed,
    values: &[CheckedBody],
    names: &Interner,
    out: &mut Diagnostics,
) {
    // This is the case for nearly every program, and needs no walk through all of it.
    if !typed.layouts.any_too_large() {
        return;
    }
    let mut checker = Checker { typed, names, out, seen: FxHashSet::default() };
    for (id, adt) in program.adts.iter_enumerated() {
        let written = adt.variants.iter().flat_map(|variant| &variant.fields);
        let fields = typed.types.adt(id).variants.iter().flat_map(|variant| &variant.fields);
        let mut is_field_too_large = false;
        for (field, written) in fields.zip(written) {
            checker.find(field.ty, program.type_span(written.ty));
            is_field_too_large |= typed.layouts.is_too_large(field.ty);
        }
        let whole = typed.types.adt_type(id);
        if typed.layouts.is_too_large(whole) && !is_field_too_large {
            checker.report(whole, adt.name.span);
        }
    }
    let consts = program.consts.iter().zip(typed.consts.iter());
    for (global, known) in consts.chain(program.statics.iter().zip(typed.statics.iter())) {
        checker.find(known.ty, program.type_span(global.ty));
    }
    for (body, types) in values {
        checker.exprs(body, types);
    }
    for (id, function) in program.fns.iter_enumerated() {
        let signature = &typed.signatures[id];
        for (ty, (_, written)) in signature.params.iter().zip(&function.params) {
            checker.find(*ty, program.type_span(*written));
        }
        if let Some(written) = function.ret {
            checker.find(signature.ret, program.type_span(written));
        }
        let Some((body, types)) = function.body.as_ref().zip(typed.bodies[id].as_ref()) else { continue };
        for expr in body.exprs.iter() {
            if let ExprKind::Let { pattern, ty: Some(ty), .. } = &expr.kind
                && let PatternKind::Bind(local) = pattern.kind
            {
                checker.find(types.locals[local], program.type_span(*ty));
            }
        }
        for (id, local) in body.locals.iter_enumerated() {
            checker.find(types.locals[id], local.name.span);
        }
        checker.exprs(body, types);
    }
}

struct Checker<'a> {
    typed: &'a Typed,
    names: &'a Interner,
    out: &'a mut Diagnostics,
    /// Each type is looked at once.
    seen: FxHashSet<TypeId>,
}

impl Checker<'_> {
    fn exprs(&mut self, body: &Body, types: &BodyTypes) {
        for (id, expr) in body.exprs.iter_enumerated() {
            self.find(types.exprs[id], expr.span);
            if let Some(pointer) = types.array_pointers.get(&id) {
                self.find(*pointer, expr.span);
            }
        }
    }

    /// Finds a type that is too large in the one used here, also behind a pointer. Structs are reported where
    /// they are defined.
    fn find(&mut self, ty: TypeId, at: Span) {
        if !self.seen.insert(ty) {
            return;
        }
        let Typed { types, layouts, .. } = self.typed;
        let only;
        let parts = match types.get(ty) {
            Type::Tuple(parts) => types.list(parts),
            Type::Array { of: part, .. } | Type::Pointer { to: part, .. } | Type::Slice { of: part, .. } => {
                only = [part];
                &only
            }
            _ => return,
        };
        parts.iter().for_each(|part| self.find(*part, at));
        if layouts.is_too_large(ty) && !parts.iter().any(|part| layouts.is_too_large(*part)) {
            self.report(ty, at);
        }
    }

    fn report(&mut self, ty: TypeId, at: Span) {
        let message = format!("`{}` is too large", self.typed.types.name(ty, self.names));
        let label = format!("a type can have at most {MAX_SIZE} bytes");
        self.out.push(Diagnostic::error(Code::E0312, at, message).label(label));
    }
}
