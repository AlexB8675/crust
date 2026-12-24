//! Finds out where pointers come from, so that code generation knows through which parameters memory is used.
//!
//! See the section about origins in `docs/compiler/mir.md`.

use std::collections::VecDeque;

use crust_resolve::FnId;
use crust_source::{Id, IdVec};
use crust_typeck::{Layouts, Type, TypeId, Types, ValueKind};
use rustc_hash::FxHashMap;

use crate::bit_set::BitSet;
use crate::mir::*;

/// Where the pointers in a value can come from.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Origin {
    /// The parameters that they can be, or that they can be calculated from. See [`param_bit`].
    pub params: BitSet,
    /// Whether they can also come from memory, a number, a variable or a global variable.
    pub elsewhere: bool,
}

/// The number of a parameter in a set. A function with too many of them has one number for all of the last ones.
pub fn param_bit(index: usize) -> usize {
    index.min(BitSet::LIMIT - 1)
}

impl Origin {
    pub const ELSEWHERE: Self = Self { params: BitSet::EMPTY, elsewhere: true };
    const ANYWHERE: Self = Self { params: BitSet::FULL, elsewhere: true };

    /// Adds everything in `other`, and returns whether anything was new.
    fn union(&mut self, other: &Self) -> bool {
        let is_new = other.elsewhere && !self.elsewhere;
        self.elsewhere |= other.elsewhere;
        self.params.union(&other.params) || is_new
    }
}

/// The memory that a place is in, by how to get there.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Region {
    /// A slot of the function itself.
    Local,
    /// What the pointers in a slot lead to.
    Behind(Slot),
    /// What pointers in other memory lead to.
    Far,
}

impl Region {
    /// The memory that a pointer leads to which is in this memory, or in `slot` if that is where it is.
    pub fn behind(self, slot: Slot) -> Self {
        match self {
            Region::Local => Region::Behind(slot),
            Region::Behind(_) | Region::Far => Region::Far,
        }
    }
}

impl Body {
    /// The memory that a place is in.
    pub fn region(&self, place: Place) -> Region {
        let derefs = self.steps(place).iter().filter(|step| **step == Projection::Deref);
        derefs.fold(Region::Local, |region, _| region.behind(place.slot))
    }
}

/// What callers have to know about how a function uses pointers.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Summary {
    /// The parameters whose pointers can be in memory while the function runs or afterwards, or become a number.
    pub escapes: BitSet,
    /// The parameters whose pointers can be in the result.
    pub returns: BitSet,
    /// Where the pointers come from through which the function uses memory. A function that does more than use memory
    /// counts as one that uses memory elsewhere, so that calls to it stay in order.
    pub touches: Origin,
    /// Where the pointers come from that can become a number: by a conversion, as the difference of two pointers, or
    /// because their bytes in memory can be read as something else.
    pub numbers: Origin,
}

impl Summary {
    /// Nothing is known about functions from C. LLVM doesn't know them either, so it can't replace a number that they
    /// make, which is the only thing that `numbers` is for.
    const FROM_C: Self = Self {
        escapes: BitSet::FULL,
        returns: BitSet::FULL,
        touches: Origin::ANYWHERE,
        numbers: Origin { params: BitSet::EMPTY, elsewhere: false },
    };
}

/// The summaries of some functions, and of all that they call.
#[derive(Default)]
pub struct Summaries {
    known: FxHashMap<FnId, Summary>,
}

impl Summaries {
    /// Works out the summaries of these functions, and of all that they call.
    pub fn compute(program: &Program, types: &Types, layouts: &Layouts, functions: &[FnId]) -> Self {
        let calls = CallGraph::new(program, functions);
        // Every function starts with an empty summary, which can only grow. That settles functions that call each
        // other too.
        let mut summaries = Self::default();
        for id in &calls.callees_first {
            let is_from_c = program.fns[*id].body.is_none();
            summaries.known.insert(*id, if is_from_c { Summary::FROM_C } else { Summary::default() });
        }
        let mut waiting: VecDeque<_> = calls.callees_first.iter().copied().collect();
        let mut is_waiting: IdVec<FnId, _> = program.fns.iter().map(|_| true).collect();
        while let Some(id) = waiting.pop_front() {
            is_waiting[id] = false;
            let Some(body) = &program.fns[id].body else { continue };
            let summary = Origins::compute(body, &summaries, types, layouts).summary();
            if summary != summaries[id] {
                summaries.known.insert(id, summary);
                for caller in &calls.callers[&id] {
                    if !std::mem::replace(&mut is_waiting[*caller], true) {
                        waiting.push_back(*caller);
                    }
                }
            }
        }
        summaries
    }
}

