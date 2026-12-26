//! Finds calls that break the promise of a `restrict`, or probably do: two arguments that lead to the same memory.
//!
//! This only compares how the arguments are written, so it misses pointers that happen to be equal.

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_hir::{Body, ExprId, ExprKind, LocalId, Program};
use crust_resolve::{FnId, StaticId};
use crust_source::Interner;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::check::{BodyTypes, Typed};
use crate::constants::ConstValue;
use crate::members::Member;
use crate::types::{Type, TypeId};

/// Reports the arguments of every call that lead to the same memory, if one of the two parameters is `restrict`, and the
/// function can change this memory through one of them.
pub(crate) fn check_overlap(program: &Program, typed: &Typed, names: &Interner, out: &mut Diagnostics) {
    let mut contained = FxHashMap::default();
    for (function, known) in program.fns.iter().zip(typed.bodies.iter()) {
        let (Some(body), Some(known)) = (&function.body, known) else { continue };
        let mut checker =
            Checker { program, typed, names, body, known, contained: &mut contained, found: Vec::new() };
        for (id, call) in body.exprs.iter_enumerated() {
            let count = checker.found.len();
            checker.expr(id);
            // If something else is wrong with the call, it may not be meant like this.
            if checker.found.len() > count && out.has_error_in(call.span) {
                checker.found.truncate(count);
            }
        }
        checker.found.into_iter().for_each(|diagnostic| out.push(diagnostic));
    }
}

struct Checker<'a> {
    program: &'a Program,
    typed: &'a Typed,
    names: &'a Interner,
    body: &'a Body,
    known: &'a BodyTypes,
    /// What [`Self::can_contain`] has found out.
    contained: &'a mut FxHashMap<(TypeId, TypeId), bool>,
    found: Vec<Diagnostic>,
}

/// The memory that an argument leads to.
struct Memory {
    /// The index of its parameter.
    param: usize,
    is_restrict: bool,
    /// The type of the value there, or of each one.
    ty: TypeId,
    /// Whether the function can change it through this parameter.
    can_change: bool,
    path: Path,
}

/// How to get to some memory: a variable, and the steps from there.
struct Path {
    root: Root,
    steps: Vec<Step>,
}

#[derive(Clone, Copy, PartialEq)]
enum Root {
    Local(LocalId),
    Static(StaticId),
}

#[derive(Clone, Copy, PartialEq)]
enum Step {
    Field(u32),
    /// To a value in an array or a slice.
    Index(u64),
    /// To what a pointer leads to, or to the value that is this many places after it.
    Behind(u64),
}

/// How the memory of two arguments is related.
#[derive(Clone, Copy, PartialEq)]
enum Overlap {
    Same,
    /// One is a part of the other.
    Part,
    /// The pointer to one of them comes out of the other.
    Loaded,
}

impl Path {
    fn then(mut self, step: Step) -> Self {
        self.steps.push(step);
        self
    }

    fn follows_pointer(&self) -> bool {
        self.steps.iter().any(|step| matches!(step, Step::Behind(_)))
    }

    fn overlap(&self, other: &Self) -> Option<Overlap> {
        let (short, long) = if self.steps.len() < other.steps.len() { (self, other) } else { (other, self) };
        let rest = long.steps.strip_prefix(&short.steps[..]).filter(|_| self.root == other.root)?;
        Some(match rest {
            [] => Overlap::Same,
            _ if rest.iter().any(|step| matches!(step, Step::Behind(_))) => Overlap::Loaded,
            _ => Overlap::Part,
        })
    }
}

