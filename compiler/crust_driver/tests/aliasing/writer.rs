//! Writes random programs.

use crate::common::Random;
use crate::program::*;

pub struct Writer {
    random: Random,
    /// The types of all functions of the test.
    signatures: Vec<(Vec<Ty>, Ty)>,
    /// The number of the function.
    current: usize,
    params: usize,
    vars: Vec<Ty>,
    /// The variables that can be used here.
    visible: Vec<usize>,
    /// Those that are never changed: counters, and what an `if let` found. The same goes for parameters.
    fixed: Vec<usize>,
    /// The function only uses memory through its parameters, and prints nothing. Calls to such functions promise more.
    is_quiet: bool,
    /// The test only has one [`Self::small_function`].
    is_small: bool,
    /// The number and the object that pointers lead to more often than to others, so that comparing them finds equal ones.
    often: (usize, usize),
}

impl Writer {
    /// Writes a few functions and calls of them. They may break any rule.
    pub fn test(seed: u64) -> Test {
        let mut random = Random(seed);
        let is_small = random.below(3) == 0;
        let count = if is_small { 1 } else { 2 + random.below(3) };
        let signatures = (0..count).map(|_| {
            if is_small {
                let params = [Ty::Pointer, Ty::Pointer, Ty::Pointer, Ty::Int, Ty::Int];
                return (params[random.below(2)..].to_vec(), Ty::Int);
            }
            let params = (0..2 + random.below(3)).map(|_| PASSED[random.below(16) % 7]).chain([Ty::Int]);
            let rets = [Ty::Int, Ty::Int, Ty::Pointer, Ty::Object, Ty::Large];
            (params.collect(), rets[random.below(rets.len())])
        });
        let signatures = signatures.collect();
        let (vars, visible, fixed) = (Vec::new(), Vec::new(), Vec::new());
        let (current, params, is_quiet) = (0, 0, false);
        let often = (random.below(NUMBERS), random.below(OBJECTS));
        let mut writer =
            Self { random, signatures, current, params, vars, visible, fixed, is_quiet, is_small, often };
        let mut functions = Vec::new();
        for index in 0..count {
            functions.push(if is_small { writer.small_function(index) } else { writer.function(index) });
        }
        writer.enter(count, Vec::new());
        writer.is_quiet = false;
        let calls = (0..if is_small { 1 } else { 3 }).flat_map(|_| {
            let function = count - 1 - writer.random.below(count.min(2));
            if is_small || writer.one_in(2) {
                return writer.rounds(function);
            }
            let args = writer.args(function);
            vec![Stmt::Call { function, args, into: None, deeper: false }]
        });
        let calls = calls.collect();
        Test { functions, calls, vars: writer.vars.len() }
    }

    fn enter(&mut self, index: usize, params: Vec<Ty>) {
        self.current = index;
        self.params = params.len();
        // The last one is only for limiting recursion.
        self.visible = (0..params.len().saturating_sub(1)).collect();
        self.fixed.clear();
        self.vars = params;
    }

    fn function(&mut self, index: usize) -> Function {
        let (params, ret) = self.signatures[index].clone();
        self.enter(index, params);
        self.is_quiet = self.one_in(2);
        // LLVM sees more in a small function.
        let body = if self.one_in(3) {
            (0..1 + self.random.below(2)).flat_map(|_| self.short_statements()).collect()
        } else {
            (0..4 + self.random.below(6)).flat_map(|_| self.statements(2)).collect()
        };
        let again = self.one_in(4).then(|| self.reordered_params());
        let result = self.value(ret, 2);
        let restrict = (0..self.params).map(|_| !self.one_in(6)).collect();
        let vars = std::mem::take(&mut self.vars);
        Function { params: self.params, vars, restrict, ret, body, again, result }
    }

    /// An argument for the first round. For a small function it's a different one each time, since pointers that are often
    /// equal can't be `restrict`, and then nothing is promised.
    fn given(&mut self, ty: Ty) -> Expr {
        if self.is_small { self.simple_value(ty) } else { self.value(ty, 1) }
    }