impl std::ops::Index<FnId> for Summaries {
    type Output = Summary;

    fn index(&self, id: FnId) -> &Summary {
        &self.known[&id]
    }
}

/// Which functions call each other.
struct CallGraph {
    /// Each function comes after those that it calls, except where they call each other in a circle.
    callees_first: Vec<FnId>,
    callers: FxHashMap<FnId, Vec<FnId>>,
}

impl CallGraph {
    fn new(program: &Program, functions: &[FnId]) -> Self {
        let mut graph = Self { callees_first: Vec::new(), callers: FxHashMap::default() };
        for id in functions {
            if graph.callers.contains_key(id) {
                continue;
            }
            graph.callers.insert(*id, Vec::new());
            // A chain of calls can be too long for a recursive function.
            let mut path = vec![(*id, callees(&program.fns[*id]))];
            while let Some((caller, callees)) = path.last_mut() {
                let caller = *caller;
                let Some(callee) = callees.pop() else {
                    graph.callees_first.push(caller);
                    path.pop();
                    continue;
                };
                let is_new = !graph.callers.contains_key(&callee);
                graph.callers.entry(callee).or_default().push(caller);
                if is_new {
                    path.push((callee, self::callees(&program.fns[callee])));
                }
            }
        }
        graph
    }
}

/// Every function that is called, once.
fn callees(function: &Function) -> Vec<FnId> {
    let blocks = function.body.iter().flat_map(|body| body.blocks.iter());
    let mut callees: Vec<_> = blocks
        .filter_map(|block| match block.terminator.kind {
            TerminatorKind::Call { callee, .. } => Some(callee),
            _ => None,
        })
        .collect();
    callees.sort_unstable();
    callees.dedup();
    callees
}

/// Where the pointers in a function come from. This holds for the whole function, in whatever order its statements run.
pub struct Origins<'a> {
    body: &'a Body,
    summaries: &'a Summaries,
    types: &'a Types,
    layouts: &'a Layouts,
    nodes: IdVec<Node, Origin>,
}

crust_source::define_id!(
    /// Something that holds pointers, all of which have the same [`Origin`]: a slot with the same number, or, after
    /// those, all other memory. That includes slots whose address is taken, so parameters in there have escaped. The
    /// last one stands for all numbers that are made from pointers.
    struct Node
);

impl<'a> Origins<'a> {
    pub fn compute(body: &'a Body, summaries: &'a Summaries, types: &'a Types, layouts: &'a Layouts) -> Self {
        let mut nodes: IdVec<Node, _> = body.slots.iter().map(|_| Origin::default()).collect();
        for index in 0..body.param_count as usize {
            nodes[Node::from_index(index + 1)].params.insert(param_bit(index));
        }
        nodes.push(Origin::ELSEWHERE);
        nodes.push(Origin::default());
        let mut flow = Flow { origins: Self { body, summaries, types, layouts, nodes }, edges: Vec::new() };
        // A pointer can come back from a number in a way that nobody sees.
        flow.edges.push((flow.origins.numbers(), flow.origins.memory()));
        for block in body.blocks.iter() {
            block.statements.iter().for_each(|statement| flow.statement(&statement.kind));
            flow.terminator(&block.terminator.kind);
        }
        flow.spread()
    }

    /// Where the pointers come from through which this memory is used. `None` for a slot of the function itself.
    pub fn of_access(&self, region: Region) -> Option<Origin> {
        match region {
            Region::Local => None,
            Region::Behind(slot) => Some(self.nodes[Node::from(slot)]),
            Region::Far => Some(self.nodes[self.memory()]),
        }
    }

