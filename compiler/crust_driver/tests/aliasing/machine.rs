//! Runs programs, and finds out whether they keep the promise of every `restrict`.

use std::collections::HashMap;

use crate::program::*;

#[derive(Clone, Debug)]
enum Value {
    Int(i32),
    Pointer(Pointer),
    /// `Maybe::None`
    Null,
    Struct(Vec<Value>),
}

#[derive(Clone, Debug)]
struct Pointer {
    cell: usize,
    /// How many cells a slice has.
    len: usize,
    /// The calls that got this pointer, or one that it was made from, as a parameter, and as which one.
    through: Vec<(usize, usize)>,
}

/// Why a program can't be used as it is.
#[derive(Debug)]
pub enum Stop {
    /// It breaks the promise of this parameter of a function.
    Overlap(usize, usize),
    /// It uses memory that doesn't exist (any more), or runs for too long. Comparing a pointer to such memory counts too:
    /// something else can be there now.
    Invalid,
}

/// How a call has used a cell.
#[derive(Default)]
struct Uses {
    /// A bit for each parameter that it was through.
    params: u32,
    elsewhere: bool,
    changed: bool,
}

struct Call {
    id: usize,
    function: usize,
    uses: HashMap<usize, Uses>,
}

pub struct Machine<'a> {
    test: &'a Test,
    /// `None` after the end of a variable.
    cells: Vec<Option<Value>>,
    calls: Vec<Call>,
    call_count: usize,
    steps: usize,
    output: String,
}

/// The variables of a call, by the numbers of their first cells.
type Vars = Vec<usize>;

const HOLD_CELL: usize = NUMBERS + OBJECTS * 7;
const LINK_CELL: usize = HOLD_CELL + 1;

fn object_cell(index: usize) -> usize {
    NUMBERS + index * 7
}

fn pointer_to(cell: usize) -> Value {
    Value::Pointer(Pointer { cell, len: 1, through: Vec::new() })
}

impl<'a> Machine<'a> {
    /// What a test prints.
    pub fn run(test: &'a Test) -> Result<String, Stop> {
        let mut cells: Vec<_> = (0..NUMBERS).map(|index| Value::Int(index as i32 + 10)).collect();
        for index in 0..OBJECTS {
            let n = index as i32 * 10;
            cells.extend([Value::Int(n + 20), Value::Int(n + 21), pointer_to(index * 2)]);
            cells.push(pointer_to(object_cell((index + 1) % OBJECTS)));
            cells.extend((22..25).map(|number| Value::Int(n + number)));
        }
        cells.extend([pointer_to(0), pointer_to(object_cell(0))]);
        let cells = cells.into_iter().map(Some).collect();
        let mut machine =
            Self { test, cells, calls: Vec::new(), call_count: 0, steps: 0, output: String::new() };
        machine.block(&test.calls, &mut vec![usize::MAX; test.vars], 3)?;
        machine.finish()?;
        Ok(machine.output)
    }

    fn put(&mut self, number: i32) {
        self.output.push((97 + (number & 15)) as u8 as char);
    }

    fn finish(&mut self) -> Result<(), Stop> {
        let mix = |sum: i32, number: i32| (sum * 31 + number) & 65535;
        let place = |value: &Option<Value>, first: usize, size: usize, count: usize| match value {
            Some(Value::Pointer(pointer)) => {
                let index = pointer.cell.wrapping_sub(first);
                if index.is_multiple_of(size) && index / size < count { (index / size) as i32 } else { 99 }
            }
            value => panic!("{value:?} is no pointer"),
        };
        let number = |value| place(value, 0, 1, NUMBERS);
        let object = |value| place(value, NUMBERS, 7, OBJECTS);
        let mut sum = mix(mix(0, number(&self.cells[HOLD_CELL])), object(&self.cells[LINK_CELL]));
        for (index, cell) in self.cells[..HOLD_CELL].iter().enumerate() {
            let part = if index < NUMBERS { 0 } else { (index - NUMBERS) % 7 };
            sum = mix(
                sum,
                match cell {
                    Some(Value::Int(value)) => *value,
                    cell if part == P.0 => number(cell),
                    cell => object(cell),
                },
            );
        }
        for shift in [0, 4, 8, 12] {
            self.put(sum >> shift);
        }
        self.output.push('\n');
        Ok(())
    }