    /// Only uses what its two or three pointers lead to. LLVM sees through all of it, so it does what it thinks it may.
    fn small_function(&mut self, index: usize) -> Function {
        let (params, ret) = self.signatures[index].clone();
        self.enter(index, params);
        let sum = self.declare(Ty::Int);
        let mut body = vec![Stmt::Let(sum, Ty::Int, Expr::Const(0))];
        for _ in 0..1 + self.random.below(3) {
            if self.one_in(4) {
                body.extend(self.changed_if_equal(sum));
                continue;
            }
            let statement = match self.one_in(3) {
                true => {
                    let condition = match self.one_in(2) {
                        true => self.compared_param(),
                        false => Expr::Load(Place::Var(self.params - 2)),
                    };
                    let blocks = [0, 1].map(|_| (0..2).map(|_| self.small_statement(sum)).collect());
                    Stmt::If(condition, blocks)
                }
                false => self.small_statement(sum),
            };
            body.push(statement);
        }
        let result = if self.one_in(2) { Expr::Load(Place::Var(sum)) } else { Expr::Load(self.behind()) };
        let again = self.one_in(3).then(|| self.reordered_params());
        let restrict = (0..self.params).map(|_| !self.one_in(4)).collect();
        let vars = std::mem::take(&mut self.vars);
        Function { params: self.params, vars, restrict, ret, body, again, result }
    }

    /// Compares one of the pointers of a small function with another one, or with something the compiler may know.
    fn compared_param(&mut self) -> Expr {
        let param = |writer: &mut Self| Expr::Load(Place::Var(writer.random.below(writer.params - 2)));
        let (left, right) =
            (param(self), if self.one_in(3) { param(self) } else { self.simple_value(Ty::Pointer) });
        self.compare(Ty::Pointer, left, right)
    }

    /// Changes a number, and again if its pointer is equal to another one. If LLVM then uses the other pointer in place of
    /// this one, but takes this one for the only way to the number, it misses the second change.
    fn changed_if_equal(&mut self, sum: usize) -> Vec<Stmt> {
        let param = self.random.below(self.params - 2);
        let pointer = || Expr::Load(Place::Var(param));
        let number = || Place::Deref(Box::new(pointer()));
        let known = Expr::AddressOf(Place::Known(self.often.0));
        let other = match self.random.below(5) {
            0 => Expr::Load(Place::Var(self.random.below(self.params - 2))),
            1 => {
                let condition = Expr::Load(Place::Var(self.params - 2));
                Expr::Choose(Box::new(condition), Box::new([pointer(), known]))
            }
            2 => Expr::Moved(Box::new(known)),
            _ => known,
        };
        let condition = self.compare(Ty::Pointer, pointer(), other);
        let [first, by] = [(); 2].map(|_| Expr::Const(self.random.below(100) as i32));
        let second = Expr::Add(Box::new(Expr::Load(number())), Box::new(by));
        let sums = Expr::Add(Box::new(Expr::Load(Place::Var(sum))), Box::new(Expr::Load(number())));
        let mut change = Stmt::If(condition, [vec![Stmt::Set(number(), Ty::Int, second)], Vec::new()]);
        if self.one_in(2) {
            // LLVM compares before the loop.
            let counter = self.declare(Ty::Int);
            self.fixed.push(counter);
            change = Stmt::Repeat { counter, count: 2, is_known: self.one_in(2), body: vec![change] };
        }
        vec![Stmt::Set(number(), Ty::Int, first), change, Stmt::Set(Place::Var(sum), Ty::Int, sums)]
    }

    fn compare(&mut self, ty: Ty, left: Expr, right: Expr) -> Expr {
        let comparisons =
            [Comparison::Equal, Comparison::NotLessOrGreater, Comparison::Called, Comparison::CalledWithBoth];
        let comparison = comparisons[self.random.below(4)];
        Expr::Compare(comparison, ty, Box::new(if self.one_in(2) { [left, right] } else { [right, left] }))
    }

    fn small_statement(&mut self, sum: usize) -> Stmt {
        let loaded = Box::new(Expr::Load(self.behind()));
        match self.random.below(4) {
            0 => Stmt::Set(self.behind(), Ty::Int, Expr::Const(self.random.below(100) as i32)),
            1 => {
                Stmt::Set(Place::Var(sum), Ty::Int, Expr::Add(Box::new(Expr::Load(Place::Var(sum))), loaded))
            }
            _ => {
                let place = self.behind();
                let other = if self.one_in(2) { Expr::Load(place.clone()) } else { Expr::Const(1) };
                Stmt::Set(place, Ty::Int, Expr::Add(loaded, Box::new(other)))
            }
        }
    }

