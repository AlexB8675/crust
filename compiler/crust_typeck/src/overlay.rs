//! The types that one function adds while it is checked.
//!
//! Checking a function only reads the shared [`Types`], so functions don't depend on each other.

use crust_resolve::AdtId;
use crust_source::Id;

use crate::types::{Adt, ListId, Table, Type, TypeId, TypeStore, Types, VariableId};

/// Reads a shared `Types` and keeps new types to itself. Its ids start where the shared ones end.
pub(crate) struct Overlay<'a> {
    base: &'a Types,
    added: Table,
    /// For each added type, whether there is a variable in it.
    has_variables: Vec<bool>,
}

/// The types an overlay has collected, to be taken in by [`Types::absorb`].
pub(crate) struct Added {
    types: Vec<Type>,
    lists: Vec<Box<[TypeId]>>,
    first_type: usize,
    first_list: usize,
}

/// Translates ids of an overlay into those of the `Types` that took it in.
pub(crate) struct Remap {
    first_type: usize,
    types: Vec<Option<TypeId>>,
}

impl<'a> Overlay<'a> {
    pub(crate) fn new(base: &'a Types) -> Self {
        Self { base, added: Table::default(), has_variables: Vec::new() }
    }

    /// Adds a type for a variable. Each variable gets only one.
    pub(crate) fn variable(&mut self, id: VariableId) -> TypeId {
        self.push(Type::Variable(id), true)
    }

    pub(crate) fn has_variables(&self, id: TypeId) -> bool {
        id.index().checked_sub(self.base.table.types.len()).is_some_and(|index| self.has_variables[index])
    }

    fn push(&mut self, ty: Type, has_variables: bool) -> TypeId {
        let depth = self.new_depth(ty);
        self.added.depths.push(depth);
        self.added.types.push(ty);
        self.has_variables.push(has_variables);
        TypeId::from_index(self.base.table.types.len() + self.added.types.len() - 1)
    }

    pub(crate) fn finish(self) -> Added {
        Added {
            types: self.added.types,
            lists: self.added.lists,
            first_type: self.base.table.types.len(),
            first_list: self.base.table.lists.len(),
        }
    }
}

impl TypeStore for Overlay<'_> {
    fn get(&self, id: TypeId) -> Type {
        match id.index().checked_sub(self.base.table.types.len()) {
            Some(index) => self.added.types[index],
            None => self.base.get(id),
        }
    }

    fn intern(&mut self, ty: Type) -> TypeId {
        if let Some(id) = self.base.table.type_ids.get(&ty).or_else(|| self.added.type_ids.get(&ty)) {
            return *id;
        }
        let has_variables = match ty {
            Type::Pointer { to: part, .. } | Type::Slice { of: part, .. } | Type::Array { of: part, .. } => {
                self.has_variables(part)
            }
            Type::Tuple(parts) => self.list(parts).iter().any(|part| self.has_variables(*part)),
            Type::Variable(_) => unreachable!("made by `variable`"),
            _ => false,
        };
        let id = self.push(ty, has_variables);
        self.added.type_ids.insert(ty, id);
        id
    }

    fn depth(&self, id: TypeId) -> u32 {
        match id.index().checked_sub(self.base.table.types.len()) {
            Some(index) => self.added.depths[index],
            None => self.base.depth(id),
        }
    }

    fn list(&self, id: ListId) -> &[TypeId] {
        match id.index().checked_sub(self.base.table.lists.len()) {
            Some(index) => &self.added.lists[index],
            None => self.base.list(id),
        }
    }

    fn adt(&self, id: AdtId) -> &Adt {
        self.base.adt(id)
    }

    fn intern_list(&mut self, items: &[TypeId]) -> ListId {
        if let Some(id) = self.base.table.list_ids.get(items).or_else(|| self.added.list_ids.get(items)) {
            return *id;
        }
        self.added.lists.push(items.into());
        let id = ListId::from_index(self.base.table.lists.len() + self.added.lists.len() - 1);
        self.added.list_ids.insert(items.into(), id);
        id
    }
}

