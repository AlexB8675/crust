//! Writes random programs with structs, enums, tuples, arrays, slices, pointers, constants, methods and `match`.
//!
//! They are written once, with marks where Crust and Rust differ.

use std::fmt::Write;

use super::Random;

/// The marks, with what they are in Crust and in Rust. Earlier ones are replaced first.
///
/// A method with `SELF` can also use the global variable that it was called on. Rust doesn't allow that beside a `&mut`,
/// but the program in Rust is built without optimizations, so it does what is written.
const MARKS: [(&str, &str, &str); 8] = [
    ("PTR ALIAS ", "*alias ", "*mut "),
    ("PTR ", "*", "*mut "),
    ("ADDR ", "&", "&raw mut "),
    ("SELF", "*alias self", "&mut self"),
    ("FN ", "fn ", "unsafe fn "),
    ("COPY ", "", "#[derive(Clone, Copy)] "),
    // Rust follows no pointer to a slice by itself.
    ("«", "", "(*"),
    ("»", "", ")"),
];

/// Every value ends up in `SUM`, together with the order in which things happen.
const GIVEN: &str = "
static mut SUM: i64 = 0;
FN mix(n: i64) { SUM = (SUM * 31 + (n & 65535)) & 1099511627775; }
FN show(n: i64) { mix(n); mix(n >> 16); mix(n >> 32); }
FN seen(n: i32) -> i32 { mix(n as i64); n }
FN print() { let mut i = 0; while i < 10 { put(97 + ((SUM >> (i * 4)) & 15) as i32); i += 1; } put(10); }
";

#[derive(Clone, PartialEq, Debug)]
enum Type {
    /// A built-in type.
    Simple(&'static str),
    /// A struct or an enum, by its place in `Writer::named`.
    Named(usize),
    Tuple(Vec<Type>),
    Array(Box<Type>, usize),
    Pointer(Box<Type>),
    /// A slice whose length is known here.
    Slice(Box<Type>, usize),
}

const I32: Type = Type::Simple("i32");
const BOOL: Type = Type::Simple("bool");
const INTS: [&str; 4] = ["i32", "i64", "u8", "u16"];

impl Type {
    fn is_int(&self) -> bool {
        matches!(self, Type::Simple(name) if INTS.contains(name))
    }

    fn text(&self) -> String {
        match self {
            Type::Simple(name) => (*name).into(),
            Type::Named(index) => format!("T{index}"),
            Type::Tuple(parts) => format!("({})", list(parts.iter().map(Type::text))),
            Type::Array(of, len) => format!("[{}; {len}]", of.text()),
            Type::Pointer(to) => format!("PTR {}", to.text()),
            Type::Slice(of, _) => format!("PTR [{}]", of.text()),
        }
    }
}

fn list(parts: impl Iterator<Item = String>) -> String {
    parts.collect::<Vec<_>>().join(", ")
}

/// The fields of a struct or a variant, which have names or are in parentheses.
#[derive(Clone)]
struct Fields {
    have_names: bool,
    types: Vec<Type>,
}

impl Fields {
    fn name(&self, index: usize) -> String {
        if self.have_names { format!("f{index}") } else { index.to_string() }
    }

    fn declaration(&self) -> String {
        match self.types.len() {
            0 => String::new(),
            _ if self.have_names => {
                let fields = self.types.iter().enumerate().map(|(at, ty)| format!("f{at}: {}", ty.text()));
                format!(" {{ {} }}", list(fields))
            }
            _ => format!("({})", list(self.types.iter().map(Type::text))),
        }
    }