    /// The number that one of the parameters leads to.
    fn behind(&mut self) -> Place {
        let pointer = Box::new(Expr::Load(Place::Var(self.random.below(self.params - 2))));
        Place::Deref(if self.one_in(2) { pointer } else { Box::new(Expr::Moved(pointer)) })
    }

    /// Arguments for a call of the function by itself: mostly its own parameters in another order.
    fn reordered_params(&mut self) -> Vec<Expr> {
        let types = self.signatures[self.current].0.clone();
        let args = types[..types.len() - 1].iter().map(|ty| {
            let same: Vec<_> = (0..types.len() - 1).filter(|param| types[*param] == *ty).collect();
            match self.one_in(4) {
                true => self.value(*ty, 1),
                false => Expr::Load(Place::Var(same[self.random.below(same.len())])),
            }
        });
        args.collect()
    }

    /// Calls a function several times. After each round, the pointers are exchanged or move on, so that one round uses
    /// what the last one has changed through another parameter.
    fn rounds(&mut self, function: usize) -> Vec<Stmt> {
        let types = self.signatures[function].0.clone();
        let types = &types[..types.len() - 1];
        let mut out = Vec::new();
        let visible = self.visible.len();
        let vars: Vec<_> = types
            .iter()
            .map(|ty| {
                let value = self.given(*ty);
                let var = self.declare(*ty);
                out.push(Stmt::Let(var, *ty, value));
                var
            })
            .collect();
        let counter = self.declare(Ty::Int);
        self.fixed.push(counter);
        let load = |var: usize| Expr::Load(Place::Var(var));
        let args = vars.iter().map(|var| load(*var)).collect();
        let ret = self.signatures[function].1;
        // The results are added up, so that they can't be left out.
        let (sum, into) = (self.declare(Ty::Int), self.declare(ret));
        out.push(Stmt::Let(sum, Ty::Int, Expr::Const(0)));
        let mut body = vec![Stmt::Call { function, args, into: Some(into), deeper: false }];
        if ret == Ty::Int {
            let both = Expr::Add(Box::new(load(sum)), Box::new(load(into)));
            body.push(Stmt::Set(Place::Var(sum), Ty::Int, both));
        }
        for (index, ty) in types.iter().enumerate() {
            let other = vars[index + 1..].iter().zip(&types[index + 1..]).find(|(_, other)| *other == ty);
            let (var, chance) = (vars[index], self.random.below(4));
            match (other, ty) {
                (_, Ty::Int) => body.push(Stmt::Set(Place::Var(var), *ty, load(counter))),
                (Some((other, _)), _) if chance > 0 => {
                    let kept = self.declare(*ty);
                    body.push(Stmt::Let(kept, *ty, load(var)));
                    body.push(Stmt::Set(Place::Var(var), *ty, load(*other)));
                    body.push(Stmt::Set(Place::Var(*other), *ty, load(kept)));
                }
                (_, Ty::Object) if chance > 0 => {
                    let next = Place::Field(Box::new(load(var)), NEXT);
                    body.push(Stmt::Set(Place::Var(var), *ty, Expr::Load(next)));
                }
                (_, Ty::Slice) if chance > 0 => {
                    body.push(Stmt::Set(Place::Var(var), *ty, Expr::Rest(Box::new(load(var)), 1)));
                }
                (_, Ty::Pointer) if chance > 0 => {
                    let values = Box::new([self.given(*ty), self.given(*ty)]);
                    let choice = Expr::Choose(Box::new(load(counter)), values);
                    body.push(Stmt::Set(Place::Var(var), *ty, choice));
                }
                _ => {}
            }
        }
        self.visible.truncate(visible);
        out.push(Stmt::Repeat { counter, count: 2 + self.random.below(5) as i32, is_known: false, body });
        let place = self.int_place(1);
        out.push(if self.is_quiet { Stmt::Set(place, Ty::Int, load(sum)) } else { Stmt::Put(load(sum)) });
        out
    }

    fn one_in(&mut self, chance: usize) -> bool {
        self.random.below(chance) == 0
    }