    /// Where the pointers come from through which a call uses memory, both for its arguments and while it runs.
    pub fn of_call(&self, callee: FnId, args: &[Operand], target: Place) -> Origin {
        let touches = self.summaries[callee].touches;
        let mut origin = if touches.elsewhere { self.nodes[self.memory()] } else { Origin::default() };
        for (index, arg) in args.iter().enumerate() {
            if touches.params.contains(param_bit(index)) {
                origin.union(&self.of_value(arg));
            }
            // The function reads such an argument from memory of the caller, and writes such a result there.
            origin.elsewhere |= self.is_in_memory(self.body.type_of(arg, self.types));
        }
        origin.elsewhere |= self.is_in_memory(self.body.place_type(target, self.types));
        origin
    }

    pub fn summary(&self) -> Summary {
        let mut touches = Origin::default();
        for block in self.body.blocks.iter() {
            for statement in &block.statements {
                self.touched_by_statement(&statement.kind, &mut touches);
            }
            self.touched_by_terminator(&block.terminator.kind, &mut touches);
        }
        let escapes = self.nodes[self.memory()].params;
        let returns = self.nodes[Node::from(Slot::RETURN)].params;
        Summary { escapes, returns, touches, numbers: self.nodes[self.numbers()] }
    }

    fn touched_by_statement(&self, statement: &StatementKind, touches: &mut Origin) {
        match statement {
            StatementKind::Assign { target, value } => {
                self.touched_by_place(*target, touches);
                value.for_each_operand(|operand| self.touched_by_operand(operand, touches));
                match value {
                    Rvalue::VariantOf(place) => self.touched_by_place(*place, touches),
                    // This only uses the pointers on the way.
                    Rvalue::AddressOf(place) => {
                        let steps = self.body.steps(*place);
                        if let Some(last) = steps.iter().rposition(|step| *step == Projection::Deref) {
                            let path = Path { len: last as u32, ..place.path };
                            self.touched_by_place(Place { path, ..*place }, touches);
                        }
                    }
                    Rvalue::TextEqual(left, right) => {
                        touches.union(&self.of_value(left));
                        touches.union(&self.of_value(right));
                    }
                    Rvalue::IsCharStart { text, .. } => {
                        touches.union(&self.of_value(text));
                    }
                    _ => {}
                }
            }
            StatementKind::SetVariant { target, .. } => self.touched_by_place(*target, touches),
            StatementKind::Declare(_) | StatementKind::Read(_) | StatementKind::Change(_) => {}
        }
    }

    fn touched_by_terminator(&self, terminator: &TerminatorKind, touches: &mut Origin) {
        terminator.for_each_operand(|operand| self.touched_by_operand(operand, touches));
        match terminator {
            TerminatorKind::Call { callee, args, target, .. } => {
                self.touched_by_place(*target, touches);
                touches.union(&self.of_call(*callee, args, *target));
            }
            // They write a message and end the program.
            TerminatorKind::Assert { .. } | TerminatorKind::Panic(_) => touches.elsewhere = true,
            _ => {}
        }
    }

    fn touched_by_operand(&self, operand: &Operand, touches: &mut Origin) {
        if let Operand::Copy(place) = operand {
            self.touched_by_place(*place, touches);
        }
    }

    /// Adds the origins of a place and of the pointers on the way to it.
    fn touched_by_place(&self, place: Place, touches: &mut Origin) {
        let mut region = Region::Local;
        for _ in self.body.steps(place).iter().filter(|step| **step == Projection::Deref) {
            region = region.behind(place.slot);
            if let Some(origin) = self.of_access(region) {
                touches.union(&origin);
            }
        }
    }

    /// Where the pointers in a value come from.
    fn of_value(&self, value: &Operand) -> Origin {
        match value {
            _ if !self.has_pointers(self.body.type_of(value, self.types)) => Origin::default(),
            Operand::Copy(place) => self.nodes[self.node_of(*place)],
            _ => Origin::ELSEWHERE,
        }
    }

    /// What holds the pointers in a place.
    fn node_of(&self, place: Place) -> Node {
        match self.body.region(place) {
            Region::Local => place.slot.into(),
            Region::Behind(_) | Region::Far => self.memory(),
        }
    }

    fn memory(&self) -> Node {
        Node::from_index(self.body.slots.len())
    }

    fn numbers(&self) -> Node {
        Node::from_index(self.body.slots.len() + 1)
    }

    /// Whether functions get and return values with this type through memory.
    fn is_in_memory(&self, ty: TypeId) -> bool {
        self.layouts.of(ty).value == ValueKind::Memory
    }

