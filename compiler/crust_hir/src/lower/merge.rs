//! Joins functions and constants that were lowered on their own.
//!
//! Each of them numbers its types and lengths as if it were the only one. The numbers of those in structs and enums,
//! which all of them share, come first and stay the same.

use crust_resolve::ModuleId;
use crust_source::Id;
use crust_syntax::ast::Expr;

use super::types::Adts;
use crate::hir::*;

/// A function or a constant, with everything in it that the program keeps in one place.
pub(super) struct Lowered<'p, T> {
    pub item: T,
    pub refs: Vec<TypeRef>,
    pub lengths: Vec<(ModuleId, &'p Expr)>,
}

pub(super) struct Merger<'a, 'p> {
    pub adts: &'a Adts<'p>,
    /// The types of all functions and constants so far, without those in structs and enums.
    pub refs: Vec<TypeRef>,
    /// The lengths of arrays that have to be calculated, with the modules that they are in.
    pub lengths: Vec<(ModuleId, &'p Expr)>,
}

impl<'p> Merger<'_, 'p> {
    /// Takes in the types and lengths of an item. The result says how the numbers in the item have to change.
    pub fn take_in<T>(&mut self, lowered: Lowered<'p, T>) -> (T, Shift) {
        let shift = Shift {
            first_type: self.adts.refs.len(),
            types: self.refs.len(),
            first_length: self.adts.lengths.len(),
            lengths: self.lengths.len() - self.adts.lengths.len(),
        };
        self.lengths.extend(lowered.lengths);
        self.refs.extend(lowered.refs.into_iter().map(|mut ty| {
            shift.type_ref(&mut ty);
            ty
        }));
        (lowered.item, shift)
    }
}

/// How the numbers of types and lengths change. Those before the first ones stay the same.
pub(super) struct Shift {
    first_type: usize,
    types: usize,
    first_length: usize,
    lengths: usize,
}

impl Shift {
    fn ty(&self, id: &mut TypeRefId) {
        if id.index() >= self.first_type {
            *id = TypeRefId::from_index(id.index() + self.types);
        }
    }

    fn length(&self, length: &mut Length) {
        if let Length::Calculated(id) = length
            && id.index() >= self.first_length
        {
            *id = LengthId::from_index(id.index() + self.lengths);
        }
    }

    fn type_ref(&self, ty: &mut TypeRef) {
        match &mut ty.kind {
            TypeRefKind::Tuple(parts) => parts.iter_mut().for_each(|part| self.ty(part)),
            TypeRefKind::Pointer { to: part, .. } | TypeRefKind::Slice { of: part, .. } => self.ty(part),
            TypeRefKind::Array { of, len } => {
                self.ty(of);
                self.length(len);
            }
            TypeRefKind::Unit | TypeRefKind::Primitive(_) | TypeRefKind::Adt(_) | TypeRefKind::Error => {}
        }
    }

    pub fn body(&self, body: &mut Body) {
        for expr in body.exprs.iter_mut() {
            match &mut expr.kind {
                ExprKind::TypeMember { ty, .. } | ExprKind::Cast { ty, .. } => self.ty(ty),
                ExprKind::Let { ty, .. } => ty.iter_mut().for_each(|ty| self.ty(ty)),
                ExprKind::Repeat { len, .. } => self.length(len),
                _ => {}
            }
        }
    }

    pub fn function(&self, function: &mut Function) {
        let params = function.params.iter_mut().map(|param| &mut param.ty);
        params.chain(&mut function.ret).for_each(|ty| self.ty(ty));
        function.body.iter_mut().for_each(|body| self.body(body));
    }

    pub fn global(&self, global: &mut Global) {
        self.ty(&mut global.ty);
        self.body(&mut global.body);
    }
}