    fn declare(&mut self, ty: Ty) -> usize {
        self.vars.push(ty);
        self.visible.push(self.vars.len() - 1);
        self.vars.len() - 1
    }

    /// A variable with this type. Parameters are more likely than others.
    fn var(&mut self, ty: Ty, can_be_fixed: bool) -> Option<usize> {
        let can_change = |var: &usize| *var >= self.params && !self.fixed.contains(var);
        let fits = |var: &usize| self.vars[*var] == ty && (can_be_fixed || can_change(var));
        let fitting: Vec<_> = self.visible.iter().copied().filter(fits).collect();
        let params = fitting.iter().filter(|var| **var < self.params).count();
        match fitting.len() {
            0 => None,
            _ if params > 0 && self.one_in(2) => Some(fitting[self.random.below(params)]),
            count => Some(fitting[self.random.below(count)]),
        }
    }

    fn block(&mut self, depth: usize) -> Vec<Stmt> {
        let visible = self.visible.len();
        let count = 1 + self.random.below(4);
        let block = (0..count).flat_map(|_| self.statements(depth - 1)).collect();
        self.visible.truncate(visible);
        block
    }

    fn short_statements(&mut self) -> Vec<Stmt> {
        self.two_ways().unwrap_or_else(|| self.statements(1))
    }

    fn statements(&mut self, depth: usize) -> Vec<Stmt> {
        if self.current > 0 && depth > 0 && self.one_in(16) {
            let function = self.random.below(self.current);
            return self.rounds(function);
        }
        if self.one_in(4)
            && let Some(statements) = self.two_ways()
        {
            return statements;
        }
        match self.statement(depth) {
            // A quiet function can only show what it finds in memory.
            Stmt::Put(value) if self.is_quiet => vec![Stmt::Set(self.int_place(1), Ty::Int, value)],
            statement => vec![statement],
        }
    }

    /// Uses the same memory through a parameter and through a pointer that was made from it in some way.
    fn two_ways(&mut self) -> Option<Vec<Stmt>> {
        let types = [Ty::Pointer, Ty::Object, Ty::Slice, Ty::Double];
        let params: Vec<_> = (0..self.params).filter(|param| types.contains(&self.vars[*param])).collect();
        if params.is_empty() {
            return None;
        }
        let param = params[self.random.below(params.len())];
        let given = Box::new(Expr::Load(Place::Var(param)));
        let direct = match self.vars[param] {
            Ty::Pointer => Place::Deref(given),
            Ty::Object => Place::Field(given, A),
            Ty::Slice => Place::Item(given, Box::new(Expr::Const(0))),
            _ => Place::Deref(Box::new(Expr::Load(Place::Deref(given)))),
        };
        let mut out = Vec::new();
        let mut pointer = Expr::AddressOf(direct.clone());
        for _ in 0..1 + self.random.below(2) {
            pointer = self.detour(pointer, &mut out);
        }
        let other = Place::Deref(Box::new(pointer));
        let (first, second) = if self.one_in(2) { (direct, other) } else { (other, direct) };
        // If they are compared, LLVM can take one for the other.
        let compared = self.one_in(3).then(|| {
            let [left, right] = [&first, &second].map(|place| Expr::AddressOf(place.clone()));
            let right = if self.one_in(2) { right } else { self.simple_value(Ty::Pointer) };
            self.compare(Ty::Pointer, left, right)
        });
        let before = self.declare(Ty::Int);
        out.push(match self.random.below(2) {
            0 => Stmt::Let(before, Ty::Int, Expr::Load(first.clone())),
            _ => Stmt::Let(before, Ty::Int, Expr::Const(self.random.below(100) as i32)),
        });
        if self.one_in(2) {
            out.push(Stmt::Set(first.clone(), Ty::Int, Expr::Const(self.random.below(100) as i32)));
        }
        let change = Stmt::Set(second, Ty::Int, self.value(Ty::Int, 1));
        out.push(match compared {
            Some(condition) => Stmt::If(condition, [vec![change], Vec::new()]),
            None => change,
        });
        let after = self.declare(Ty::Int);
        out.push(Stmt::Let(after, Ty::Int, Expr::Load(first)));
        let sum =
            Expr::Add(Box::new(Expr::Load(Place::Var(before))), Box::new(Expr::Load(Place::Var(after))));
        out.push(if self.is_quiet { Stmt::Set(self.int_place(1), Ty::Int, sum) } else { Stmt::Put(sum) });
        Some(out)
    }