    fn has_pointers(&self, ty: TypeId) -> bool {
        self.layouts.of(ty).has_pointers
    }

    /// The type behind a pointer or a slice. An array counts as one of its values.
    fn target(&self, ty: TypeId) -> Option<TypeId> {
        let mut target = match self.types.get(ty) {
            Type::Pointer { to, .. } => to,
            Type::Slice { of, .. } => of,
            Type::Str => TypeId::U8,
            _ => return None,
        };
        while let Type::Array { of, .. } = self.types.get(target) {
            target = of;
        }
        Some(target)
    }

    /// Whether there can be pointers in the memory behind a pointer. A number could lead to anything.
    fn leads_to_pointers(&self, ty: TypeId) -> bool {
        self.target(ty).is_none_or(|target| self.has_pointers(target))
    }

    /// Whether the bytes of a pointer in memory can be read as a number after this conversion: it is written through
    /// one of the two pointers, and read through the other one.
    fn shows_bytes(&self, from: TypeId, to: TypeId) -> bool {
        let (old, new) = (self.target(from), self.target(to));
        new.is_some() && old != new && (self.leads_to_pointers(from) || self.leads_to_pointers(to))
    }
}

impl From<Slot> for Node {
    fn from(slot: Slot) -> Self {
        Self::from_index(slot.index())
    }
}

/// Follows pointers through a function.
struct Flow<'a> {
    /// What is known without looking at the statements.
    origins: Origins<'a>,
    /// Pointers get from the first node to the second one.
    edges: Vec<(Node, Node)>,
}

impl<'a> Flow<'a> {
    fn statement(&mut self, statement: &StatementKind) {
        let StatementKind::Assign { target, value } = statement else { return };
        let origins = &self.origins;
        let (body, types) = (origins.body, origins.types);
        let (memory, numbers) = (origins.memory(), origins.numbers());
        let to = origins.node_of(*target);
        match value {
            Rvalue::Cast(operand, ty) => {
                let from = body.type_of(operand, types);
                if origins.shows_bytes(from, *ty) {
                    self.edges.push((memory, numbers));
                }
                match (origins.has_pointers(from), origins.has_pointers(*ty)) {
                    (true, false) => self.value(operand, numbers),
                    (false, true) => self.edges.push((memory, to)),
                    _ => self.value(operand, to),
                }
            }
            Rvalue::Distance(left, right) => [left, right].iter().for_each(|side| self.value(side, numbers)),
            Rvalue::Use(value)
            | Rvalue::Repeat(value, _)
            | Rvalue::Pointer(value)
            | Rvalue::Offset { pointer: value, .. }
            | Rvalue::Slice { pointer: value, .. } => self.value(value, to),
            Rvalue::AddressOf(place) => match body.region(*place) {
                Region::Local => {
                    self.origins.nodes[to].elsewhere = true;
                    // Whoever has the address can read and change what is in there.
                    self.edges.extend([(place.slot.into(), memory), (memory, place.slot.into())]);
                }
                Region::Behind(slot) => self.edges.push((slot.into(), to)),
                Region::Far => self.edges.push((memory, to)),
            },
            Rvalue::AddressOfGlobal(_) => {
                // Pointers in there can come from a conversion that isn't in any function.
                if origins.leads_to_pointers(body.place_type(*target, types)) {
                    self.edges.push((memory, numbers));
                }
                self.origins.nodes[to].elsewhere = true;
            }
            Rvalue::Unary(..)
            | Rvalue::Binary(..)
            | Rvalue::Overflows(..)
            | Rvalue::VariantOf(_)
            | Rvalue::Len(_)
            | Rvalue::TextEqual(..)
            | Rvalue::IsCharStart { .. } => {}
        }
    }

    fn terminator(&mut self, terminator: &TerminatorKind) {
        let TerminatorKind::Call { callee, args, target, .. } = terminator else { return };
        let summary = self.origins.summaries[*callee];
        let (memory, numbers) = (self.origins.memory(), self.origins.numbers());
        if summary.numbers.elsewhere {
            self.edges.push((memory, numbers));
        }
        let returns_pointers =
            self.origins.has_pointers(self.origins.body.place_type(*target, self.origins.types));
        let target = self.origins.node_of(*target);
        if returns_pointers {
            self.edges.push((memory, target));
        }
        for (index, arg) in args.iter().enumerate() {
            if summary.escapes.contains(param_bit(index)) {
                self.value(arg, memory);
            }
            if summary.numbers.params.contains(param_bit(index)) {
                self.value(arg, numbers);
            }
            if returns_pointers && summary.returns.contains(param_bit(index)) {
                self.value(arg, target);
            }
        }
    }

