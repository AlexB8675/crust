//! Finds out where pointers come from, so that code generation knows which parameters stand for memory of their own.
//!
//! See the section about origins in `docs/compiler/mir.md`.

use std::collections::VecDeque;

use crust_resolve::FnId;
use crust_source::{Id, IdVec};
use crust_typeck::{Layouts, TypeId, Types};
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
    const ELSEWHERE: Self = Self { params: BitSet::EMPTY, elsewhere: true };

    /// The only parameter that the pointers can come from. `None` if there is another possibility. If this parameter
    /// holds several pointers, they can still come from different ones of these.
    pub fn only_param(&self) -> Option<usize> {
        let mut params = self.params.iter();
        let only = params.next().filter(|_| !self.elsewhere && params.next().is_none());
        // The last number can stand for several parameters.
        only.filter(|param| *param != BitSet::LIMIT - 1)
    }

    /// Adds everything in `other`, and returns whether anything was new.
    fn union(&mut self, other: &Self) -> bool {
        let is_new = other.elsewhere && !self.elsewhere;
        self.elsewhere |= other.elsewhere;
        self.params.union(&other.params) || is_new
    }
}

/// What callers have to know about how a function uses pointers.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Summary {
    /// The parameters whose pointers LLVM can confuse with others that lead to the same address:
    ///
    /// - They can be in memory while the function runs or afterwards, or become a number. Memory can hold both: somebody
    ///   else may have a pointer to numbers that leads to the same place.
    /// - They are compared with a pointer that doesn't surely come from the same one.
    pub escapes: BitSet,
    /// The parameters whose pointers can be in the result.
    pub returns: BitSet,
}

impl Summary {
    /// Nothing is known about functions from C.
    const FROM_C: Self = Self { escapes: BitSet::FULL, returns: BitSet::FULL };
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
    types: &'a Types,
    layouts: &'a Layouts,
    nodes: IdVec<Node, Origin>,
}

crust_source::define_id!(
    /// Something that holds pointers, all of which have the same [`Origin`]: a slot with the same number, or, after
    /// those, all other memory. That includes slots whose address is taken, so parameters in there have escaped, and all
    /// numbers that are made from pointers.
    struct Node
);

impl<'a> Origins<'a> {
    pub fn compute(body: &'a Body, summaries: &Summaries, types: &'a Types, layouts: &'a Layouts) -> Self {
        let mut nodes: IdVec<Node, _> = body.slots.iter().map(|_| Origin::default()).collect();
        for index in 0..body.param_count as usize {
            nodes[Node::from_index(index + 1)].params.insert(param_bit(index));
        }
        nodes.push(Origin::ELSEWHERE);
        let mut flow = Flow { origins: Self { body, types, layouts, nodes }, summaries, edges: Vec::new() };
        for block in body.blocks.iter() {
            block.statements.iter().for_each(|statement| flow.statement(&statement.kind));
            flow.terminator(&block.terminator.kind);
        }
        flow.spread()
    }

    pub fn summary(&self) -> Summary {
        let mut escapes = self.nodes[self.memory()].params;
        let statements = self.body.blocks.iter().flat_map(|block| &block.statements);
        for statement in statements {
            if let StatementKind::Assign { value: Rvalue::Binary(op, left, right), .. } = &statement.kind
                && op.is_comparison()
            {
                let mut sides = self.of_value(left);
                sides.union(&self.of_value(right));
                // If both come from the same pointer, it doesn't matter which one is used.
                if !sides.only_param().is_some_and(|param| self.is_one_pointer(param)) {
                    escapes.union(&sides.params);
                }
            }
        }
        Summary { escapes, returns: self.nodes[Node::from(Slot::RETURN)].params }
    }

    /// Whether a parameter is a single pointer. A struct can hold several ones, and all of them have the same origin.
    fn is_one_pointer(&self, param: usize) -> bool {
        self.layouts.pointer(self.body.slots[Slot::from_index(param + 1)].ty, self.types).is_some()
    }

