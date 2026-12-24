//! Lowers types and the definitions of structs and enums.

use std::collections::hash_map::Entry;

use crust_resolve::{AdtId, AdtItem, ModuleId, Resolution, Resolutions, adts, primitive};
use crust_source::{Id, IdVec, Ident, Interner, Span, Symbol};
use crust_syntax::ast::{Expr, FieldItem, File, NodeId, Path, TypeExpr};
use rustc_hash::FxHashMap;

use crate::hir::*;

/// Lowers types, and collects them.
pub(super) struct TypeLowerer<'p> {
    pub resolutions: &'p Resolutions,
    pub names: &'p Interner,
    /// The module whose types are being lowered.
    pub module: ModuleId,
    /// The numbers of the first new type and the first new length.
    first: (usize, usize),
    pub refs: Vec<TypeRef>,
    /// The lengths of arrays that have to be calculated, in the order of their [`LengthId`]s, with the modules that
    /// they are in.
    pub lengths: Vec<(ModuleId, &'p Expr)>,
}

impl<'p> TypeLowerer<'p> {
    pub fn new(
        resolutions: &'p Resolutions,
        names: &'p Interner,
        module: ModuleId,
        first: (usize, usize),
    ) -> Self {
        Self { resolutions, names, module, first, refs: Vec::new(), lengths: Vec::new() }
    }

    pub fn push(&mut self, ty: TypeRef) -> TypeRefId {
        self.refs.push(ty);
        TypeRefId::from_index(self.first.0 + self.refs.len() - 1)
    }

    pub fn push_length(&mut self, len: &'p Expr) -> LengthId {
        self.lengths.push((self.module, len));
        LengthId::from_index(self.first.1 + self.lengths.len() - 1)
    }

    pub fn ty(&mut self, ty: &'p TypeExpr) -> TypeRefId {
        let kind = match ty {
            TypeExpr::Name { id, path } => return self.named(*id, path),
            TypeExpr::Unit(_) => TypeRefKind::Unit,
            TypeExpr::Tuple(types, _) => TypeRefKind::Tuple(types.iter().map(|ty| self.ty(ty)).collect()),
            TypeExpr::Pointer { mutable, to, .. } => {
                TypeRefKind::Pointer { mutable: *mutable, to: self.ty(to) }
            }
            TypeExpr::Slice { mutable, of, .. } => TypeRefKind::Slice { mutable: *mutable, of: self.ty(of) },
            TypeExpr::Array { of, len, .. } => TypeRefKind::Array { of: self.ty(of), len: self.length(len) },
            TypeExpr::Error(_) => TypeRefKind::Error,
        };
        self.push(TypeRef { kind, span: ty.span() })
    }

    /// The type that the path at `node` refers to.
    fn named(&mut self, node: NodeId, path: &Path) -> TypeRefId {
        match self.resolution(node) {
            Some(Resolution::Adt(adt)) => self.adt(adt, path.span()),
            Some(_) => self.push(TypeRef { kind: TypeRefKind::Error, span: path.span() }),
            None => self.primitive(path.name),
        }
    }

    pub fn adt(&mut self, adt: AdtId, span: Span) -> TypeRefId {
        self.push(TypeRef { kind: TypeRefKind::Adt(adt), span })
    }

    pub fn primitive(&mut self, name: Ident) -> TypeRefId {
        let kind = primitive(self.names.get(name.name)).map_or(TypeRefKind::Error, TypeRefKind::Primitive);
        self.push(TypeRef { kind, span: name.span })
    }

    /// What the path at `node` in this module refers to. `None` stands for a built-in type or something in one.
    pub fn resolution(&self, node: NodeId) -> Option<Resolution> {
        self.resolutions.names[self.module].get(&node).copied()
    }
}

/// A variant of an enum by its index, or the only one of a struct.
pub(super) type VariantId = (AdtId, u32);

/// The structs and enums of a program, while its functions are lowered.
#[derive(Default)]
pub(super) struct Adts<'p> {
    pub all: IdVec<AdtId, Adt>,
    /// The index of every field that has a name.
    pub fields: FxHashMap<(VariantId, Symbol), u32>,
    /// The types in them.
    pub refs: IdVec<TypeRefId, TypeRef>,
    /// The lengths in these types, with the modules that they are in.
    pub lengths: Vec<(ModuleId, &'p Expr)>,
}

impl<'p> Adts<'p> {
    /// Lowers the structs and enums of all modules.
    pub fn lower(
        files: &'p IdVec<ModuleId, Option<File>>,
        resolutions: &'p Resolutions,
        names: &'p Interner,
    ) -> Self {
        let mut lowered = Self::default();
        let mut types = TypeLowerer::new(resolutions, names, ModuleId::from_index(0), (0, 0));
        for (module, file) in files.iter_enumerated() {
            types.module = module;
            file.iter().flat_map(adts).for_each(|item| lowered.adt(item, &mut types));
        }
        Self { refs: types.refs.into_iter().collect(), lengths: types.lengths, ..lowered }
    }

    fn adt(&mut self, item: AdtItem<'p>, types: &mut TypeLowerer<'p>) {
        let (id, module) = (self.all.next_id(), types.module);
        let adt = match item {
            AdtItem::Struct(item) => {
                let fields = self.fields((id, 0), &item.fields, types);
                let variants = vec![Variant { name: item.name, shape: item.shape, fields }];
                Adt { kind: AdtKind::Struct, is_alias: item.is_alias, name: item.name, module, variants }
            }
            AdtItem::Enum(item) => {
                let variants = (0..).zip(&item.variants).map(|(index, variant)| {
                    let mut fields = self.fields((id, index), &variant.fields, types);
                    fields.iter_mut().for_each(|field| field.is_pub = true);
                    Variant { name: variant.name, shape: variant.shape, fields }
                });
                let variants = variants.collect();
                Adt { kind: AdtKind::Enum, is_alias: false, name: item.name, module, variants }
            }
        };
        self.all.push(adt);
    }

    fn fields(&mut self, id: VariantId, items: &'p [FieldItem], types: &mut TypeLowerer<'p>) -> Vec<Field> {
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
            fields.push(Field { name: field.name, ty, is_pub: field.is_pub });
        }
        fields
    }
}