    /// The fields with something for each, as in a new value or a pattern. `order` is only for those with names.
    fn with(&self, parts: &[String], order: &[usize]) -> String {
        match self.types.len() {
            0 => String::new(),
            _ if self.have_names => {
                format!(" {{ {} }}", list(order.iter().map(|at| format!("f{at}: {}", parts[*at]))))
            }
            _ => format!("({})", parts.join(", ")),
        }
    }
}

enum Named {
    Struct(Fields),
    Enum(Vec<Fields>),
}

#[derive(Clone)]
struct Variable {
    name: String,
    ty: Type,
    mutable: bool,
}

struct Function {
    params: Vec<Type>,
    ret: Type,
    /// A function only calls those with a lower level, so that every program ends soon.
    level: usize,
}

/// The same program with this many functions, in Crust and in Rust. It starts with `run`, and needs a function `put` that prints a character.
///
/// No calculation in it fails, so everything runs.
pub fn program(random: Random, count: usize) -> [String; 2] {
    let program = Writer::program(random, count);
    [0, 1].map(|language| {
        let replaced = MARKS.iter().map(|(mark, crust, rust)| (mark, [crust, rust][language]));
        replaced.fold(program.clone(), |text, (mark, with)| text.replace(mark, with))
    })
}

struct Writer {
    random: Random,
    named: Vec<Named>,
    globals: Vec<Variable>,
    functions: Vec<Function>,
    level: usize,
    /// How many calls the current function can still get.
    calls: usize,
    variables: Vec<Variable>,
    names: usize,
}

impl Writer {
    fn program(random: Random, count: usize) -> String {
        let (named, globals, functions, variables) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut writer = Self { random, named, globals, functions, level: 0, calls: 0, variables, names: 0 };
        let mut out = String::from(GIVEN);
        for _ in 0..6 {
            out += &writer.declare_type();
        }
        for index in 0..6 {
            out += &writer.declare_global(index);
        }
        for index in 0..writer.named.len() {
            out += &writer.methods(index);
        }
        let mut calls = String::new();
        for index in 0..count {
            out += &writer.function(index);
            calls += &writer.call_from_main(index);
        }
        out + &format!("FN run() {{\n{calls}}}\n")
    }

    fn one_in(&mut self, chance: usize) -> bool {
        self.random.below(chance) == 0
    }

    fn new_name(&mut self) -> String {
        self.names += 1;
        format!("v{}", self.names)
    }

    // Declarations

    fn simple_type(&mut self) -> Type {
        Type::Simple(["i32", "i32", "i64", "u8", "u16", "bool", "f64", "char"][self.random.below(8)])
    }

    /// Any type but a pointer.
    fn any_type(&mut self, depth: usize) -> Type {
        match self.random.below(if depth == 0 { 7 } else { 10 }) {
            0..4 if !self.named.is_empty() => Type::Named(self.random.below(self.named.len())),
            7 => Type::Tuple((0..2 + self.random.below(2)).map(|_| self.any_type(depth - 1)).collect()),
            8 | 9 => Type::Array(Box::new(self.any_type(depth - 1)), 1 + self.random.below(4)),
            _ => self.simple_type(),
        }
    }

    fn fields(&mut self, count: usize) -> Fields {
        Fields { have_names: self.one_in(2), types: (0..count).map(|_| self.any_type(1)).collect() }
    }

    fn declare_type(&mut self) -> String {
        let index = self.named.len();
        if self.one_in(2) {
            let count = 1 + self.random.below(4);
            let fields = self.fields(count);
            let end = if fields.have_names { "" } else { ";" };
            let text = format!("COPY struct T{index}{}{end}\n", fields.declaration());
            self.named.push(Named::Struct(fields));
            return text;
        }
        let variants: Vec<_> = (0..1 + self.random.below(4))
            .map(|_| {
                let count = self.random.below(4);
                self.fields(count)
            })
            .collect();
        let all = variants.iter().enumerate().map(|(at, fields)| format!("V{at}{}", fields.declaration()));
        let text = format!("COPY enum T{index} {{ {} }}\n", list(all));
        self.named.push(Named::Enum(variants));
        text
    }

    fn declare_global(&mut self, index: usize) -> String {
        let (ty, mutable) = (self.any_type(2), index.is_multiple_of(2));
        let name = format!("{}{index}", if mutable { 'G' } else { 'C' });
        // Its value can't need any variable.
        let value = self.constant(&ty);
        let text =
            format!("{} {name}: {} = {value};\n", if mutable { "static mut" } else { "const" }, ty.text());
        self.globals.push(Variable { name, ty, mutable });
        text
    }