    /// The same pointer, or one that a function made of it, after it has been somewhere else.
    fn detour(&mut self, pointer: Expr, out: &mut Vec<Stmt>) -> Expr {
        let load = |var: usize| Box::new(Expr::Load(Place::Var(var)));
        match self.random.below(10) {
            8.. if !self.is_quiet => Expr::Moved(Box::new(pointer)),
            0 if self.one_in(2) => Expr::ThroughDistance(Box::new(pointer)),
            0 => Expr::ThroughNumber(Box::new(pointer)),
            1 if !self.is_quiet => {
                out.push(Stmt::Set(Place::Hold, Ty::Pointer, pointer));
                Expr::Load(Place::Hold)
            }
            1 | 2 => {
                let var = self.declare(Ty::Pointer);
                out.push(Stmt::Let(var, Ty::Pointer, pointer));
                let address = self.declare(Ty::Double);
                out.push(Stmt::Let(address, Ty::Double, Expr::AddressOf(Place::Var(var))));
                Expr::Load(Place::Deref(load(address)))
            }
            3 => {
                let object = self.value(Ty::Object, 1);
                let place = Place::Field(Box::new(object), P);
                out.push(Stmt::Set(place.clone(), Ty::Pointer, pointer));
                Expr::Load(place)
            }
            4 => {
                let var = self.declare(Ty::Small);
                let parts = Box::new([pointer, Expr::Const(1)]);
                out.push(Stmt::Let(var, Ty::Small, Expr::Small(parts)));
                Expr::Load(Place::VarField(var, SMALL_P))
            }
            _ => self.detour_through_call(pointer, out),
        }
    }

    fn detour_through_call(&mut self, pointer: Expr, out: &mut Vec<Stmt>) -> Expr {
        let takes_it = |function: &usize| self.signatures[*function].0.contains(&Ty::Pointer);
        let functions: Vec<_> = (0..self.current).filter(takes_it).collect();
        if functions.is_empty() {
            return Expr::ThroughNumber(Box::new(pointer));
        }
        let function = functions[self.random.below(functions.len())];
        let (params, ret) = self.signatures[function].clone();
        let var = self.declare(Ty::Pointer);
        out.push(Stmt::Let(var, Ty::Pointer, pointer));
        let mut args = self.args(function);
        for (arg, _) in args.iter_mut().zip(&params).filter(|(_, ty)| **ty == Ty::Pointer) {
            if !self.one_in(3) {
                *arg = Expr::Load(Place::Var(var));
            }
        }
        let into = self.declare(ret);
        out.push(Stmt::Call { function, args, into: Some(into), deeper: false });
        match ret {
            Ty::Pointer => Expr::Load(Place::Var(into)),
            Ty::Object => Expr::Load(Place::Field(Box::new(Expr::Load(Place::Var(into))), P)),
            Ty::Large => Expr::Load(Place::VarField(into, P)),
            _ if self.is_quiet => Expr::Load(Place::Var(var)),
            _ => Expr::Load(Place::Hold),
        }
    }