    /// Notes that the pointers in a value get to a node.
    fn value(&mut self, value: &Operand, to: Node) {
        match value {
            _ if !self.origins.has_pointers(self.origins.body.type_of(value, self.origins.types)) => {}
            Operand::Copy(place) => self.edges.push((self.origins.node_of(*place), to)),
            _ => {
                let origin = self.origins.of_value(value);
                self.origins.nodes[to].union(&origin);
            }
        }
    }

    /// Follows the edges until nothing changes. A node is visited again only when its origin has grown.
    fn spread(mut self) -> Origins<'a> {
        self.edges.sort_unstable();
        self.edges.dedup();
        let nodes = &mut self.origins.nodes;
        // The edges of node `n` start at `starts[n]`.
        let mut starts = vec![0; nodes.len() + 1];
        self.edges.iter().for_each(|(from, _)| starts[from.index() + 1] += 1);
        (1..starts.len()).for_each(|index| starts[index] += starts[index - 1]);

        let mut waiting: VecDeque<_> = nodes.iter_enumerated().map(|(node, _)| node).collect();
        let mut is_waiting: IdVec<Node, _> = nodes.iter().map(|_| true).collect();
        while let Some(from) = waiting.pop_front() {
            is_waiting[from] = false;
            let origin = nodes[from];
            for (_, to) in &self.edges[starts[from.index()]..starts[from.index() + 1]] {
                if nodes[*to].union(&origin) && !std::mem::replace(&mut is_waiting[*to], true) {
                    waiting.push_back(*to);
                }
            }
        }
        self.origins
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{Built, RELEASE, built};

    const ITEMS: &str = "
        struct N { value: i32, next: *N, at: *i32 }
        struct S { a: *i32, n: i32 }
        struct Big { a: *i32, all: [i32; 9] }
        enum Maybe { None, Some(*i32) }
        static mut NUMBER: i32 = 0;
        static mut HOLD: *i32 = &NUMBER;
        static mut WORD: usize = 0;
        static VIEW: **i32 = &WORD as **i32;
        extern \"C\" { fn c(a: *i32); fn make() -> *i32; }
        fn same(q: *N) -> *N { q }
        fn hold(a: *i32) { HOLD = a; }
        fn get(s: S) -> *i32 { s.a }
        fn pick(a: *i32, s: S, b: *i32, first: bool) -> *i32 { if first { a } else { b } }
        impl N {
            fn count(*const self) -> i32 { self.value }
            fn follow(*const self) -> *N { self.next }
        }";

    fn summaries_of(built: &Built, name: &str) -> (FnId, Summaries) {
        let mut fns = built.program.fns.iter_enumerated();
        let (id, _) = fns.find(|(_, function)| function.full_name(&built.names) == name).unwrap();
        (id, Summaries::compute(&built.program, &built.typed.types, &built.typed.layouts, &[id]))
    }

    /// The names of the parameters in a set, then `elsewhere` if the origin includes that.
    fn describe(built: &Built, id: FnId, origin: &Origin) -> String {
        let body = built.program.fns[id].body.as_ref().unwrap();
        let params = body.slots.iter().skip(1).take(body.param_count as usize).enumerate();
        let params = params.filter(|(index, _)| origin.params.contains(param_bit(*index)));
        let names = params.map(|(_, decl)| built.names.get(decl.name.unwrap().name));
        names.chain(origin.elsewhere.then_some("elsewhere")).collect::<Vec<_>>().join(" ")
    }

