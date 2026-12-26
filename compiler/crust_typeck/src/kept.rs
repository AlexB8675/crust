//! Finds the addresses of temporary values that something keeps after its statement.

use std::collections::BTreeMap;

use crust_hir::{BinaryOp, ExprId, ExprKind};

use crate::check::Checker;
use crate::infer::Look;
use crate::members::{Builtin, Member};
use crate::patterns::{Pattern, PatternKind};
use crate::pointers::Access;
use crate::types::{Type, TypeId};

/// What the variables of a pattern get from the value that it is compared with. All alternatives of the pattern are
/// merged, so each part of the value is only looked at once.
#[derive(Default)]
struct Taken {
    /// A variable gets a copy of the value.
    value: bool,
    /// A variable gets the address of the value.
    address: bool,
    /// A variable gets the address of the value or of a part of it.
    any_address: bool,
    /// What the variables get from the value that this one points to.
    target: Option<Box<Taken>>,
    /// What they get from the parts of the value. The key is the variant, which is 0 if there is only one, and the index.
    parts: BTreeMap<(u32, u32), Taken>,
}

impl Taken {
    fn add(&mut self, pattern: &Pattern) {
        match &pattern.kind {
            PatternKind::Bind { is_address: false, .. } => self.value = true,
            PatternKind::Bind { is_address: true, .. } => (self.address, self.any_address) = (true, true),
            PatternKind::Or(alternatives) => alternatives.iter().for_each(|inner| self.add(inner)),
            PatternKind::Deref(count, inner) => {
                (0..*count).fold(self, |taken, _| taken.target.get_or_insert_default()).add(inner);
            }
            PatternKind::Fields(fields) => self.add_parts(0, fields),
            PatternKind::Variant { variant, fields } => self.add_parts(*variant, fields),
            PatternKind::Any | PatternKind::Range(..) | PatternKind::Float(_) | PatternKind::Text(_) => {}
        }
    }

    fn add_parts(&mut self, variant: u32, fields: &[(u32, Pattern)]) {
        for (index, field) in fields {
            let part = self.parts.entry((variant, *index)).or_default();
            part.add(field);
            self.any_address |= part.any_address;
        }
    }
}

/// A value that a pointer can lead to. Each part is `None` if the expression that gives the pointer doesn't show it.
struct Target {
    value: Option<ExprId>,
    /// The expression that gives the address of the value.
    address: Option<ExprId>,
}