    fn statement(&mut self, depth: usize) -> Stmt {
        match self.random.below(if depth > 0 { 24 } else { 17 }) {
            0..5 => Stmt::Set(self.int_place(2), Ty::Int, self.value(Ty::Int, 2)),
            5..9 => {
                let types = [Ty::Int, Ty::Int, Ty::Pointer, Ty::Pointer, Ty::Object, Ty::Slice, Ty::Double];
                let ty = match self.random.below(10) {
                    chance @ 0..7 => types[chance],
                    7 => Ty::Maybe,
                    8 => Ty::Small,
                    _ => Ty::Large,
                };
                let value = self.value(ty, 2);
                Stmt::Let(self.declare(ty), ty, value)
            }
            9..11 => {
                let ty = [Ty::Int, Ty::Pointer, Ty::Object][self.random.below(3)];
                match self.var(ty, false) {
                    Some(var) => Stmt::Set(Place::Var(var), ty, self.value(ty, 2)),
                    None => Stmt::Put(self.value(Ty::Int, 2)),
                }
            }
            11..14 => {
                let (place, ty) = match self.random.below(6) {
                    0 | 1 => (Place::Field(self.pointer(Ty::Object, 1), P), Ty::Pointer),
                    2 => (Place::Deref(self.pointer(Ty::Double, 1)), Ty::Pointer),
                    3 => (Place::Field(self.pointer(Ty::Object, 1), NEXT), Ty::Object),
                    4 if !self.is_quiet => (Place::Link, Ty::Object),
                    5 if !self.is_quiet => (Place::Hold, Ty::Pointer),
                    _ => (Place::Field(self.pointer(Ty::Object, 1), P), Ty::Pointer),
                };
                Stmt::Set(place, ty, self.value(ty, 2))
            }
            14 => Stmt::Set(Place::Deref(self.pointer(Ty::Object, 1)), Ty::Large, self.value(Ty::Large, 1)),
            15..17 => Stmt::Put(self.value(Ty::Int, 2)),
            17 => {
                let condition = if self.one_in(2) { self.value(Ty::Int, 1) } else { self.compared() };
                Stmt::If(condition, [self.block(depth), self.block(depth)])
            }
            18..20 => {
                let visible = self.visible.len();
                let counter = self.declare(Ty::Int);
                self.fixed.push(counter);
                let body = self.block(depth);
                self.visible.truncate(visible);
                let is_known = self.is_quiet || self.one_in(2);
                Stmt::Repeat { counter, count: 2 + self.random.below(5) as i32, is_known, body }
            }
            20 => {
                let value = self.value(Ty::Maybe, 1);
                let visible = self.visible.len();
                let var = self.declare(Ty::Pointer);
                self.fixed.push(var);
                let block = self.block(depth);
                self.visible.truncate(visible);
                Stmt::Match(value, var, block)
            }
            _ => {
                let deeper = self.current == 0 || self.one_in(2);
                let limit = if deeper { self.signatures.len() } else { self.current };
                let function = self.random.below(limit);
                let args = self.args(function);
                let ret = self.signatures[function].1;
                let into = (!deeper && !self.one_in(3)).then(|| self.declare(ret));
                Stmt::Call { function, args, into, deeper }
            }
        }
    }

    /// Whether two pointers are equal.
    fn compared(&mut self) -> Expr {
        let ty = if self.one_in(3) { Ty::Object } else { Ty::Pointer };
        let left = self.value(ty, 1);
        let right = if self.one_in(2) { self.value(ty, 1) } else { self.simple_value(ty) };
        self.compare(ty, left, right)
    }

    /// Everything but the last argument, which is a number.
    fn args(&mut self, function: usize) -> Vec<Expr> {
        let types = self.signatures[function].0.clone();
        types[..types.len() - 1].iter().map(|ty| self.value(*ty, 2)).collect()
    }

    fn int_place(&mut self, depth: usize) -> Place {
        match self.random.below(12) {
            0..4 => Place::Deref(self.pointer(Ty::Pointer, depth)),
            4..7 => Place::Field(self.pointer(Ty::Object, depth), if self.one_in(2) { A } else { B }),
            7 if self.is_quiet => Place::Element(self.pointer(Ty::Object, depth), Box::new(Expr::Const(1))),
            7 => Place::Element(self.pointer(Ty::Object, depth), self.index()),
            _ if self.is_quiet => Place::Deref(self.pointer(Ty::Pointer, depth)),
            8..11 => Place::Item(self.pointer(Ty::Slice, depth), self.index()),
            _ => Place::Number(self.random.below(NUMBERS)),
        }
    }

    fn index(&mut self) -> Box<Expr> {
        Box::new(match self.var(Ty::Int, true) {
            Some(var) if !self.one_in(3) => Expr::Load(Place::Var(var)),
            _ => Expr::Const(self.random.below(2) as i32),
        })
    }

    fn pointer(&mut self, ty: Ty, depth: usize) -> Box<Expr> {
        Box::new(self.value(ty, depth))
    }

