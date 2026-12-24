//! Checks structs, enums and tuples: their values, fields, methods, and functions such as `P::new`.

use crust_hir::{AdtKind, ExprId, Program, Shape, TypeRefId};
use crust_resolve::{AdtId, FnId, ModuleId, private};
use crust_source::{IdVec, Ident, Interner, Symbol};
use rustc_hash::FxHashMap;

use crate::check::{Because, Checker, Expected};
use crate::infer::{Kind, Look};
use crate::pointers::Access;
use crate::types::{Type, TypeId, TypeStore};

/// What a name after a `.` or `::` refers to.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Member {
    /// The index of a field, in the order of the source.
    Field(u32),
    Function(FnId),
    Builtin(Builtin),
}

/// A function that the language gives to arrays, slices or text.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Builtin {
    /// `len()`: the number of values, or of the bytes in a text.
    Len,
    /// `as_ptr()`: a pointer to the first value or byte.
    AsPtr,
    /// `as_bytes()`: a text as a slice.
    AsBytes,
    /// `get_unchecked(index)`: a pointer to a value, without a check that it exists.
    GetUnchecked,
}

impl Builtin {
    /// Those that a type has.
    pub(crate) fn of(ty: Type) -> impl Iterator<Item = Self> {
        let all: &[Self] = match ty {
            Type::Array { .. } | Type::Slice { .. } => &[Self::Len, Self::AsPtr, Self::GetUnchecked],
            Type::Str => &[Self::Len, Self::AsPtr, Self::AsBytes],
            _ => &[],
        };
        all.iter().copied()
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Len => "len",
            Self::AsPtr => "as_ptr",
            Self::AsBytes => "as_bytes",
            Self::GetUnchecked => "get_unchecked",
        }
    }

    pub(crate) fn param_count(self) -> usize {
        usize::from(self == Self::GetUnchecked)
    }
}

/// What happens to a value before its field or method is used.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Adjustment {
    /// How many pointers are followed first.
    pub derefs: u32,
    /// For a method that takes a pointer: the type of that pointer. It gets the address of the value.
    pub address: Option<TypeId>,
}

/// The members of every struct and enum, by name.
#[derive(Default)]
pub(crate) struct Members {
    /// Those of structs. The fields of a variant only exist in patterns and new values.
    fields: FxHashMap<(AdtId, Symbol), u32>,
    pub variants: FxHashMap<(AdtId, Symbol), u32>,
    /// `None` stands for a function with an error in its definition.
    functions: FxHashMap<(AdtId, Symbol), Option<FnId>>,
    /// All members in source order, functions last.
    names: IdVec<AdtId, Vec<Symbol>>,
}

/// The two ways to write a member.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Separator {
    /// `a.x` and `a.f()`
    Dot,
    /// `V::Null` and `P::new()`
    Colons,
}

impl Members {
    pub fn new(program: &Program) -> Self {
        let mut members = Self::default();
        for (id, adt) in program.adts.iter_enumerated() {
            let (known, names): (_, Vec<_>) = match adt.kind {
                AdtKind::Struct => {
                    let fields = adt.variants[0].fields.iter().filter_map(|field| field.name);
                    (&mut members.fields, fields.map(|name| name.name).collect())
                }
                AdtKind::Enum => {
                    (&mut members.variants, adt.variants.iter().map(|variant| variant.name.name).collect())
                }
            };
            for (index, name) in (0..).zip(&names) {
                known.insert((id, *name), index);
            }
            members.names.push(names);
        }
        for (id, function) in program.fns.iter_enumerated() {
            let Some(owner) = function.owner else { continue };
            members.names[owner].push(function.name.name);
            let is_usable = |is_first| (is_first && !function.is_broken).then_some(id);
            members
                .functions
                .entry((owner, function.name.name))
                .and_modify(|found| *found = is_usable(false))
                .or_insert(is_usable(true));
        }
        members
    }

    /// The names of the members that can stand after a separator, and that code in `module` can use.
    pub fn visible<'a>(
        &'a self,
        program: &'a Program,
        module: ModuleId,
        adt: AdtId,
        after: Separator,
    ) -> impl Iterator<Item = Symbol> + 'a {
        self.names[adt].iter().copied().filter(move |name| {
            let key = (adt, *name);
            let is_visible = |member| can_use(program, module, adt, member);
            let function = self.functions.get(&key);
            // One with an error in its definition can still be the one that was meant.
            function.is_some_and(|function| function.is_none_or(|id| is_visible(Member::Function(id))))
                || match after {
                    Separator::Dot => {
                        self.fields.get(&key).is_some_and(|index| is_visible(Member::Field(*index)))
                    }
                    Separator::Colons => self.variants.contains_key(&key),
                }
        })
    }
}