    /// Notes for every call that is running how it uses a cell, and checks the promises.
    fn touch(&mut self, cell: usize, through: &[(usize, usize)], changes: bool) -> Result<(), Stop> {
        for call in &mut self.calls {
            let uses = call.uses.entry(cell).or_default();
            match through.iter().find(|(id, _)| *id == call.id) {
                Some((_, param)) => uses.params |= 1 << param,
                None => uses.elsewhere = true,
            }
            uses.changed |= changes;
            if !uses.changed {
                continue;
            }
            if !uses.elsewhere && uses.params.count_ones() == 1 {
                continue;
            }
            let restrict = &self.test.functions[call.function].restrict;
            let mut broken =
                (0..restrict.len()).filter(|param| uses.params & (1 << param) != 0 && restrict[*param]);
            if let Some(first) = broken.next() {
                // Any of them would do.
                let param = broken.next().filter(|_| self.steps.is_multiple_of(2)).unwrap_or(first);
                return Err(Stop::Overlap(call.function, param));
            }
        }
        Ok(())
    }

    fn read(&mut self, pointer: &Pointer, ty: Ty) -> Result<Value, Stop> {
        let mut parts = Vec::with_capacity(ty.cells());
        for cell in pointer.cell..pointer.cell + ty.cells() {
            self.touch(cell, &pointer.through, false)?;
            parts.push(self.cells[cell].clone().ok_or(Stop::Invalid)?);
        }
        Ok(if ty.cells() == 1 { parts.remove(0) } else { Value::Struct(parts) })
    }

    fn write(&mut self, pointer: &Pointer, value: Value) -> Result<(), Stop> {
        let parts = match value {
            Value::Struct(parts) => parts,
            value => vec![value],
        };
        for (cell, part) in (pointer.cell..).zip(parts) {
            self.touch(cell, &pointer.through, true)?;
            let place = &mut self.cells[cell];
            *place = Some(place.take().map(|_| part).ok_or(Stop::Invalid)?);
        }
        Ok(())
    }

    /// Makes a variable.
    fn declare(&mut self, value: Value) -> usize {
        let first = self.cells.len();
        match value {
            Value::Struct(parts) => self.cells.extend(parts.into_iter().map(Some)),
            value => self.cells.push(Some(value)),
        }
        first
    }

    fn int(&mut self, value: &Expr, vars: &Vars) -> Result<i32, Stop> {
        match self.value(value, Ty::Int, vars)? {
            Value::Int(value) => Ok(value),
            value => panic!("{value:?} is no number"),
        }
    }

    fn pointer(&mut self, value: &Expr, ty: Ty, vars: &Vars) -> Result<Pointer, Stop> {
        match self.value(value, ty, vars)? {
            Value::Pointer(pointer) => Ok(pointer),
            value => panic!("{value:?} is no pointer"),
        }
    }

    fn value(&mut self, value: &Expr, ty: Ty, vars: &Vars) -> Result<Value, Stop> {
        Ok(match value {
            Expr::Const(value) => Value::Int(*value),
            Expr::Load(place) => {
                let place = self.place(place, vars)?;
                self.read(&place, ty)?
            }
            Expr::Add(left, right) => Value::Int((self.int(left, vars)? + self.int(right, vars)?) & 1023),
            Expr::AddressOf(place) => Value::Pointer(self.place(place, vars)?),
            Expr::Moved(pointer) | Expr::ThroughNumber(pointer) | Expr::ThroughDistance(pointer) => {
                self.value(pointer, ty, vars)?
            }
            Expr::Compare(_, ty, pointers) => {
                let left = self.pointer(&pointers[0], *ty, vars)?;
                let right = self.pointer(&pointers[1], *ty, vars)?;
                if self.cells[left.cell].is_none() || self.cells[right.cell].is_none() {
                    return Err(Stop::Invalid);
                }
                Value::Int((left.cell != right.cell).into())
            }
            Expr::Choose(condition, values) => {
                let which = self.int(condition, vars)? & 1;
                self.value(&values[which as usize], ty, vars)?
            }
            Expr::Rest(slice, from) => {
                let slice = self.pointer(slice, Ty::Slice, vars)?;
                let len = slice.len.checked_sub(*from).ok_or(Stop::Invalid)?;
                Value::Pointer(Pointer { cell: slice.cell + from, len, ..slice })
            }
            Expr::SomeNumbers(from, to) => {
                Value::Pointer(Pointer { cell: *from, len: to - from, through: Vec::new() })
            }
            Expr::All(object) => {
                let object = self.pointer(object, Ty::Object, vars)?;
                Value::Pointer(Pointer { cell: object.cell + ALL, len: 3, ..object })
            }
            Expr::Some(pointer) => self.value(pointer, Ty::Pointer, vars)?,
            Expr::None => Value::Null,
            Expr::Small(parts) => Value::Struct(vec![
                self.value(&parts[0], Ty::Pointer, vars)?,
                self.value(&parts[1], Ty::Int, vars)?,
            ]),
        })
    }