impl Checker<'_> {
    fn expr(&mut self, id: ExprId) {
        let member = |id| match self.known.members.get(&id) {
            Some(Member::Function(function)) => Some(*function),
            _ => None,
        };
        match &self.body.exprs[id].kind {
            ExprKind::Call { callee, args } => {
                let function = match self.body.exprs[*callee].kind {
                    ExprKind::Fn(function) => Some(function),
                    _ => member(*callee),
                };
                if let Some(function) = function {
                    self.call(function, None, args);
                }
            }
            ExprKind::MethodCall { base, args, .. } => {
                if let Some(function) = member(id) {
                    self.call(function, Some(*base), args);
                }
            }
            _ => {}
        }
    }

    /// Compares the arguments of a call. For a method, `receiver` is what stands on the left side of the `.`.
    fn call(&mut self, function: FnId, receiver: Option<ExprId>, args: &[ExprId]) {
        let signature = &self.typed.signatures[function];
        if !signature.restrict.contains(&true) {
            return;
        }
        let args: Vec<_> = receiver.into_iter().chain(args.iter().copied()).collect();
        let params = signature.params.iter().zip(&signature.restrict).enumerate();
        let memories = params.filter_map(|(param, (ty, is_restrict))| {
            let (ty, can_change) = self.pointer(*ty)?;
            let arg = *args.get(param)?;
            let path = if receiver == Some(arg) { self.receiver(arg) } else { self.behind(arg) }?;
            Some(Memory { param, is_restrict: *is_restrict, ty, can_change, path })
        });
        let memories: Vec<_> = memories.collect();
        for (index, memory) in memories.iter().enumerate() {
            let overlaps = memories[..index].iter().filter_map(|first| {
                let overlap = first.path.overlap(&memory.path)?;
                let is_changed = first.can_change || memory.can_change;
                let is_same_later = || self.still_leads_there(&args, first, memory);
                let broken = (is_changed && is_same_later()).then(|| self.broken(first, memory, overlap))?;
                (!broken.is_empty()).then_some((first, overlap, broken))
            });
            // An error counts more than a warning.
            let worst = overlaps.min_by_key(|(_, overlap, _)| *overlap == Overlap::Loaded);
            if let Some((first, overlap, broken)) = worst {
                self.found.push(self.describe(function, &args, [first, memory], overlap, &broken));
            }
        }
    }

    /// Which of two parameters have a `restrict` that this overlap breaks, or may break, by their indexes.
    fn broken(&mut self, first: &Memory, second: &Memory, overlap: Overlap) -> Vec<usize> {
        let mut is_broken = |(memory, other): (&Memory, &Memory)| {
            let is_loaded = memory.path.steps.len() > other.path.steps.len();
            // A pointer that comes out of an object can lead back to a value that is stored in the object itself.
            memory.is_restrict
                && (overlap != Overlap::Loaded
                    || is_loaded
                    || self.can_contain(memory.ty, other.ty)
                    || self.can_contain(other.ty, memory.ty))
        };
        let both = [(first, second), (second, first)].into_iter();
        both.filter(|pair| is_broken(*pair)).map(|(memory, _)| memory.param).collect()
    }

    /// Whether a value with the second type can be inside one with the first type, not just behind a pointer in it.
    fn can_contain(&mut self, outer: TypeId, inner: TypeId) -> bool {
        if let Some(known) = self.contained.get(&(outer, inner)) {
            return *known;
        }
        let types = &self.typed.types;
        let (mut waiting, mut seen) = (vec![outer], FxHashSet::default());
        let mut is_found = false;
        while let Some(ty) = waiting.pop().filter(|_| !is_found) {
            is_found = ty == inner;
            match types.get(ty) {
                _ if !seen.insert(ty) => {}
                Type::Array { of, .. } if self.has_memory(ty) => waiting.push(of),
                Type::Tuple(parts) => waiting.extend(types.list(parts)),
                Type::Adt(adt) => {
                    let fields = types.adt(adt).variants.iter().flat_map(|variant| &variant.fields);
                    waiting.extend(fields.map(|field| field.ty));
                }
                _ => {}
            }
        }
        self.contained.insert((outer, inner), is_found);
        is_found
    }

    /// The type of the memory behind a parameter with this type, and whether it can be changed through it. `None` if it
    /// isn't a pointer, or leads to something that takes up no memory.
    fn pointer(&self, param: TypeId) -> Option<(TypeId, bool)> {
        let (types, layouts) = (&self.typed.types, &self.typed.layouts);
        let (to, can_change) = match types.get(layouts.pointer(param, types)?) {
            Type::Pointer { to, mutable } | Type::Slice { of: to, mutable } => (to, mutable),
            _ => (TypeId::U8, false),
        };
        self.has_memory(to).then_some((to, can_change))
    }

    /// Whether the values of a type take up any memory.
    fn has_memory(&self, ty: TypeId) -> bool {
        self.typed.layouts.of(ty).size > 0
    }

    /// Whether nothing between two arguments can make the same path lead to something else.
    fn still_leads_there(&self, args: &[ExprId], first: &Memory, second: &Memory) -> bool {
        let follows_pointer = first.path.follows_pointer() || second.path.follows_pointer();
        let (start, end) = (first.param.min(second.param), first.param.max(second.param));
        !follows_pointer || args[start + 1..end].iter().all(|arg| self.only_reads(*arg))
    }

    fn only_reads(&self, id: ExprId) -> bool {
        let kind = &self.body.exprs[id].kind;
        let is_simple = match kind {
            ExprKind::MethodCall { .. } => {
                matches!(self.known.members.get(&id), Some(Member::Builtin(_)))
            }
            ExprKind::Call { .. }
            | ExprKind::Let { .. }
            | ExprKind::Assign { .. }
            | ExprKind::AssignOp { .. }
            | ExprKind::If { .. }
            | ExprKind::Match { .. }
            | ExprKind::Loop { .. }
            | ExprKind::For { .. }
            | ExprKind::Block { .. } => false,
            _ => true,
        };
        let mut only_reads = is_simple;
        if is_simple {
            kind.for_each_child(|child| only_reads = only_reads && self.only_reads(child));
        }
        only_reads
    }

    fn type_of(&self, id: ExprId) -> Type {
        self.typed.types.get(self.known.exprs[id])
    }

    /// The memory that an expression stands for.
    fn place(&self, id: ExprId) -> Option<Path> {
        match self.body.exprs[id].kind {
            ExprKind::Local(local) => Some(Path { root: Root::Local(local), steps: Vec::new() }),
            ExprKind::Static(id) => Some(Path { root: Root::Static(id), steps: Vec::new() }),
            ExprKind::Deref(pointer) => self.behind(pointer),
            ExprKind::Field { base, .. } => match self.known.members.get(&id)? {
                Member::Field(index) => Some(self.through(base)?.then(Step::Field(*index))),
                _ => None,
            },
            ExprKind::Index { base, index } => {
                let index = self.index(index)?;
                if let Some(values) = self.values(base) {
                    return Some(values.then(Step::Index(index)));
                }
                // This moves the pointer.
                let mut path = self.behind(base)?;
                match path.steps.last_mut() {
                    Some(Step::Behind(count)) => *count = count.checked_add(index)?,
                    _ if index == 0 => {}
                    _ => return None,
                }
                Some(path)
            }
            _ => None,
        }
    }

    /// The memory that a pointer, a slice or a text leads to. `None` if there surely is none.
    fn behind(&self, pointer: ExprId) -> Option<Path> {
        // A pointer to an array may become a slice here.
        let ty = *self.known.array_pointers.get(&pointer).unwrap_or(&self.known.exprs[pointer]);
        if matches!(self.typed.types.get(ty), Type::Pointer { to, .. } if !self.has_memory(to)) {
            return None;
        }
        match self.body.exprs[pointer].kind {
            ExprKind::AddressOf(place) => self.place(place),
            ExprKind::Slice { base, from: None, to: None } => self.values(base),
            ExprKind::Cast { value, .. } => match (self.type_of(value), self.type_of(pointer)) {
                (Type::Pointer { to: from, .. }, Type::Pointer { to, .. })
                | (Type::Slice { of: from, .. }, Type::Slice { of: to, .. })
                    if from == to =>
                {
                    self.behind(value)
                }
                _ => None,
            },
            _ => Some(self.place(pointer)?.then(Step::Behind(0))),
        }
    }

    /// The values that `base[…]` stands for. `None` if `base` is a pointer to a single value.
    fn values(&self, base: ExprId) -> Option<Path> {
        match self.type_of(base) {
            Type::Array { .. } => self.place(base).filter(|_| self.has_memory(self.known.exprs[base])),
            Type::Slice { .. } | Type::Str => self.behind(base),
            Type::Pointer { to, .. } if matches!(self.typed.types.get(to), Type::Array { .. }) => {
                self.behind(base)
            }
            _ => None,
        }
    }

    /// What the left side of a `.` leads to, after the pointers that are followed by themselves.
    fn through(&self, base: ExprId) -> Option<Path> {
        match self.known.adjustment(base).derefs {
            0 => self.place(base),
            derefs => (1..derefs).try_fold(self.behind(base)?, |path, _| Some(path.then(Step::Behind(0)))),
        }
    }

    /// The memory that the `self` of a method leads to.
    fn receiver(&self, base: ExprId) -> Option<Path> {
        let adjustment = self.known.adjustment(base);
        match adjustment.derefs {
            // The method gets a pointer to what stands on the left side.
            _ if adjustment.address.is_some() => self.through(base),
            // It gets the value, which is a pointer itself.
            0 => self.behind(base),
            _ => Some(self.through(base)?.then(Step::Behind(0))),
        }
    }

    /// The number between `[` and `]`, if it is a literal or a constant.
    fn index(&self, id: ExprId) -> Option<u64> {
        match self.body.exprs[id].kind {
            ExprKind::Int { value, .. } => u64::try_from(value).ok(),
            ExprKind::Const(id) => match self.typed.consts[id].value {
                Some(ConstValue::Int(value)) => u64::try_from(value).ok(),
                _ => None,
            },
            _ => None,
        }
    }

    fn describe(
        &self,
        function: FnId,
        args: &[ExprId],
        [first, second]: [&Memory; 2],
        overlap: Overlap,
        broken: &[usize],
    ) -> Diagnostic {
        let called = &self.program.fns[function];
        let name = self.program.function_name(called, self.names);
        let span = |memory: &Memory| self.body.exprs[args[memory.param]].span;
        let second_is_longer = second.path.steps.len() > first.path.steps.len();
        let params =
            broken.iter().map(|param| format!("`{}`", self.names.get(called.params[*param].name.name)));
        let help = format!("leave out the `restrict` of {}", params.collect::<Vec<_>>().join(" and "));
        if overlap == Overlap::Loaded {
            let (loaded, from) = if second_is_longer { (second, first) } else { (first, second) };
            let message = format!("an argument of `{name}` may lead into another one");
            return Diagnostic::warning(Code::W0002, span(loaded), message)
                .label("this pointer comes out of the other argument")
                .also(span(from), "it may lead back into this")
                .help(format!("if it can, {help}"));
        }
        let (message, label) = match overlap {
            Overlap::Part if second_is_longer => ("overlapping memory", "this is a part of it"),
            Overlap::Part => ("overlapping memory", "this contains it"),
            _ => ("the same memory", "passed again here"),
        };
        Diagnostic::error(Code::E0317, span(second), format!("two arguments of `{name}` lead to {message}"))
            .label(label)
            .also(span(first), "first passed here")
            .help(format!("if this is meant, {help}"))
    }
}