    /// Functions that show a value, that make something of it, and that change it.
    fn methods(&mut self, index: usize) -> String {
        let name = format!("T{index}");
        let shown = match &self.named[index] {
            Named::Struct(fields) => {
                let fields = fields.types.iter().enumerate();
                fields
                    .map(|(at, ty)| (format!("self.{}", self.struct_fields(index).name(at)), ty))
                    .fold(String::new(), |text, (place, ty)| text + &Self::show(&place, ty))
            }
            Named::Enum(variants) => {
                let arms = variants.iter().enumerate().map(|(at, fields)| {
                    let names: Vec<_> = (0..fields.types.len()).map(|field| format!("a{field}")).collect();
                    let order: Vec<_> = (0..names.len()).collect();
                    let shown: String =
                        names.iter().zip(&fields.types).map(|(name, ty)| Self::show(name, ty)).collect();
                    format!("{name}::V{at}{} => {{ mix({at}); {shown} }}\n", fields.with(&names, &order))
                });
                format!("match self {{ {} }}", arms.collect::<String>())
            }
        };
        // Methods call nothing, so none of them calls itself.
        (self.level, self.calls) = (0, 0);
        let this = Variable { name: "self".into(), ty: Type::Named(index), mutable: false };
        let number = Variable { name: "n".into(), ty: I32, mutable: false };
        self.variables = vec![this.clone(), number.clone()];
        let made = self.value(&Type::Named(index), 2);
        self.variables = vec![Variable { ty: Type::Pointer(Box::new(this.ty.clone())), ..this }, number];
        let changed = self.set();
        format!(
            "impl {name} {{
    FN show(self) {{ {shown} }}
    FN make(self, n: i32) -> {name} {{ {made} }}
    FN change(SELF, n: i32) {{\n{changed}    }}
}}\n"
        )
    }

    fn struct_fields(&self, index: usize) -> &Fields {
        match &self.named[index] {
            Named::Struct(fields) => fields,
            Named::Enum(_) => panic!("this is an enum"),
        }
    }

    /// Statements that show every part of a value.
    fn show(place: &str, ty: &Type) -> String {
        match ty {
            Type::Simple("f64") => format!("show(({place} * 64.0) as i64); "),
            Type::Simple(_) => format!("show({place} as i64); "),
            Type::Named(_) => format!("{place}.show(); "),
            Type::Tuple(parts) => {
                parts.iter().enumerate().map(|(at, ty)| Self::show(&format!("{place}.{at}"), ty)).collect()
            }
            Type::Array(of, len) => (0..*len).map(|at| Self::show(&format!("{place}[{at}]"), of)).collect(),
            Type::Pointer(to) => Self::show(&format!("(*{place})"), to),
            Type::Slice(of, len) => (0..*len).map(|at| Self::show(&format!("«{place}»[{at}]"), of)).collect(),
        }
    }

    fn function(&mut self, index: usize) -> String {
        self.level = index % 3;
        self.calls = 4;
        self.variables.clear();
        let mut params = Vec::new();
        for _ in 0..self.random.below(4) {
            params.push(self.any_type(1));
        }
        if self.one_in(2) {
            let to = self.any_type(1);
            // Only a part of the slices are as long as this.
            params.push(if self.one_in(3) {
                Type::Slice(Box::new(to), 2)
            } else {
                Type::Pointer(Box::new(to))
            });
        }
        let ret = self.any_type(2);
        let mut head = Vec::new();
        for ty in &params {
            let name = self.new_name();
            head.push(format!("{name}: {}", ty.text().replacen("PTR ", "PTR ALIAS ", 1)));
            self.variables.push(Variable { name, ty: ty.clone(), mutable: false });
        }
        let mut body = String::new();
        for _ in 0..3 {
            let ty = self.any_type(2);
            body += &self.variable(ty);
        }
        for _ in 0..3 + self.random.below(5) {
            body += &self.statement(2);
        }
        let shown =
            self.variables[params.len()..].iter().map(|variable| Self::show(&variable.name, &variable.ty));
        body += &format!("    {}\n", shown.collect::<String>());
        let result = self.value(&ret, 3);
        let text = format!("FN f{index}({}) -> {} {{\n{body}    {result}\n}}\n", head.join(", "), ret.text());
        self.functions.push(Function { params, ret, level: self.level });
        text
    }

    /// Calls a function and prints a line about it.
    fn call_from_main(&mut self, index: usize) -> String {
        self.variables.clear();
        let (params, ret) = (self.functions[index].params.clone(), self.functions[index].ret.clone());
        let (mut before, mut after, mut args) = (String::new(), String::new(), Vec::new());
        for ty in params {
            let name = self.new_name();
            let (given, address) = match &ty {
                Type::Pointer(to) => ((**to).clone(), format!("ADDR {name}")),
                Type::Slice(of, len) => (Type::Array(of.clone(), *len), format!("ADDR {name}[..]")),
                _ => (ty.clone(), name.clone()),
            };
            write!(before, "let mut {name}: {} = {}; ", given.text(), self.constant(&given)).unwrap();
            after += &Self::show(&name, &given);
            args.push(address);
        }
        let shown = Self::show("r", &ret);
        format!("    {{ {before}let r = f{index}({}); {shown}{after}print(); }}\n", args.join(", "))
    }

    // Values

    fn literal(&mut self, ty: &'static str) -> String {
        let number = self.random.below(100);
        match ty {
            "bool" => self.random.pick(&["true", "false"]).into(),
            "f64" => format!("{number}.{}", self.random.pick(&["0", "5", "25"])),
            "char" => format!("'{}'", self.random.pick(&["a", "b", "c", "x", "0", " "])),
            _ => number.to_string(),
        }
    }

    /// A value that consists only of literals.
    fn constant(&mut self, ty: &Type) -> String {
        match ty {
            Type::Simple(name) => self.literal(name),
            _ => self.new_value(ty, &mut |writer, ty| writer.constant(ty)),
        }
    }

    /// Puts a value with several parts together.
    fn new_value(&mut self, ty: &Type, part: &mut dyn FnMut(&mut Self, &Type) -> String) -> String {
        match ty {
            Type::Named(index) => {
                let (name, fields) = match &self.named[*index] {
                    Named::Struct(fields) => (format!("T{index}"), fields.clone()),
                    Named::Enum(variants) => {
                        let at = self.random.below(variants.len());
                        (format!("T{index}::V{at}"), variants[at].clone())
                    }
                };
                let mut order: Vec<_> = (0..fields.types.len()).collect();
                if !order.is_empty() {
                    let by = self.random.below(order.len());
                    order.rotate_left(by);
                }
                let parts: Vec<_> = fields.types.iter().map(|ty| part(self, ty)).collect();
                format!("{name}{}", fields.with(&parts, &order))
            }
            Type::Tuple(parts) => format!("({})", list(parts.iter().map(|ty| part(self, ty)))),
            Type::Array(of, len) if self.one_in(3) => format!("[{}; {len}]", part(self, of)),
            Type::Array(of, len) => format!("[{}]", list((0..*len).map(|_| part(self, of)))),
            _ => panic!("{ty:?} has no parts"),
        }
    }

    /// Something that has a value of this type, and can be changed if that is needed.
    fn place(&mut self, wanted: &Type, mutable: bool) -> Option<String> {
        for _ in 0..12 {
            let all = self.variables.len() + self.globals.len();
            let from = self.random.below(all);
            let start =
                self.variables.get(from).unwrap_or_else(|| &self.globals[from - self.variables.len()]);
            let Variable { mut name, mut ty, mutable: mut can_change } = start.clone();
            loop {
                if ty == *wanted && (can_change || !mutable) {
                    return Some(name);
                }
                (name, ty) = match ty {
                    Type::Named(index) => match &self.named[index] {
                        Named::Struct(fields) => {
                            let fields = fields.clone();
                            let at = self.random.below(fields.types.len());
                            (format!("{name}.{}", fields.name(at)), fields.types[at].clone())
                        }
                        Named::Enum(_) => break,
                    },
                    Type::Tuple(parts) => {
                        let at = self.random.below(parts.len());
                        (format!("{name}.{at}"), parts[at].clone())
                    }
                    Type::Array(of, len) => (format!("{name}[{}]", self.index(len)), *of),
                    Type::Slice(of, len) => {
                        can_change = true;
                        (format!("«{name}»[{}]", self.index(len)), *of)
                    }
                    Type::Pointer(to) => {
                        can_change = true;
                        (format!("(*{name})"), *to)
                    }
                    Type::Simple(_) => break,
                };
            }
        }
        None
    }

    /// A number that is smaller than the length.
    fn index(&mut self, len: usize) -> String {
        let is_number = |variable: &&Variable| variable.ty == I32;
        let numbers: Vec<_> =
            self.variables.iter().filter(is_number).map(|number| number.name.clone()).collect();
        if numbers.is_empty() || self.one_in(3) {
            return self.random.below(len).to_string();
        }
        format!("(({} & 255) % {len}) as usize", numbers[self.random.below(numbers.len())])
    }

    fn value(&mut self, ty: &Type, depth: usize) -> String {
        if (depth == 0 || self.one_in(3))
            && let Some(place) = self.place(ty, false)
        {
            return place;
        }
        if depth == 0 {
            return self.constant(ty);
        }
        let next = depth - 1;
        match self.random.below(9) {
            0 => {
                let (condition, yes, no) =
                    (self.value(&BOOL, next), self.value(ty, next), self.value(ty, next));
                format!("(if ({condition}) {{ {yes} }} else {{ {no} }})")
            }
            1 | 2 => {
                let ty = ty.clone();
                format!("({})", self.choice(next, &mut |writer| writer.value(&ty, next)))
            }
            3 | 4 => match self.call(ty, next) {
                Some(call) => call,
                None => self.value(ty, next),
            },
            5 if let Type::Named(_) = ty
                && self.may_call() =>
            {
                let (value, number) = (self.value(ty, next), self.value(&I32, next));
                format!("({value}).make({number})")
            }
            _ => match ty {
                Type::Simple(name) => self.calculation(name, next),
                _ => self.new_value(ty, &mut |writer, ty| writer.value(ty, next)),
            },
        }
    }

    /// Whether there can be another call here. It counts as one from now on.
    fn may_call(&mut self) -> bool {
        let may_call = self.calls > 0;
        self.calls -= usize::from(may_call);
        may_call
    }

    /// Calls a function with this result.
    fn call(&mut self, ty: &Type, depth: usize) -> Option<String> {
        let fits = |function: &Function| function.ret == *ty && function.level < self.level;
        let fitting: Vec<_> = (0..self.functions.len()).filter(|at| fits(&self.functions[*at])).collect();
        if fitting.is_empty() || !self.may_call() {
            return None;
        }
        let function = fitting[self.random.below(fitting.len())];
        let mut args = Vec::new();
        for ty in self.functions[function].params.clone() {
            args.push(match &ty {
                Type::Pointer(to) => format!("ADDR {}", self.place(to, true)?),
                Type::Slice(of, len) => {
                    format!("ADDR {}[..]", self.place(&Type::Array(of.clone(), *len), true)?)
                }
                _ => self.value(&ty, depth),
            });
        }
        Some(format!("f{function}({})", args.join(", ")))
    }

    /// A calculation that never overflows.
    fn calculation(&mut self, ty: &'static str, depth: usize) -> String {
        let same = Type::Simple(ty);
        let (left, right) = (self.value(&same, depth), self.value(&same, depth));
        match ty {
            "bool" if self.one_in(3) => format!("({left} {} {right})", self.random.pick(&["&&", "||", "^"])),
            "bool" => {
                let ty = [I32, Type::Simple("u8"), Type::Simple("f64"), Type::Simple("char")]
                    [self.random.below(4)]
                .clone();
                let (left, right) = (self.place(&ty, false), self.value(&ty, depth));
                let Some(left) = left else {
                    return format!("(!{right_is})", right_is = self.value(&BOOL, 0));
                };
                format!("({left} {} {right})", self.random.pick(&["<", "<=", ">", ">=", "==", "!="]))
            }
            "f64" => format!("({left} {} {right})", self.random.pick(&["+", "-", "*"])),
            "char" => match self.place(&I32, false) {
                Some(number) => format!("(((({number} & 15) + 97) as u8) as char)"),
                None => left,
            },
            "i32" if self.one_in(4) => format!("seen({left})"),
            _ => match self.random.below(5) {
                0 => {
                    let from = Type::Simple(INTS[self.random.below(INTS.len())]);
                    match self.place(&from, false) {
                        Some(number) => format!("({number} as {ty})"),
                        None => left,
                    }
                }
                1 => format!("({left} {} {right})", self.random.pick(&["&", "|", "^"])),
                2 => format!("(({left} & 15) * ({right} & 15))"),
                3 => format!("(({left} & 63) + ({right} & 63))"),
                _ => format!("({left} {} {})", self.random.pick(&[">>", "%"]), 1 + self.random.below(5)),
            },
        }
    }

    // Patterns

    /// `match`, where `result` writes what an arm does.
    fn choice(&mut self, depth: usize, result: &mut dyn FnMut(&mut Self) -> String) -> String {
        let ty = self.any_type(1);
        let value = self.value(&ty, depth);
        let declared = self.variables.len();
        let mut arms = String::new();
        for _ in 0..1 + self.random.below(3) {
            let pattern = self.pattern(&ty, 3);
            let condition = if self.one_in(4) {
                // In Rust, a condition can't change what the pattern has found.
                let found = self.variables.split_off(declared);
                self.variables.extend(found.iter().map(|name| Variable { mutable: false, ..name.clone() }));
                let condition = format!(" if ({})", self.value(&BOOL, 1));
                self.variables.splice(declared.., found);
                condition
            } else {
                String::new()
            };
            writeln!(arms, "        {pattern}{condition} => {{ {} }}", result(self)).unwrap();
            self.variables.truncate(declared);
        }
        // Either every variant has an arm, or there is one for everything.
        let variants = match ty {
            Type::Named(index) => match &self.named[index] {
                Named::Enum(variants) => variants.iter().cloned().map(|fields| (index, fields)).collect(),
                Named::Struct(_) => Vec::new(),
            },
            _ => Vec::new(),
        };
        if variants.is_empty() || self.one_in(2) {
            writeln!(arms, "        _ => {{ {} }}", result(self)).unwrap();
        } else {
            for (at, (index, fields)) in variants.into_iter().enumerate() {
                let parts: Vec<_> = fields.types.iter().map(|ty| self.binding(ty)).collect();
                let order: Vec<_> = (0..parts.len()).collect();
                let pattern = format!("T{index}::V{at}{}", fields.with(&parts, &order));
                writeln!(arms, "        {pattern} => {{ {} }}", result(self)).unwrap();
                self.variables.truncate(declared);
            }
        }
        format!("match ({value}) {{\n{arms}    }}")
    }

    /// A pattern that fits everything.
    fn binding(&mut self, ty: &Type) -> String {
        if self.one_in(3) {
            return "_".into();
        }
        let (name, mutable) = (self.new_name(), self.one_in(3));
        self.variables.push(Variable { name: name.clone(), ty: ty.clone(), mutable });
        if mutable { format!("mut {name}") } else { name }
    }

    fn pattern(&mut self, ty: &Type, depth: usize) -> String {
        if depth == 0 || self.one_in(4) {
            return self.binding(ty);
        }
        match ty {
            Type::Simple("f64") | Type::Array(..) | Type::Pointer(_) | Type::Slice(..) => self.binding(ty),
            Type::Simple(name @ ("bool" | "char")) => self.literal(name),
            Type::Simple(_) => {
                let (first, len) = (self.random.below(60), self.random.below(60));
                match self.random.below(4) {
                    0 => first.to_string(),
                    1 => format!("{first} | {}", first + 1 + len),
                    2 => format!("{first}..={} | 200", first + len),
                    _ => format!("{first}..={}", first + len),
                }
            }
            Type::Named(_) => {
                let (name, fields) = {
                    let Type::Named(index) = ty else { unreachable!() };
                    match &self.named[*index] {
                        Named::Struct(fields) => (format!("T{index}"), fields.clone()),
                        Named::Enum(variants) => {
                            let at = self.random.below(variants.len());
                            (format!("T{index}::V{at}"), variants[at].clone())
                        }
                    }
                };
                let parts: Vec<_> = fields.types.iter().map(|ty| self.pattern(ty, depth - 1)).collect();
                let order: Vec<_> = (0..parts.len()).collect();
                format!("{name}{}", fields.with(&parts, &order))
            }
            Type::Tuple(parts) => format!("({})", list(parts.iter().map(|ty| self.pattern(ty, depth - 1)))),
        }
    }

    // Statements

    fn variable(&mut self, ty: Type) -> String {
        let (value, name, mutable) = (self.value(&ty, 3), self.new_name(), !self.one_in(4));
        let text = format!("    let {}{name}: {} = {value};\n", if mutable { "mut " } else { "" }, ty.text());
        self.variables.push(Variable { name, ty, mutable });
        text
    }

    /// Changes something.
    fn set(&mut self) -> String {
        for _ in 0..4 {
            let ty = if self.one_in(3) { self.simple_type() } else { self.any_type(2) };
            let Some(place) = self.place(&ty, true) else { continue };
            return match self.random.below(4) {
                0 if ty.is_int() => {
                    let value = self.value(&ty, 2);
                    format!("    {place} {} {value};\n", self.random.pick(&["^=", "|=", "&="]))
                }
                1 | 2
                    if let Type::Named(_) = ty
                        && self.may_call() =>
                {
                    let (number, name) = (self.value(&I32, 2), self.new_name());
                    format!("    let {name}: i32 = {number}; {place}.change({name});\n")
                }
                _ => format!("    {place} = {};\n", self.value(&ty, 2)),
            };
        }
        "    mix(1);\n".into()
    }

    fn block(&mut self, depth: usize) -> String {
        let declared = self.variables.len();
        let text = (0..1 + self.random.below(3)).map(|_| self.statement(depth - 1)).collect();
        self.variables.truncate(declared);
        text
    }

    fn statement(&mut self, depth: usize) -> String {
        match self.random.below(if depth == 0 { 9 } else { 15 }) {
            0..5 => self.set(),
            5 => {
                let ty = self.any_type(2);
                self.variable(ty)
            }
            6 => {
                // Such a pattern fits every value.
                let ty = Type::Tuple(vec![self.any_type(1), self.any_type(1)]);
                let value = self.value(&ty, 2);
                let Type::Tuple(parts) = &ty else { unreachable!() };
                format!("    let ({}) = {value};\n", list(parts.iter().map(|ty| self.binding(ty))))
            }
            7 => {
                let ty = self.any_type(1);
                let Some(place) = self.place(&ty, true) else { return self.set() };
                let (name, ty) = (self.new_name(), Type::Pointer(Box::new(ty)));
                let text = format!("    let {name}: {} = ADDR {place};\n", ty.text());
                self.variables.push(Variable { name, ty, mutable: false });
                text
            }
            8 => {
                let (of, len) = (Box::new(self.any_type(1)), 2 + self.random.below(3));
                let Some(place) = self.place(&Type::Array(of.clone(), len), true) else { return self.set() };
                let from = self.random.below(len);
                let to = from + 1 + self.random.below(len - from);
                let (name, ty) = (self.new_name(), Type::Slice(of, to - from));
                let text = format!("    let {name}: {} = ADDR {place}[{from}..{to}];\n", ty.text());
                self.variables.push(Variable { name: name.clone(), ty, mutable: false });
                format!("{text}    mix(«{name}».len() as i64);\n")
            }
            9 | 10 => format!("    {}\n", self.choice(1, &mut |writer| writer.block(depth))),
            11 => {
                let (condition, yes, no) = (self.value(&BOOL, 2), self.block(depth), self.block(depth));
                format!("    if ({condition}) {{\n{yes}    }} else {{\n{no}    }}\n")
            }
            12 => {
                let ty = self.any_type(1);
                let value = self.value(&ty, 2);
                let declared = self.variables.len();
                let pattern = self.pattern(&ty, 3);
                let block = self.block(depth);
                self.variables.truncate(declared);
                format!("    if let {pattern} = ({value}) {{\n{block}    }}\n")
            }
            _ => {
                let (name, count) = (self.new_name(), 2 + self.random.below(3));
                self.variables.push(Variable { name: name.clone(), ty: I32, mutable: false });
                let block = self.block(depth);
                let end = format!("    if ({}) {{ break; }}\n", self.value(&BOOL, 1));
                self.variables.pop();
                format!(
                    "    let mut {name}: i32 = 0;\n    while {name} < {count} {{\n{block}{end}    {name} += 1;\n    }}\n"
                )
            }
        }
    }
}