    /// The address of a place. A variable is through none of the parameters.
    fn place(&mut self, place: &Place, vars: &Vars) -> Result<Pointer, Stop> {
        let known = |cell| Ok(Pointer { cell, len: 1, through: Vec::new() });
        match place {
            Place::Var(var) => known(vars[*var]),
            Place::VarField(var, field) => known(vars[*var] + field.0),
            Place::Deref(pointer) => self.pointer(pointer, Ty::Pointer, vars),
            Place::Field(object, field) => {
                let object = self.pointer(object, Ty::Object, vars)?;
                Ok(Pointer { cell: object.cell + field.0, ..object })
            }
            Place::Element(object, at) => {
                let (object, at) = (self.pointer(object, Ty::Object, vars)?, self.int(at, vars)?);
                Ok(Pointer { cell: object.cell + ALL + (at & 1) as usize, ..object })
            }
            Place::Item(slice, at) => {
                let (slice, at) = (self.pointer(slice, Ty::Slice, vars)?, (self.int(at, vars)? & 1) as usize);
                if at >= slice.len {
                    return Err(Stop::Invalid);
                }
                Ok(Pointer { cell: slice.cell + at, len: 1, ..slice })
            }
            Place::Number(at) | Place::Known(at) => known(*at),
            Place::Object(at) | Place::KnownObject(at) => known(object_cell(*at)),
            Place::Hold => known(HOLD_CELL),
            Place::Link => known(LINK_CELL),
        }
    }

    /// Runs a block, and ends its variables. `limit` is the last parameter of the function.
    fn block(&mut self, block: &[Stmt], vars: &mut Vars, limit: i32) -> Result<(), Stop> {
        let first = self.cells.len();
        for stmt in block {
            self.statement(stmt, vars, limit)?;
        }
        self.cells[first..].fill(None);
        Ok(())
    }

    fn statement(&mut self, stmt: &Stmt, vars: &mut Vars, limit: i32) -> Result<(), Stop> {
        self.steps += 1;
        if self.steps > 5_000 {
            return Err(Stop::Invalid);
        }
        match stmt {
            Stmt::Let(var, ty, value) => {
                let value = self.value(value, *ty, vars)?;
                vars[*var] = self.declare(value);
            }
            Stmt::Set(place, ty, value) => {
                let value = self.value(value, *ty, vars)?;
                let place = self.place(place, vars)?;
                self.write(&place, value)?;
            }
            Stmt::Put(value) => {
                let value = self.int(value, vars)?;
                self.put(value);
            }
            Stmt::If(condition, blocks) => {
                let which = self.int(condition, vars)? & 1;
                self.block(&blocks[which as usize], vars, limit)?;
            }
            Stmt::Repeat { counter, count, body, .. } => {
                vars[*counter] = self.declare(Value::Int(0));
                for round in 0..*count {
                    self.cells[vars[*counter]] = Some(Value::Int(round));
                    self.block(body, vars, limit)?;
                }
                // What comes after the loop can use the counter too.
                self.cells[vars[*counter]] = Some(Value::Int(*count));
            }
            Stmt::Match(value, var, body) => match self.value(value, Ty::Maybe, vars)? {
                Value::Null => {}
                value => {
                    vars[*var] = self.declare(value);
                    self.block(body, vars, limit)?;
                }
            },
            Stmt::Call { deeper: true, .. } if limit <= 0 => {}
            Stmt::Call { function, args, into, deeper } => {
                let args = self.args(*function, args, vars)?;
                let result = self.call(*function, args, if *deeper { limit - 1 } else { limit })?;
                if let Some(var) = into {
                    vars[*var] = self.declare(result);
                }
            }
        }
        Ok(())
    }

    fn args(&mut self, function: usize, args: &[Expr], vars: &Vars) -> Result<Vec<Value>, Stop> {
        let types = &self.test.functions[function].vars;
        args.iter().zip(types).map(|(arg, ty)| self.value(arg, *ty, vars)).collect()
    }

    fn call(&mut self, function: usize, args: Vec<Value>, limit: i32) -> Result<Value, Stop> {
        let called = &self.test.functions[function];
        self.call_count += 1;
        let id = self.call_count;
        self.calls.push(Call { id, function, uses: HashMap::new() });
        let first = self.cells.len();
        let mut vars = vec![usize::MAX; called.vars.len()];
        for (param, mut arg) in args.into_iter().enumerate() {
            if let Value::Pointer(pointer) = &mut arg {
                pointer.through.push((id, param));
            }
            vars[param] = self.declare(arg);
        }
        for stmt in &called.body {
            self.statement(stmt, &mut vars, limit)?;
        }
        let result = match &called.again {
            Some(args) if limit > 0 => {
                let args = self.args(function, args, &vars)?;
                self.call(function, args, limit - 1)?
            }
            _ => self.value(&called.result, called.ret, &vars)?,
        };
        self.cells[first..].fill(None);
        self.calls.pop();
        Ok(result)
    }
}