    /// The origin of every access through a pointer in the function `f`, in the order of the statements. A statement
    /// reads before it writes, and what is on the way to a place comes before it.
    fn origins(source: &str) -> Vec<String> {
        let built = built(&format!("{ITEMS} {source}"), RELEASE);
        let (id, summaries) = summaries_of(&built, "f");
        let body = built.program.fns[id].body.as_ref().unwrap();
        let origins = Origins::compute(body, &summaries, &built.typed.types, &built.typed.layouts);
        let mut found = Vec::new();
        let mut visit = |place: Place| {
            let mut region = Region::Local;
            for _ in body.steps(place).iter().filter(|step| **step == Projection::Deref) {
                region = region.behind(place.slot);
                found.push(describe(&built, id, &origins.of_access(region).unwrap()));
            }
        };
        for id in body.reverse_postorder() {
            let block = &body.blocks[id];
            for statement in &block.statements {
                let StatementKind::Assign { target, value } = &statement.kind else { continue };
                value.for_each_operand(|operand| {
                    if let Operand::Copy(place) = operand {
                        visit(*place)
                    }
                });
                visit(*target);
            }
            let end = &block.terminator.kind;
            end.for_each_operand(|operand| {
                if let Operand::Copy(place) = operand {
                    visit(*place)
                }
            });
        }
        found
    }

    #[test]
    fn origins_of_pointers() {
        for (function, want) in [
            ("fn f(p: *i32) { *p = 1; }", vec!["p"]),
            ("fn f(p: *i32) { let r = p + 1; *r = 1; r[2] = 1; }", vec!["p", "p"]),
            ("fn f(p: *N) { let r = &p.value; *r = 1; let s = p as *i32; *s = 2; }", vec!["p", "p"]),
            ("fn f(p: *i32, q: *i32, c: bool) { let r = if c { p } else { q }; *r = 1; }", vec!["p q"]),
            ("fn f(p: *N) { p.next.value = 1; }", vec!["p", "elsewhere"]),
            ("fn f(p: *[i32], q: *i32) { p[0] = *q; let s = &p[1..]; s[0] = 1; }", vec!["q", "p", "p"]),
            (
                "fn f(p: *i32) { HOLD = p; *HOLD = 1; *p = 1; }",
                vec!["elsewhere", "elsewhere", "p elsewhere", "p"],
            ),
            ("fn f(p: *i32) { hold(p); *HOLD = 1; }", vec!["elsewhere", "p elsewhere"]),
            ("fn f(p: *N) { p.next.value = 1; c(p.at); }", vec!["p", "elsewhere", "p"]),
            (
                "fn f(p: *i32, q: *N) { c(p); q.next.value = 1; *make() = 1; }",
                vec!["q", "p elsewhere", "p elsewhere"],
            ),
            ("fn f(p: *i32, q: *N) { let r = same(q); r.value = 1; }", vec!["q elsewhere"]),
            ("fn f(p: *N) { p.count(); p.next.value = 1; }", vec!["p", "elsewhere"]),
            (
                "fn f(p: *N, q: *N) { p.follow().value = 1; q.next = p; p.follow().value = 1; }",
                vec!["p elsewhere", "q", "p elsewhere"],
            ),
            ("fn f(p: *N) { p.follow().value = 1; }", vec!["elsewhere"]),
            ("fn f(q: *i32) { let r = get(S { a: q, n: 1 }); *r = 1; }", vec!["q elsewhere"]),
            (
                "fn f(p: *i32, q: *i32, r: *i32) { *pick(p, S { a: q, n: 1 }, r, true) = 1; }",
                vec!["p r elsewhere"],
            ),
            ("fn f(q: *i32) { let r = *(&q); *r = 1; }", vec!["elsewhere", "q elsewhere"]),
            ("fn f(p: *i32) { let n = p as usize; *(n as *i32) = 1; }", vec!["p elsewhere"]),
            ("fn f(p: *i32) { *(4096 as *i32) = 1; c(p); }", vec!["p elsewhere"]),
            (
                "fn f(p: *i32, q: *i32) { let mut r = q; let rr = &r; *rr = p; *r = 1; *q = 1; }",
                vec!["elsewhere", "p q elsewhere", "q"],
            ),
            ("fn f(p: *i32) { let s = S { a: p, n: 1 }; *s.a = 1; }", vec!["p"]),
            ("fn f(p: *i32) { let a = [p, p]; let t = (1, a[0]); *t.1 = 1; }", vec!["p"]),
            ("fn f(s: S) { *s.a = s.n; }", vec!["s"]),
            (
                "fn f(maybe: Maybe) { match maybe { Maybe::Some(r) => *r = 1, Maybe::None => { } } }",
                vec!["maybe"],
            ),
            ("fn f(p: *i32) { let m = Maybe::Some(p); if let Maybe::Some(r) = m { *r = 1; } }", vec!["p"]),
            ("fn f(p: *i32, q: *S) { q.a = p; *q.a = 1; }", vec!["q", "q", "p elsewhere"]),
            ("fn f(p: *i32) { let mut x = 1; let r = &x; *r = *p; }", vec!["p", "elsewhere"]),
            (
                "fn f(p: *i32, q: *i32) { let mut a = p; let mut i = 0; while i < 2 { *a = 1; a = q; i += 1; } }",
                vec!["p q"],
            ),
        ] {
            assert_eq!(origins(function), want, "{function}");
        }
    }