/// Whether code in `module` can use a member of a struct or an enum.
fn can_use(program: &Program, module: ModuleId, adt: AdtId, member: Member) -> bool {
    let (owner, is_pub) = match member {
        Member::Field(index) => {
            let adt = &program.adts[adt];
            (adt.module, adt.variants[0].fields[index as usize].is_pub)
        }
        Member::Function(function) => (program.fns[function].module, program.fns[function].is_pub),
        Member::Builtin(_) => return true,
    };
    program.modules.can_use(module, owner, is_pub)
}

/// What the search for a function finds.
pub(crate) enum FoundFunction {
    Usable(FnId),
    /// Its definition has an error, so nothing more should be reported.
    Broken,
    Missing,
}

/// The type whose members are used, after following pointers to it.
struct Owner {
    ty: TypeId,
    derefs: u32,
}

impl Checker<'_> {
    /// Checks a tuple. With an expected type, each value is compared with its part of that.
    pub fn tuple(&mut self, id: ExprId, values: &[ExprId], expected: Option<Expected>) -> TypeId {
        let needed = expected.and_then(|expected| match self.infer.look(expected.ty) {
            Look::Known(Type::Tuple(parts)) if self.infer.types.list(parts).len() == values.len() => {
                Some((parts, expected))
            }
            _ => None,
        });
        let mut parts = Vec::with_capacity(values.len());
        for (index, &value) in values.iter().enumerate() {
            let expected = needed.map(|(parts, whole)| whole.inside(self.infer.types.list(parts)[index]));
            parts.push(match self.expr(value, expected) {
                TypeId::NEVER => self.infer.fresh(Kind::Diverging),
                // With the known type instead of a variable, its depth is known too.
                ty => self.infer.shallow(ty),
            });
        }
        if parts.is_empty() {
            return TypeId::UNIT;
        }
        let parts = self.infer.types.intern_list(&parts);
        self.nested_type(id, Type::Tuple(parts))
    }

    /// Checks a new value of a struct or an enum.
    pub fn construct(&mut self, adt: AdtId, variant: u32, fields: &[(u32, ExprId)]) -> TypeId {
        let written = &self.program.adts[adt].variants[variant as usize].fields;
        for &(index, value) in fields {
            let because = Because::Declared(self.program.type_span(written[index as usize].ty));
            let ty = self.infer.types.adt(adt).variants[variant as usize].fields[index as usize].ty;
            self.expr(value, Some(Expected { ty, because }));
        }
        self.infer.types.intern(Type::Adt(adt))
    }

    pub fn field(&mut self, id: ExprId, base: ExprId, name: Ident) -> TypeId {
        let found = self.expr(base, None);
        let owner = match self.owner(base, found) {
            Ok(owner) => owner,
            Err(ty) => return ty,
        };
        let Some((index, ty)) = self.find_field(owner.ty, name.name) else {
            self.no_such_field(owner.ty, name);
            return TypeId::ERROR;
        };
        self.check_private(owner.ty, Member::Field(index), name);
        self.adjust(base, Adjustment { derefs: owner.derefs, address: None });
        self.members_used.insert(id, Member::Field(index));
        ty
    }

    pub fn method_call(&mut self, id: ExprId, base: ExprId, name: Ident, args: &[ExprId]) -> TypeId {
        let found = self.expr(base, None);
        let owner = match self.owner(base, found) {
            Ok(owner) => owner,
            Err(ty) => {
                self.arguments_of_unknown(args);
                return ty;
            }
        };
        if let Some(builtin) = self.find_builtin(owner.ty, name.name) {
            return self.builtin_call(id, (base, owner.ty, owner.derefs), (builtin, name), args);
        }
        let function = match self.find_function(owner.ty, name.name) {
            FoundFunction::Usable(function) if self.program.fns[function].has_receiver => function,
            found => {
                if !matches!(found, FoundFunction::Broken) {
                    self.no_such_method(owner.ty, name);
                }
                self.arguments_of_unknown(args);
                return TypeId::ERROR;
            }
        };
        self.check_private(owner.ty, Member::Function(function), name);
        if self.is_constant() {
            self.call_in_constant(id);
            self.arguments_of_unknown(args);
            return TypeId::ERROR;
        }
        self.members_used.insert(id, Member::Function(function));

        let receiver = self.signature(function).params[0];
        let mut adjustment = Adjustment { derefs: owner.derefs, address: None };
        if let Type::Pointer { mutable, .. } = self.infer.types.get(receiver) {
            adjustment.address = Some(receiver);
            if mutable {
                self.check_receiver_can_change(base, owner.derefs, name);
            }
        }
        self.adjust(base, adjustment);
        self.arguments(id, function, args, true)
    }

    /// Finds the function that `P::new` refers to. Reports it if there is none.
    pub fn type_member(&mut self, id: ExprId, ty: TypeRefId, name: Ident) -> Option<FnId> {
        let ty = self.written_type(ty);
        match self.find_function(ty, name.name) {
            FoundFunction::Usable(function) => {
                self.check_private(ty, Member::Function(function), name);
                self.members_used.insert(id, Member::Function(function));
                Some(function)
            }
            FoundFunction::Broken => None,
            FoundFunction::Missing => {
                if ty != TypeId::ERROR {
                    self.no_such_function(ty, name);
                }
                None
            }
        }
    }

    /// Follows the pointers from the type of `base` to the type whose members are used. If there is no such
    /// type, the error is the type of the whole expression.
    fn owner(&mut self, base: ExprId, ty: TypeId) -> Result<Owner, TypeId> {
        let mut owner = Owner { ty: self.infer.shallow(ty), derefs: 0 };
        while let Some((to, _)) = self.pointer(owner.ty) {
            owner = Owner { ty: self.infer.shallow(to), derefs: owner.derefs + 1 };
        }
        match self.infer.look(owner.ty) {
            _ if self.is_constant() && owner.derefs > 0 => {
                self.follows_pointer_in_constant(base);
                Err(TypeId::ERROR)
            }
            Look::Known(Type::Error | Type::Never) => Err(owner.ty),
            Look::Open(Kind::Any | Kind::Diverging) => {
                self.not_known_yet(base, "its type is needed here", "Point");
                self.infer.unify(owner.ty, TypeId::ERROR);
                Err(TypeId::ERROR)
            }
            _ => Ok(owner),
        }
    }

    pub fn adjust(&mut self, base: ExprId, adjustment: Adjustment) {
        if adjustment != Adjustment::default() {
            self.adjustments.insert(base, adjustment);
        }
    }

    /// Finds a field, and returns its index and type.
    pub fn find_field(&mut self, ty: TypeId, name: Symbol) -> Option<(u32, TypeId)> {
        match self.infer.look(ty) {
            Look::Known(Type::Adt(adt)) => {
                let definition = self.infer.types.adt(adt);
                if definition.kind == AdtKind::Enum {
                    return None;
                }
                let variant = &definition.variants[0];
                let index = match variant.shape {
                    Shape::Tuple => field_number(self.names, name)?,
                    Shape::Named | Shape::Unit => *self.members.fields.get(&(adt, name))?,
                };
                Some((index, variant.fields.get(index as usize)?.ty))
            }
            Look::Known(Type::Tuple(parts)) => {
                let index = field_number(self.names, name)?;
                Some((index, *self.infer.types.list(parts).get(index as usize)?))
            }
            _ => None,
        }
    }

    /// Whether a member of this type can be used here.
    pub fn can_use(&mut self, ty: TypeId, member: Member) -> bool {
        match self.infer.look(ty) {
            Look::Known(Type::Adt(adt)) => can_use(self.program, self.body.module, adt, member),
            _ => true,
        }
    }

    /// Reports a member that can't be used here, but only once.
    fn check_private(&mut self, ty: TypeId, member: Member, name: Ident) {
        let Look::Known(Type::Adt(adt)) = self.infer.look(ty) else { return };
        if can_use(self.program, self.body.module, adt, member) || !self.private_members.insert((adt, member))
        {
            return;
        }
        let (what, defined) = match member {
            Member::Field(index) => {
                let field = self.program.adts[adt].variants[0].fields[index as usize];
                ("field", field.name.map_or(self.program.type_span(field.ty), |name| name.span))
            }
            Member::Function(function) => {
                let function = &self.program.fns[function];
                (if function.has_receiver { "method" } else { "function" }, function.name.span)
            }
            Member::Builtin(_) => unreachable!("everything can use it"),
        };
        self.out.push(private(what, self.names.get(name.name), name.span, defined));
    }

    pub fn find_function(&mut self, ty: TypeId, name: Symbol) -> FoundFunction {
        let Look::Known(Type::Adt(adt)) = self.infer.look(ty) else { return FoundFunction::Missing };
        match self.members.functions.get(&(adt, name)) {
            Some(Some(function)) => FoundFunction::Usable(*function),
            Some(None) => FoundFunction::Broken,
            None => FoundFunction::Missing,
        }
    }

    /// Reports a method that changes its value, called on one that can't change. A value that isn't in a
    /// variable can: the method gets the address of a copy that nothing else uses.
    fn check_receiver_can_change(&mut self, base: ExprId, derefs: u32, method: Ident) {
        let label = |name: &str| format!("`{name}` changes this");
        let label = label(self.names.get(method.name));
        match self.access_through(base, derefs) {
            Access::Pointer { pointer, last, mutable: false } => {
                self.changed_through_const(base, label, pointer, last);
            }
            Access::Variable(variable) if !self.can_change(variable) => {
                self.change_of_immutable(base, label, variable);
            }
            _ => {}
        }
    }
}

/// Reads the name of a field in a tuple. `00` and `0x1` are names too, but not of any field.
fn field_number(names: &Interner, name: Symbol) -> Option<u32> {
    let text = names.get(name);
    let number: u32 = text.parse().ok()?;
    (number.to_string() == text).then_some(number)
}