impl Added {
    /// Adds these types to `target`. Every type comes after its parts, so one pass is enough.
    pub(crate) fn move_into(self, target: &mut Types) -> Remap {
        let mut remap = Remap { first_type: self.first_type, types: Vec::with_capacity(self.types.len()) };
        for ty in &self.types {
            let new = self.translate(*ty, &remap, target).map(|ty| target.intern(ty));
            remap.types.push(new);
        }
        remap
    }

    /// Returns `None` for a type with a variable in it.
    fn translate(&self, ty: Type, remap: &Remap, target: &mut Types) -> Option<Type> {
        Some(match ty {
            Type::Pointer { to, mutable } => Type::Pointer { to: remap.get(to)?, mutable },
            Type::Slice { of, mutable } => Type::Slice { of: remap.get(of)?, mutable },
            Type::Array { of, len } => Type::Array { of: remap.get(of)?, len },
            Type::Tuple(list) => {
                let Some(index) = list.index().checked_sub(self.first_list) else { return Some(ty) };
                let items: Option<Vec<_>> = self.lists[index].iter().map(|item| remap.get(*item)).collect();
                Type::Tuple(target.intern_list(&items?))
            }
            Type::Variable(_) => return None,
            other => other,
        })
    }
}

impl Remap {
    fn get(&self, id: TypeId) -> Option<TypeId> {
        match id.index().checked_sub(self.first_type) {
            Some(index) => self.types[index],
            None => Some(id),
        }
    }

    /// The new id of a type without variables.
    pub(crate) fn id(&self, id: TypeId) -> TypeId {
        self.get(id).expect("this type has a variable in it")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer(types: &mut impl TypeStore, to: TypeId) -> TypeId {
        types.intern(Type::Pointer { to, mutable: true })
    }

    #[test]
    fn an_overlay_uses_the_shared_types() {
        let mut types = Types::default();
        let shared = pointer(&mut types, TypeId::U8);
        let mut overlay = Overlay::new(&types);
        assert_eq!(pointer(&mut overlay, TypeId::U8), shared);
        let own = pointer(&mut overlay, shared);
        assert_eq!(overlay.get(own), Type::Pointer { to: shared, mutable: true });
        assert_eq!(overlay.finish().types.len(), 1);
    }

    #[test]
    fn added_types_get_the_same_ids_whatever_the_order_of_work() {
        /// Adds `*(*to, bool)` and returns its id in the overlay.
        fn work(overlay: &mut Overlay, to: TypeId) -> TypeId {
            let to = pointer(overlay, to);
            let pair = overlay.intern_list(&[to, TypeId::BOOL]);
            let pair = overlay.intern(Type::Tuple(pair));
            pointer(overlay, pair)
        }
        let results = [false, true].map(|second_first| {
            let mut types = Types::default();
            let (mut first, mut second) = (Overlay::new(&types), Overlay::new(&types));
            let mut ids = [TypeId::ERROR; 2];
            for index in if second_first { [1, 0] } else { [0, 1] } {
                ids[index] =
                    if index == 0 { work(&mut first, TypeId::I32) } else { work(&mut second, TypeId::U8) };
            }
            let added = [first.finish(), second.finish()];
            let mut new = Vec::new();
            for (added, id) in added.into_iter().zip(ids) {
                new.push(types.absorb(added).id(id));
            }
            let names = Default::default();
            (new.clone(), new.iter().map(|id| types.name(*id, &names)).collect::<Vec<_>>())
        });
        assert_eq!(results[0], results[1]);
        assert_eq!(results[0].1, ["*(*i32, bool)", "*(*u8, bool)"]);
    }

    #[test]
    fn types_with_variables_are_left_behind() {
        let mut types = Types::default();
        let mut overlay = Overlay::new(&types);
        let variable = overlay.variable(VariableId::from_index(0));
        let (open, known) = (pointer(&mut overlay, variable), pointer(&mut overlay, TypeId::CHAR));
        assert!(overlay.has_variables(open) && !overlay.has_variables(known));
        let remap = types.absorb(overlay.finish());
        assert_eq!(
            (remap.get(open), types.get(remap.id(known))),
            (None, Type::Pointer { to: TypeId::CHAR, mutable: true })
        );
    }
}