    /// What becomes a number in the function `f`.
    fn numbers(source: &str) -> String {
        let built = built(&format!("{ITEMS} {source}"), RELEASE);
        let (id, summaries) = summaries_of(&built, "f");
        describe(&built, id, &summaries[id].numbers)
    }

    #[test]
    fn pointers_that_become_numbers() {
        for (function, want) in [
            ("fn f(a: *i32, b: *i32) -> usize { *b = 1; a as usize }", "a"),
            ("fn f(a: *i32, b: *i32, c: *i32) -> isize { a - b }", "a b"),
            ("fn f(a: *i32, b: *i32) -> bool { a == b || a < b }", ""),
            (
                "fn f(a: *i32, b: *i32) -> usize { same_number(b) } fn same_number(a: *i32) -> usize { a as usize }",
                "b",
            ),
            // A pointer that comes out of memory can be any that has escaped.
            ("fn f(a: *i32, b: **i32) -> usize { *b as usize }", "elsewhere"),
            ("fn f(a: *i32, b: **i32) -> usize { *b = a; *b as usize }", "a elsewhere"),
            (
                "fn f(a: *i32) -> usize { HOLD = a; held() } fn held() -> usize { HOLD as usize }",
                "a elsewhere",
            ),
            // The bytes of a pointer can be read as a number.
            ("fn f(a: *i32, b: *i32) -> usize { *(&a as *usize) }", "a elsewhere"),
            ("fn f(a: *i32, b: *i32) -> usize { let at = &a as usize; *(at as *usize) }", "a elsewhere"),
            ("fn f(a: *i32, b: *i32) -> *N { &a as *N }", "a elsewhere"),
            ("fn f(a: *i32) { let mut n = 1usize; *(&n as **i32) = a; }", "a elsewhere"),
            ("fn f(a: *i32) { *VIEW = a; }", "a elsewhere"),
            ("fn f(a: *i32) -> *const *i32 { &a as *const *i32 }", ""),
            ("fn f(a: *i32) -> **i32 { let at = [a, a]; &at as **i32 }", ""),
            ("fn f(a: *i32, b: *N) -> *u8 { b.at = a; a as *u8 }", ""),
            // LLVM can't see what C does with a pointer.
            ("fn f(a: *i32) { c(a); }", ""),
        ] {
            assert_eq!(numbers(function), want, "{function}");
        }
    }

    /// What escapes from the function `f`, what it returns, and what it touches.
    fn summary(source: &str) -> [String; 3] {
        let built = built(&format!("{ITEMS} {source}"), RELEASE);
        let (id, summaries) = summaries_of(&built, "f");
        let Summary { escapes, returns, touches, .. } = summaries[id];
        let params = |params| describe(&built, id, &Origin { params, elsewhere: false });
        [params(escapes), params(returns), describe(&built, id, &touches)]
    }

