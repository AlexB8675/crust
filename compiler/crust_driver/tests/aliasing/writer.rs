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
}

impl Writer {
    /// Writes a few functions and calls of them. They may break any rule.
    pub fn test(seed: u64) -> Test {
        let mut random = Random(seed);
        let count = 2 + random.below(3);
        let signatures = (0..count).map(|_| {
            let params = (0..2 + random.below(3)).map(|_| PASSED[random.below(16) % 7]).chain([Ty::Int]);
            let rets = [Ty::Int, Ty::Int, Ty::Pointer, Ty::Object, Ty::Large];
            (params.collect(), rets[random.below(rets.len())])
        });
        let signatures = signatures.collect();
        let (vars, visible, fixed) = (Vec::new(), Vec::new(), Vec::new());
        let mut writer =
            Self { random, signatures, current: 0, params: 0, vars, visible, fixed, is_quiet: false };
        let functions = (0..count).map(|index| writer.function(index)).collect();
        writer.enter(count, Vec::new());
        writer.is_quiet = false;
        let calls = (0..3).map(|_| {
            let function = count - 1 - writer.random.below(2);
            let args = writer.args(function);
            Stmt::Call { function, args, into: None, deeper: false }
        });
        Test { functions, calls: calls.collect() }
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
        let count = 4 + self.random.below(6);
        let body = (0..count).flat_map(|_| self.statements(2)).collect();
        let result = self.value(ret, 2);
        let alias = (0..self.params).map(|_| self.one_in(6)).collect();
        Function { params: self.params, vars: std::mem::take(&mut self.vars), alias, ret, body, result }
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

    fn statements(&mut self, depth: usize) -> Vec<Stmt> {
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
        let before = self.declare(Ty::Int);
        out.push(match self.random.below(2) {
            0 => Stmt::Let(before, Ty::Int, Expr::Load(first.clone())),
            _ => Stmt::Let(before, Ty::Int, Expr::Const(self.random.below(100) as i32)),
        });
        if self.one_in(2) {
            out.push(Stmt::Set(first.clone(), Ty::Int, Expr::Const(self.random.below(100) as i32)));
        }
        out.push(Stmt::Set(second, Ty::Int, self.value(Ty::Int, 1)));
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
        match self.random.below(8) {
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
            17 => Stmt::If(self.value(Ty::Int, 1), [self.block(depth), self.block(depth)]),
            18..20 => {
                let visible = self.visible.len();
                let counter = self.declare(Ty::Int);
                self.fixed.push(counter);
                let body = self.block(depth);
                self.visible.truncate(visible);
                Stmt::Repeat(counter, 2 + self.random.below(5) as i32, body)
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
                0 => Expr::Const(self.random.below(100) as i32),
                1..5 => Expr::Add(self.pointer(Ty::Int, less), self.pointer(Ty::Int, less)),
                5 if let Some(var) = self.var(Ty::Large, true) => Expr::Load(Place::VarField(var, A)),
                6 if let Some(var) = self.var(Ty::Small, true) => Expr::Load(Place::VarField(var, SMALL_N)),
                _ => Expr::Load(self.int_place(less)),
            },
            Ty::Pointer => match choice {
                0..3 => Expr::Load(Place::Field(self.pointer(Ty::Object, less), P)),
                3 if !self.is_quiet => Expr::Load(Place::Hold),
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
        let (number, object) = (self.random.below(NUMBERS), self.random.below(OBJECTS));
        match ty {
            Ty::Int => Expr::Const(number as i32),
            Ty::Pointer => Expr::AddressOf(Place::Number(number)),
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