    /// Where the pointers in a value come from.
    pub fn of_value(&self, value: &Operand) -> Origin {
        match value {
            _ if !self.has_pointers(self.body.type_of(value, self.types)) => Origin::default(),
            Operand::Copy(place) => self.nodes[self.node_of(*place)],
            _ => Origin::ELSEWHERE,
        }
    }

    /// What holds the pointers in a place.
    fn node_of(&self, place: Place) -> Node {
        if self.pointers_to(place) == 0 { place.slot.into() } else { self.memory() }
    }

    /// How many pointers have to be followed to get to a place.
    fn pointers_to(&self, place: Place) -> usize {
        self.body.steps(place).iter().filter(|step| **step == Projection::Deref).count()
    }

    fn memory(&self) -> Node {
        Node::from_index(self.body.slots.len())
    }

    fn has_pointers(&self, ty: TypeId) -> bool {
        self.layouts.of(ty).has_pointers
    }
}

impl From<Slot> for Node {
    fn from(slot: Slot) -> Self {
        Self::from_index(slot.index())
    }
}

/// Follows pointers through a function.
struct Flow<'a, 's> {
    /// What is known without looking at the statements.
    origins: Origins<'a>,
    summaries: &'s Summaries,
    /// Pointers get from the first node to the second one.
    edges: Vec<(Node, Node)>,
}