    #[test]
    fn summaries_of_functions() {
        for (function, want) in [
            ("fn f(a: *i32, b: *i32) { }", ["", "", ""]),
            ("fn f(a: *i32, b: *i32) -> *i32 { *b = 1; a }", ["", "a", "b"]),
            ("fn f(a: *i32, n: i32) -> i32 { let x = [n, 1]; x[0] }", ["", "", ""]),
            ("fn f(a: *i32) { HOLD = a; }", ["a", "", "elsewhere"]),
            ("fn f(a: *i32, b: *S) { b.a = a; }", ["a", "", "b"]),
            ("fn f(a: *i32) -> usize { a as usize }", ["a", "", ""]),
            ("fn f(a: *i32, b: *i32) -> isize { a - b }", ["a b", "", ""]),
            ("fn f(a: *i32, b: *i32) -> bool { a == b }", ["", "", ""]),
            ("fn f(a: *i32) { c(a); }", ["a", "", "a elsewhere"]),
            ("fn f(a: *i32) { make(); }", ["", "", "elsewhere"]),
            ("fn f(a: *i32) -> *i32 { hold(a); HOLD }", ["a", "a", "a elsewhere"]),
            ("fn f(a: *N, b: *N) -> *N { a.count(); same(b) }", ["", "b", "a"]),
            ("fn f(a: *N) -> *N { a.next.follow() }", ["", "", "a elsewhere"]),
            // The address of a field is no access, but finding it can be one.
            ("fn f(a: *N) -> *i32 { &a.value }", ["", "a", ""]),
            ("fn f(a: *N) -> *i32 { &a.next.value }", ["", "", "a"]),
            ("fn f(a: *N) -> *i32 { &a.next.next.value }", ["", "", "a elsewhere"]),
            // Checks and messages can end the program.
            ("fn f(a: *[i32], i: usize) -> i32 { a[i] }", ["", "", "a elsewhere"]),
            ("fn f(a: *i32) { panic!(\"no\"); }", ["", "", "elsewhere"]),
            ("fn f(a: str, b: str) -> bool { a == b }", ["", "", "a b"]),
            ("fn f(a: Maybe) -> bool { match a { Maybe::None => true, _ => false } }", ["", "", ""]),
            // These are passed through memory.
            ("fn f(a: *Big) { *a = big(*a); } fn big(a: Big) -> Big { a }", ["", "", "a elsewhere"]),
            ("fn f(a: Big) -> *i32 { *a.a = a.all[1]; a.a }", ["", "a", "a"]),
        ] {
            assert_eq!(summary(function), want, "{function}");
        }
    }

    #[test]
    fn functions_that_call_each_other() {
        let quiet = "fn f(a: *i32, b: *alias i32, n: i32) { if n > 0 { g(b, a, n - 1); } }";
        for (other, want) in [
            ("fn g(a: *i32, b: *i32, n: i32) { f(a, b, n); }", ["", "", ""]),
            ("fn g(a: *i32, b: *i32, n: i32) { *a = 1; f(a, a, n); }", ["", "", "b"]),
            ("fn g(a: *i32, b: *i32, n: i32) { *a = 1; f(a, b, n); }", ["", "", "a b"]),
            ("fn g(a: *i32, b: *i32, n: i32) { hold(a); f(a, b, n); }", ["a b", "", "a b elsewhere"]),
            ("fn g(a: *i32, b: *i32, n: i32) { hold(a); f(a, a, n); }", ["b", "", "b elsewhere"]),
        ] {
            assert_eq!(summary(&format!("{quiet} {other}")), want, "{other}");
            assert_eq!(summary(&format!("{other} {quiet}")), want, "{other}");
        }
        assert_eq!(
            summary("fn f(a: *N, n: i32) -> *N { if n > 0 { return f(a.next, n - 1); } a }"),
            ["", "a", "a elsewhere"]
        );
    }

    #[test]
    fn very_many_parameters_and_functions() {
        let params: Vec<_> = (0..1100).map(|index| format!("p{index}: *i32")).collect();
        let [escapes, returns, touches] =
            summary(&format!("fn f({}) -> *i32 {{ hold(p1050); *p1 = 1; p1022 }}", params.join(", ")));
        // The last ones have one number together.
        assert_eq!(escapes.split(' ').count(), 1100 - 1023);
        assert!(escapes.starts_with("p1023 p1024 ") && escapes.ends_with(" p1099"));
        assert_eq!((returns.as_str(), touches), ("p1022", format!("p1 {escapes} elsewhere")));

        // Each function calls the next one.
        let mut source = String::from("fn f(a: *i32) { f0(a); }");
        (0..20_000).for_each(|index| source += &format!("fn f{index}(a: *i32) {{ f{}(a); }}", index + 1));
        source += "fn f20000(a: *i32) { HOLD = a; }";
        assert_eq!(summary(&source), ["a", "", "a elsewhere"]);
    }
}