    fn value(&mut self, ty: Ty, depth: usize) -> Expr {
        if (depth == 0 || !self.one_in(3))
            && let Some(var) = self.var(ty, true)
        {
            return Expr::Load(Place::Var(var));
        }
        let choice = self.random.below(12);
        if depth == 0 {
            return self.simple_value(ty);
        }
        let less = depth - 1;
        match ty {
            Ty::Int => match choice {
                0 if self.one_in(2) => self.compared(),
                0 => Expr::Const(self.random.below(100) as i32),
                1..5 => Expr::Add(self.pointer(Ty::Int, less), self.pointer(Ty::Int, less)),
                5 if let Some(var) = self.var(Ty::Large, true) => Expr::Load(Place::VarField(var, A)),
                6 if let Some(var) = self.var(Ty::Small, true) => Expr::Load(Place::VarField(var, SMALL_N)),
                _ => Expr::Load(self.int_place(less)),
            },
            Ty::Pointer => match choice {
                0..3 => Expr::Load(Place::Field(self.pointer(Ty::Object, less), P)),
                3 if !self.is_quiet => Expr::Load(Place::Hold),
                10 if !self.is_quiet => Expr::Moved(self.pointer(ty, less)),
                4 if self.one_in(2) => Expr::ThroughDistance(self.pointer(ty, less)),
                4 => Expr::ThroughNumber(self.pointer(ty, less)),
                5 => self.choose(ty, less),
                6 => Expr::Load(Place::Deref(self.pointer(Ty::Double, less))),
                7 if let Some(var) = self.var(Ty::Small, true) => Expr::Load(Place::VarField(var, SMALL_P)),
                8 if let Some(var) = self.var(Ty::Large, true) => Expr::Load(Place::VarField(var, P)),
                9 if let Some(var) = self.var(Ty::Int, false) => Expr::AddressOf(Place::Var(var)),
                _ => Expr::AddressOf(self.int_place(less)),
            },
            Ty::Object => match choice {
                0..4 => Expr::Load(Place::Field(self.pointer(ty, less), NEXT)),
                4 if !self.is_quiet => Expr::Load(Place::Link),
                5 => self.choose(ty, less),
                6 | 7 if let Some(var) = self.var(Ty::Large, false) => Expr::AddressOf(Place::Var(var)),
                _ => self.simple_value(ty),
            },
            Ty::Slice => match choice {
                0..4 => Expr::Rest(self.pointer(ty, less), 1),
                4..7 => Expr::All(self.pointer(Ty::Object, less)),
                7 => self.choose(ty, less),
                _ => self.simple_value(ty),
            },
            Ty::Maybe if choice > 0 => Expr::Some(self.pointer(Ty::Pointer, less)),
            Ty::Double => match choice {
                0..6 if let Some(var) = self.var(Ty::Pointer, false) => Expr::AddressOf(Place::Var(var)),
                6 => Expr::AddressOf(Place::Hold),
                _ => Expr::AddressOf(Place::Field(self.pointer(Ty::Object, less), P)),
            },
            Ty::Small => Expr::Small(Box::new([self.value(Ty::Pointer, less), self.value(Ty::Int, less)])),
            Ty::Large => Expr::Load(Place::Deref(self.pointer(Ty::Object, less))),
            Ty::Maybe => self.simple_value(ty),
        }
    }

    fn choose(&mut self, ty: Ty, depth: usize) -> Expr {
        Expr::Choose(self.pointer(Ty::Int, 0), Box::new([self.value(ty, depth), self.value(ty, depth)]))
    }

    /// A value that needs no other one.
    fn simple_value(&mut self, ty: Ty) -> Expr {
        let (mut number, mut object) = (self.random.below(NUMBERS), self.random.below(OBJECTS));
        if self.one_in(3) {
            (number, object) = self.often;
        }
        match ty {
            Ty::Int => Expr::Const(number as i32),
            Ty::Pointer if self.one_in(2) => Expr::AddressOf(Place::Known(number)),
            Ty::Pointer => Expr::AddressOf(Place::Number(number)),
            Ty::Object if self.one_in(2) => Expr::AddressOf(Place::KnownObject(object)),
            Ty::Object => Expr::AddressOf(Place::Object(object)),
            Ty::Slice => Expr::SomeNumbers(number / 2, number / 2 + 2 + object),
            Ty::Maybe => Expr::None,
            Ty::Double => Expr::AddressOf(Place::Hold),
            Ty::Small => {
                Expr::Small(Box::new([Expr::AddressOf(Place::Number(number)), Expr::Const(object as i32)]))
            }
            Ty::Large => Expr::Load(Place::Object(object)),
        }
    }
}