impl Checker<'_> {
    /// Reports the address of a temporary value where it would be kept after its statement. `id` is a value that
    /// a `let`, an assignment or a `return` keeps, or a part of it.
    pub fn check_kept_addresses(&mut self, id: ExprId) {
        if !self.kept_values.insert(id) {
            return;
        }
        match self.body.exprs[id].kind {
            ExprKind::AddressOf(place) => self.check_kept_address(id, place),
            ExprKind::Slice { base, .. } => self.check_kept_values(id, base),
            ExprKind::MethodCall { base, .. }
                if let Some(Member::Builtin(Builtin::AsPtr | Builtin::GetUnchecked)) =
                    self.members_used.get(&id) =>
            {
                self.check_kept_values(id, base);
            }
            ExprKind::Block { tail: Some(value), .. }
            | ExprKind::Cast { value, .. }
            | ExprKind::Repeat { value, .. } => {
                self.check_kept_addresses(value);
            }
            // The distance between two pointers isn't an address.
            ExprKind::Binary { op: BinaryOp::Add | BinaryOp::Sub, left, .. }
                if self.pointer(self.type_of(id)).is_some() =>
            {
                self.check_kept_addresses(left);
            }
            ExprKind::If { then, otherwise: Some(otherwise), .. } => {
                self.check_kept_addresses(then);
                self.check_kept_addresses(otherwise);
            }
            ExprKind::Match { ref arms, .. } => {
                arms.iter().for_each(|arm| self.check_kept_addresses(arm.body));
            }
            ExprKind::Tuple(ref values) | ExprKind::Array(ref values) => {
                values.iter().for_each(|value| self.check_kept_addresses(*value));
            }
            ExprKind::Construct { ref fields, .. } => {
                fields.iter().for_each(|(_, value)| self.check_kept_addresses(*value));
            }
            _ => {}
        }
    }

    /// Checks an expression that gives the address of `place`.
    fn check_kept_address(&mut self, id: ExprId, place: ExprId) {
        if self.type_of(id) == TypeId::ERROR {
            return;
        }
        match self.access(place) {
            Access::Temporary => self.address_of_temporary(id, place),
            Access::Pointer { pointer, .. } => self.check_kept_pointer(pointer, self.derefs(pointer).max(1)),
            Access::Variable(_) => {}
        }
    }

    /// Checks an expression that gives the address of the values in `base`.
    fn check_kept_values(&mut self, id: ExprId, base: ExprId) {
        let (derefs, mut owner) = (self.derefs(base), self.type_of(base));
        for _ in 0..derefs {
            owner = self.pointer(owner).map_or(TypeId::ERROR, |(to, _)| to);
        }
        match self.infer.look(owner) {
            Look::Known(Type::Array { .. }) if derefs == 0 => self.check_kept_address(id, base),
            Look::Known(Type::Array { .. }) => self.check_kept_pointer(base, derefs),
            // The address is stored in this pointer or slice, or it comes from a text.
            _ => self.check_kept_pointer(base, derefs + 1),
        }
    }

    /// Checks the last of `derefs` pointers, which start with the value of `pointer`. Those that are stored in a
    /// variable or behind another pointer stay.
    fn check_kept_pointer(&mut self, mut pointer: ExprId, derefs: u32) {
        for _ in 1..derefs {
            let ExprKind::AddressOf(place) = self.body.exprs[pointer].kind else { return };
            pointer = place;
        }
        self.check_kept_addresses(pointer);
    }

    /// Reports the addresses of temporary values in `value` that the variables of a `let` with a pattern would keep.
    pub fn check_kept_by(&mut self, pattern: &Pattern, value: ExprId) {
        let mut taken = Taken::default();
        taken.add(pattern);
        self.check_taken(&taken, &Target { value: Some(value), address: None });
    }

    fn check_taken(&mut self, taken: &Taken, from: &Target) {
        let (body, address) = (self.body, from.address);
        // Where the value isn't shown, all its parts are still behind the same address.
        if let Some(address) = address
            && (taken.address || from.value.is_none() && taken.any_address)
        {
            self.check_kept_addresses(address);
        }
        let Some(value) = from.value else { return };
        if taken.value {
            self.check_kept_addresses(value);
        }
        if let Some(target) = &taken.target {
            self.targets(value).iter().for_each(|to| self.check_taken(target, to));
        }
        if taken.parts.is_empty() {
            return;
        }
        for whole in self.results(value) {
            let (variant, parts): (_, BTreeMap<_, _>) = match &body.exprs[whole].kind {
                ExprKind::Tuple(values) => (0, (0..).zip(values.iter().copied()).collect()),
                ExprKind::Construct { variant, fields, .. } => (*variant, fields.iter().copied().collect()),
                _ => {
                    self.check_taken(taken, &Target { value: None, address });
                    continue;
                }
            };
            // The parts of other variants don't exist here.
            for (&(_, index), part) in taken.parts.range((variant, 0)..=(variant, u32::MAX)) {
                self.check_taken(part, &Target { value: parts.get(&index).copied(), address });
            }
        }
    }

    /// The expressions that can give `id` its value, through blocks and branches.
    fn results(&self, id: ExprId) -> Vec<ExprId> {
        let (mut open, mut found) = (vec![id], Vec::new());
        while let Some(id) = open.pop() {
            match self.body.exprs[id].kind {
                ExprKind::Block { tail: Some(value), .. } => open.push(value),
                ExprKind::Cast { value, .. } if self.type_of(value) == self.type_of(id) => open.push(value),
                ExprKind::If { then, otherwise: Some(otherwise), .. } => open.extend([otherwise, then]),
                ExprKind::Match { ref arms, .. } => open.extend(arms.iter().rev().map(|arm| arm.body)),
                _ => found.push(id),
            }
        }
        found
    }

    /// The values that the pointer `id` can lead to, as far as the expression shows them.
    fn targets(&mut self, id: ExprId) -> Vec<Target> {
        let (body, mut found) = (self.body, Vec::new());
        for id in self.results(id) {
            let target = |value| Target { value, address: Some(id) };
            match body.exprs[id].kind {
                ExprKind::AddressOf(place) => found.push(target(Some(place))),
                // Moved by a number of values, it still points into the same array.
                ExprKind::Binary { left, .. } => found.extend(self.targets(left)),
                ExprKind::Cast { value, .. } => {
                    let [from, to] = [value, id].map(|id| self.pointer(self.type_of(id)).map(|(to, _)| to));
                    for target in self.targets(value) {
                        // Read as another type, it is another value.
                        found.push(Target { value: target.value.filter(|_| from == to), ..target });
                    }
                }
                ExprKind::MethodCall { base, .. }
                    if let Some(Member::Builtin(Builtin::AsPtr | Builtin::GetUnchecked)) =
                        self.members_used.get(&id) =>
                {
                    match body.exprs[base].kind {
                        ExprKind::Array(ref values) => {
                            found.extend(values.iter().map(|value| target(Some(*value))))
                        }
                        ExprKind::Repeat { value, .. } => found.push(target(Some(value))),
                        _ => found.push(target(None)),
                    }
                }
                _ => {}
            }
        }
        found
    }
}
