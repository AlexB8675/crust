//! Lowers types and the definitions of structs and enums.

use std::collections::hash_map::Entry;

use crust_diagnostics::Diagnostic;
use crust_resolve::{AdtId, AdtItem, Resolution, Resolutions, adts, primitive};
use crust_source::{Id, IdVec, Ident, Interner, Symbol};
use crust_syntax::ast::{FieldItem, File, NodeId, TypeExpr};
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

    /// The struct or enum that the name at `node` refers to. Anything else was reported when names were resolved.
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

/// A variant of an enum by its index, or the only one of a struct.
pub(super) type VariantId = (AdtId, u32);

/// The structs and enums of a program, while its functions are lowered.
#[derive(Default)]
pub(super) struct Adts {
    pub all: IdVec<AdtId, Adt>,
    /// The index of every variant of an enum.
    pub variants: FxHashMap<(AdtId, Symbol), u32>,
    /// The index of every field that has a name.
    pub fields: FxHashMap<(VariantId, Symbol), u32>,
}

impl Adts {
    pub fn lower(file: &File, types: &mut TypeLowerer) -> Self {
        let mut lowered = Self::default();
        for item in adts(file) {
            let id = AdtId::from_index(lowered.all.len());
            let adt = match item {
                AdtItem::Struct(item) => {
                    let fields = lowered.fields((id, 0), &item.fields, types);
                    let variants = vec![Variant { name: item.name, shape: item.shape, fields }];
                    Adt { kind: AdtKind::Struct, name: item.name, variants }
                }
                AdtItem::Enum(item) => {
                    let mut variants = Vec::with_capacity(item.variants.len());
                    for (index, variant) in (0..).zip(&item.variants) {
                        // The first of two with the same name counts, as with fields.
                        lowered.variants.entry((id, variant.name.name)).or_insert(index);
                        let fields = lowered.fields((id, index), &variant.fields, types);
                        variants.push(Variant { name: variant.name, shape: variant.shape, fields });
                    }
                    Adt { kind: AdtKind::Enum, name: item.name, variants }
                }
            };
            lowered.all.push(adt);
        }
        lowered
    }

    fn fields(&mut self, id: VariantId, items: &[FieldItem], types: &mut TypeLowerer) -> Vec<Field> {
        let mut fields = Vec::with_capacity(items.len());
        for field in items {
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
