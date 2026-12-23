//! Lowers types and the definitions of structs.

use std::collections::hash_map::Entry;

use crust_diagnostics::Diagnostic;
use crust_resolve::{AdtId, Resolution, Resolutions, primitive, structs};
use crust_source::{Id, IdVec, Ident, Interner, Symbol};
use crust_syntax::ast::{File, NodeId, StructItem, TypeExpr};
use rustc_hash::FxHashMap;

use crate::hir::*;

/// Lowers types, and collects them.
pub(super) struct TypeLowerer<'a> {
    pub resolutions: &'a Resolutions,
    pub names: &'a Interner,
    pub refs: IdVec<TypeRefId, TypeRef>,
    /// What is wrong with the lengths of arrays.
    pub errors: Vec<Diagnostic>,
}

impl TypeLowerer<'_> {
    pub fn ty(&mut self, ty: &TypeExpr) -> TypeRefId {
        let kind = match ty {
            TypeExpr::Name { id, name } => return self.named(*id, *name),
            TypeExpr::Unit(_) => TypeRefKind::Unit,
            TypeExpr::Tuple(types, _) => TypeRefKind::Tuple(types.iter().map(|ty| self.ty(ty)).collect()),
            TypeExpr::Pointer { mutable, to, .. } => {
                TypeRefKind::Pointer { mutable: *mutable, to: self.ty(to) }
            }
            TypeExpr::Slice { mutable, of, .. } => TypeRefKind::Slice { mutable: *mutable, of: self.ty(of) },
            TypeExpr::Array { of, len, .. } => {
                let of = self.ty(of);
                self.length(len).map_or(TypeRefKind::Error, |len| TypeRefKind::Array { of, len })
            }
            TypeExpr::Error(_) => TypeRefKind::Error,
        };
        self.refs.push(TypeRef { kind, span: ty.span() })
    }

    /// The type with this name, which is written at `node`.
    pub fn named(&mut self, node: NodeId, name: Ident) -> TypeRefId {
        let kind = match primitive(self.names.get(name.name)) {
            Some(ty) => TypeRefKind::Primitive(ty),
            None => self.adt(node).map_or(TypeRefKind::Error, TypeRefKind::Adt),
        };
        self.refs.push(TypeRef { kind, span: name.span })
    }

    /// The struct that the name at `node` refers to. Anything else was reported when names were resolved.
    pub fn adt(&self, node: NodeId) -> Option<AdtId> {
        match self.resolutions.names.get(&node) {
            Some(Resolution::Adt(id)) => Some(*id),
            _ => None,
        }
    }

    /// Whether the name at `node` refers to nothing, which has been reported.
    pub fn is_unknown(&self, node: NodeId) -> bool {
        self.resolutions.names.get(&node) == Some(&Resolution::Error)
    }
}

/// The structs of a program, while its functions are lowered.
pub(super) struct Adts {
    pub all: IdVec<AdtId, Adt>,
    /// The index of every field that has a name.
    pub fields: FxHashMap<(AdtId, Symbol), u32>,
}

impl Adts {
    pub fn lower(file: &File, types: &mut TypeLowerer) -> Self {
        let mut adts = Self { all: IdVec::new(), fields: FxHashMap::default() };
        for item in structs(file) {
            let id = AdtId::from_index(adts.all.len());
            let fields = adts.fields(id, item, types);
            let variants = vec![Variant { name: item.name, shape: item.shape, fields }];
            adts.all.push(Adt { name: item.name, variants });
        }
        adts
    }

    fn fields(&mut self, id: AdtId, item: &StructItem, types: &mut TypeLowerer) -> Vec<Field> {
        let mut fields = Vec::with_capacity(item.fields.len());
        for field in &item.fields {
            let ty = types.ty(&field.ty);
            if let Some(name) = field.name {
                match self.fields.entry((id, name.name)) {
                    Entry::Vacant(entry) => _ = entry.insert(fields.len() as u32),
                    // A second field with the same name was reported when names were resolved.
                    Entry::Occupied(_) => continue,
                }
            }
            fields.push(Field { name: field.name, ty });
        }
        fields
    }
}