impl<'a> Flow<'a, '_> {
    fn statement(&mut self, statement: &StatementKind) {
        let StatementKind::Assign { target, value } = statement else { return };
        let origins = &self.origins;
        let (body, types) = (origins.body, origins.types);
        let memory = origins.memory();
        let to = origins.node_of(*target);
        match value {
            Rvalue::Cast(operand, ty) => {
                let from = body.type_of(operand, types);
                match (origins.has_pointers(from), origins.has_pointers(*ty)) {
                    // A pointer can come back from a number in a way that nobody sees.
                    (true, false) => self.value(operand, memory),
                    (false, true) => self.edges.push((memory, to)),
                    _ => self.value(operand, to),
                }
            }
            Rvalue::Distance(left, right) => [left, right].iter().for_each(|side| self.value(side, memory)),
            Rvalue::Use(value)
            | Rvalue::Repeat(value, _)
            | Rvalue::Pointer(value)
            | Rvalue::Offset { pointer: value, .. }
            | Rvalue::Slice { pointer: value, .. } => self.value(value, to),
            Rvalue::AddressOf(place) => match origins.pointers_to(*place) {
                0 => {
                    self.origins.nodes[to].elsewhere = true;
                    // Whoever has the address can read and change what is in there.
                    self.edges.extend([(place.slot.into(), memory), (memory, place.slot.into())]);
                }
                1 => self.edges.push((place.slot.into(), to)),
                _ => self.edges.push((memory, to)),
            },
            Rvalue::AddressOfGlobal(_) => self.origins.nodes[to].elsewhere = true,
            Rvalue::Unary(..)
            | Rvalue::Next(_)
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
        let summary = self.summaries[*callee];
        let memory = self.origins.memory();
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
        struct Pair { a: *i32, b: *i32 }
        enum Both { None, Some(*i32, *i32) }
        enum Maybe { None, Some(*i32) }
        static mut NUMBER: i32 = 0;
        static mut HOLD: *i32 = &NUMBER;
        static mut WORD: usize = 0;
        static VIEW: **i32 = &WORD as **i32;
        extern \"C\" { fn c(a: *i32); fn make() -> *i32; }
        fn see(p: *i32) { }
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
        let (id, _) = fns.find(|(_, function)| function.path == name).unwrap();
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

    /// The origin of every argument for `see` in the function `f`.
    fn origins(source: &str) -> Vec<String> {
        let built = built(&format!("{ITEMS} {source}"), RELEASE);
        let (id, summaries) = summaries_of(&built, "f");
        let body = built.program.fns[id].body.as_ref().unwrap();
        let origins = Origins::compute(body, &summaries, &built.typed.types, &built.typed.layouts);
        let calls =
            body.reverse_postorder().into_iter().filter_map(|id| match &body.blocks[id].terminator.kind {
                TerminatorKind::Call { callee, args, .. } if built.program.fns[*callee].path == "see" => {
                    Some(args)
                }
                _ => None,
            });
        calls.map(|args| describe(&built, id, &origins.of_value(&args[0]))).collect()
    }

    #[test]
    fn origins_of_pointers() {
        for (function, want) in [
            ("fn f(p: *i32) { see(p); }", vec!["p"]),
            ("fn f(p: *i32) { let r = p + 1; see(r); see(&r[2]); }", vec!["p", "p"]),
            ("fn f(p: *N) { let r = &p.value; see(r); let s = p as *i32; see(s); }", vec!["p", "p"]),
            ("fn f(p: *i32, q: *i32, c: bool) { let r = if c { p } else { q }; see(r); }", vec!["p q"]),
            (
                "fn f(p: *N) { see(p.at); see(&p.next.value); see(&p.value); }",
                vec!["elsewhere", "elsewhere", "p"],
            ),
            ("fn f(p: *[i32], q: *i32) { p[0] = *q; let s = &p[1..]; see(&s[0]); }", vec!["p"]),
            ("fn f(p: *i32) { HOLD = p; see(HOLD); see(p); }", vec!["p elsewhere", "p"]),
            ("fn f(p: *i32) { hold(p); see(HOLD); }", vec!["p elsewhere"]),
            ("fn f(p: *N) { see(&p.next.value); c(p.at); see(p.at); }", vec!["elsewhere", "elsewhere"]),
            ("fn f(p: *i32, q: *N) { c(p); see(&q.next.value); see(make()); }", vec!["p elsewhere"; 2]),
            ("fn f(p: *i32, q: *N) { let r = same(q); see(&r.value); }", vec!["q elsewhere"]),
            ("fn f(p: *N) { p.count(); see(&p.next.value); }", vec!["elsewhere"]),
            (
                "fn f(p: *N, q: *N) { see(&p.follow().value); q.next = p; see(&q.value); }",
                vec!["p elsewhere", "q"],
            ),
            ("fn f(p: *N) { see(&p.follow().value); }", vec!["elsewhere"]),
            ("fn f(q: *i32) { let r = get(S { a: q, n: 1 }); see(r); }", vec!["q elsewhere"]),
            (
                "fn f(p: *i32, q: *i32, r: *i32) { see(pick(p, S { a: q, n: 1 }, r, true)); }",
                vec!["p r elsewhere"],
            ),
            ("fn f(q: *i32) { let r = *(&q); see(r); see(q); }", vec!["q elsewhere"; 2]),
            ("fn f(p: *i32) { let n = p as usize; see(n as *i32); }", vec!["p elsewhere"]),
            ("fn f(p: *i32) { see(4096 as *i32); c(p); }", vec!["p elsewhere"]),
            ("fn f(p: *i32) { let s = S { a: p, n: 1 }; see(s.a); }", vec!["p"]),
            ("fn f(p: *i32) { let a = [p, p]; let t = (1, a[0]); see(t.1); }", vec!["p"]),
            ("fn f(s: S) { see(s.a); }", vec!["s"]),
            ("fn f(m: Maybe) { match m { Maybe::Some(r) => see(r), Maybe::None => { } } }", vec!["m"]),
            ("fn f(p: *i32) { let m = Maybe::Some(p); if let Maybe::Some(r) = m { see(r); } }", vec!["p"]),
            ("fn f(p: *i32, q: *S) { q.a = p; see(q.a); }", vec!["p elsewhere"]),
            ("fn f(p: *i32) { let mut x = 1; see(&x); }", vec!["elsewhere"]),
            (
                "fn f(p: *i32, q: *i32) { let mut a = p; let mut i = 0; while i < 2 { see(a); a = q; i += 1; } }",
                vec!["p q"],
            ),
        ] {
            assert_eq!(origins(function), want, "{function}");
        }
    }

    /// What escapes from the function `f`, and what it returns.
    fn summary(source: &str) -> [String; 2] {
        let built = built(&format!("{ITEMS} {source}"), RELEASE);
        let (id, summaries) = summaries_of(&built, "f");
        let Summary { escapes, returns } = summaries[id];
        [escapes, returns].map(|params| describe(&built, id, &Origin { params, elsewhere: false }))
    }

    #[test]
    fn summaries_of_functions() {
        for (function, want) in [
            ("fn f(a: *i32, b: *i32) { }", ["", ""]),
            ("fn f(a: *i32, b: *i32) -> *i32 { *b = 1; a }", ["", "a"]),
            ("fn f(a: *i32, n: i32) -> i32 { let x = [n, 1]; x[0] }", ["", ""]),
            ("fn f(a: *i32) { HOLD = a; }", ["a", ""]),
            ("fn f(a: *i32, b: *S) { b.a = a; }", ["a", ""]),
            ("fn f(a: *i32) { c(a); }", ["a", ""]),
            ("fn f(a: *i32) { make(); }", ["", ""]),
            ("fn f(a: *i32) -> *i32 { hold(a); HOLD }", ["a", "a"]),
            ("fn f(a: *N, b: *N) -> *N { a.count(); same(b) }", ["", "b"]),
            ("fn f(a: *N) -> *N { a.next.follow() }", ["", ""]),
            ("fn f(a: *N) -> *i32 { &a.value }", ["", "a"]),
            ("fn f(a: *N) -> *i32 { &a.next.value }", ["", ""]),
            ("fn f(a: *[i32], i: usize) -> i32 { a[i] }", ["", ""]),
            // This compares what they lead to.
            ("fn f(a: str, b: str) -> bool { a == b }", ["", ""]),
            ("fn f(a: Maybe) -> bool { match a { Maybe::None => true, _ => false } }", ["", ""]),
        ] {
            assert_eq!(summary(function), want, "{function}");
        }
    }

    /// The bytes of whatever gets to memory can be read as a number, by whoever has another pointer to it.
    #[test]
    fn pointers_that_can_become_numbers_escape() {
        for (function, want) in [
            ("fn f(a: *i32, b: *i32) -> usize { *b = 1; a as usize }", "a"),
            ("fn f(a: *i32, b: *i32, c: *i32) -> isize { a - b }", "a b"),
            (
                "fn f(a: *i32, b: *i32) -> usize { same_number(b) } fn same_number(a: *i32) -> usize { a as usize }",
                "b",
            ),
            ("fn f(a: *i32, b: **i32) -> usize { *b as usize }", ""),
            ("fn f(a: *i32, b: **i32) { *b = a; }", "a"),
            ("fn f(a: *i32, b: S) { *b.a = 1; }", ""),
            ("fn f(a: *i32, b: *i32) -> usize { *(&a as *usize) }", "a"),
            ("fn f(a: *i32) { let mut n = 1usize; *(&n as **i32) = a; }", "a"),
            ("fn f(a: *i32) { *VIEW = a; }", "a"),
            ("fn f(a: *i32) { let at = (1, [a, a]); *at.1[0] = 1; }", ""),
        ] {
            assert_eq!(summary(function)[0], want, "{function}");
        }
    }

    /// After `p == q`, LLVM can use one in place of the other.
    #[test]
    fn pointers_that_are_compared_escape() {
        for (function, want) in [
            ("fn f(a: *i32, b: *i32, c: *i32) -> bool { a == b }", "a b"),
            ("fn f(a: *i32, b: *i32) -> bool { a + 1 <= b }", "a b"),
            ("fn f(a: *i32) -> bool { a != &NUMBER }", "a"),
            ("fn f(a: *i32, b: **i32) -> bool { a == *b }", "a"),
            ("fn f(a: *N) -> bool { &a.value == a.at }", "a"),
            ("fn f(a: *i32) -> bool { a == 0 as *i32 }", "a"),
            (
                "fn f(a: *i32) -> bool { equal(&NUMBER, a) } fn equal(a: *i32, b: *i32) -> bool { a == b }",
                "a",
            ),
            ("fn f(a: *i32, b: *i32) -> bool { let c = if *b > 0 { a } else { b }; c == a }", "a b"),
            ("fn f(a: *i32, n: i32) -> *i32 { if n > 0 && f(a, n - 1) == a { return a; } a }", "a"),
            // Two pointers in one parameter don't have to be the same.
            (
                "fn f(a: *i32) -> bool { equal(Pair { a, b: &NUMBER }) } fn equal(s: Pair) -> bool { s.a == s.b }",
                "a",
            ),
            (
                "fn f(a: *i32, b: *i32) -> bool { equal((a, b)) } fn equal(s: (*i32, *i32)) -> bool { s.0 < s.1 }",
                "a b",
            ),
            (
                "fn f(a: *i32, b: *i32) -> bool { equal([a, b]) } fn equal(s: [*i32; 2]) -> bool { s[0] == s[1] }",
                "a b",
            ),
            (
                "fn f(a: *i32, b: *i32) -> bool { equal(Both::Some(a, b)) }
                fn equal(s: Both) -> bool { if let Both::Some(a, b) = s { a == b } else { false } }",
                "a b",
            ),
            (
                "fn f(a: *i32, b: *i32) -> bool { equal((a, b)) }
                fn equal(s: (*i32, *i32)) -> bool { let t = s; let (a, b) = t; let c = a + 1; c == b }",
                "a b",
            ),
            // These surely come from the same one.
            ("fn f(a: Maybe) -> bool { if let Maybe::Some(p) = a { p == p + 1 } else { false } }", ""),
            ("fn f(a: *i32) -> bool { a == a + 1 }", ""),
            (
                "fn f(a: *i32, n: usize) { let end = a + n; let mut p = a; while p != end { *p = 1; p = p + 1; } }",
                "",
            ),
            ("fn f(a: *[i32], n: usize) -> bool { &a[0] < &a[n] }", ""),
            // The example in docs/compiler/mir.md.
            ("fn f(p: *N, q: *N, r: *i32) -> bool { q.next = p; r == &q.next.value }", "p r"),
        ] {
            assert_eq!(summary(function)[0], want, "{function}");
        }
    }

    #[test]
    fn functions_that_call_each_other() {
        let quiet = "fn f(a: *i32, b: *i32, n: i32) { if n > 0 { g(b, a, n - 1); } }";
        for (other, want) in [
            ("fn g(a: *i32, b: *i32, n: i32) { f(a, b, n); }", ["", ""]),
            ("fn g(a: *i32, b: *i32, n: i32) { hold(a); f(a, b, n); }", ["a b", ""]),
            ("fn g(a: *i32, b: *i32, n: i32) { hold(a); f(a, a, n); }", ["b", ""]),
        ] {
            assert_eq!(summary(&format!("{quiet} {other}")), want, "{other}");
            assert_eq!(summary(&format!("{other} {quiet}")), want, "{other}");
        }
        assert_eq!(
            summary("fn f(a: *N, n: i32) -> *N { if n > 0 { return f(a.next, n - 1); } a }"),
            ["", "a"]
        );
    }

    #[test]
    fn very_many_parameters_and_functions() {
        let params: Vec<_> = (0..1100).map(|index| format!("p{index}: *i32")).collect();
        let head = format!("fn f({}) -> *i32", params.join(", "));
        let [escapes, returns] = summary(&format!("{head} {{ hold(p1050); p1022 }}"));
        // The last ones have one number together.
        assert_eq!(escapes.split(' ').count(), 1100 - 1023);
        assert!(escapes.starts_with("p1023 p1024 ") && escapes.ends_with(" p1099"));
        assert_eq!(returns, "p1022");
        assert_eq!(summary(&format!("{head} {{ let b = p1022 == p1022 + 1; p0 }}"))[0], "");
        assert_eq!(summary(&format!("{head} {{ let b = p1050 == p1051; p0 }}"))[0], escapes);

        // Each function calls the next one.
        let mut source = String::from("fn f(a: *i32) { f0(a); }");
        (0..20_000).for_each(|index| source += &format!("fn f{index}(a: *i32) {{ f{}(a); }}", index + 1));
        source += "fn f20000(a: *i32) { HOLD = a; }";
        assert_eq!(summary(&source), ["a", ""]);
    }
}
