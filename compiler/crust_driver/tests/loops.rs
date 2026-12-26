//! Compares random nested loops with the same loops in Rust.
//!
//! Every function is one line that means the same in both languages, apart from a few marks. Some have a type that is
//! wrong. Both compilers must reject the same functions, and the others must print the same in every kind of build.
//! A second test has many small functions that are only compiled, with more mistakes and more code that nothing reaches.
//!
//! A failure leaves the program in the test folder. `CRUST_SEEDS=100` tests more programs than usual.

mod common;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fmt::Write;
use std::path::Path;
use std::process::Command;

use common::{PROFILES, Random, compare_with_rust, crust, folder, side_by_side, text};

/// The marks, with what they are in Crust and in Rust.
const MARKS: [(&str, &str, &str); 8] = [
    ("FN ", "fn ", "unsafe fn "),
    ("WRITE ", "&", "&mut "),
    ("RAW ", "&", "&raw mut "),
    ("TO ", "*", "*mut "),
    ("VIEW ", "*const ", "&"),
    // Rust's loops don't go through raw pointers, and a `&` promises that nothing changes the array.
    ("EACH", "", "each"),
    ("RUST ", "// ", ""),
    // In Crust, every enum without fields can be compared.
    ("PLAIN ", "", "#[derive(Clone, Copy, PartialEq)] "),
];

/// Every value ends up in `SUM`, together with the order in which things happen. No loop runs forever: each round uses
/// some of `FUEL`, and without it the function returns.
const GIVEN: &str = "\
PLAIN enum Kind { A, B, C }
static mut SUM: i64 = 0; static mut FUEL: i32 = 0;
FN mix(n: i32) { SUM = (SUM * 31 + (n & 65535) as i64) & 1099511627775; }
FN seen(n: i32) -> i32 { mix(n); n & 255 }
FN change(p: TO [i32; 4], n: i32) { (*p)[(n & 3) as usize] = seen(n + 5); }
RUST unsafe fn each(p: *mut [i32; 4]) -> [*mut i32; 4] { [0, 1, 2, 3].map(|i| p.cast::<i32>().add(i)) }
FN tick() -> bool { FUEL -= 1; mix(7); FUEL < 0 }
FN print() { let mut i = 0; while i < 10 { put(97 + ((SUM >> (i * 4)) & 15) as i32); i += 1; } put(10); }
";

/// How many lines come before the first function.
const GIVEN_LINES: usize = 8;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Type {
    I32,
    U8,
    I8,
    I64,
    Bool,
    Unit,
    /// `[i32; 4]`
    Array,
    /// An enum without fields.
    Kind,
}

const TYPES: [Type; 8] =
    [Type::I32, Type::U8, Type::I8, Type::I64, Type::Bool, Type::Unit, Type::Array, Type::Kind];

impl Type {
    fn text(self) -> &'static str {
        match self {
            Type::I32 => "i32",
            Type::U8 => "u8",
            Type::I8 => "i8",
            Type::I64 => "i64",
            Type::Bool => "bool",
            Type::Unit => "()",
            Type::Array => "[i32; 4]",
            Type::Kind => "Kind",
        }
    }

    /// What a function returns when it has no more fuel. Nothing in there can go on with a loop.
    fn any_value(self) -> &'static str {
        match self {
            Type::I32 => "41",
            Type::U8 => "42u8",
            Type::I8 => "43i8",
            Type::I64 => "44i64",
            Type::Bool => "true",
            Type::Unit => "()",
            Type::Array => "[4, 5, 6, 7]",
            Type::Kind => "Kind::B",
        }
    }
}

#[derive(Clone)]
struct Variable {
    name: String,
    ty: Type,
    can_change: bool,
}

/// A loop around the code that is written now.
struct Loop {
    label: &'static str,
    /// The type of its value, for a `loop`.
    value: Option<Type>,
}

struct Writer<'a> {
    random: &'a mut Random,
    /// Those that can be used here.
    variables: Vec<Variable>,
    loops: Vec<Loop>,
    /// Whether this is the condition of a `while`, where `break` and `continue` need a label.
    in_condition: bool,
    names: usize,
    returns: Type,
    /// How seldom a type is wrong, if there are any mistakes: once in so many cases.
    mistakes: Option<usize>,
    /// Whether the function runs. Otherwise, it only has to be checked.
    runs: bool,
    /// Whether some variables get their value later. Then no condition is a constant, because Crust knows which branch
    /// runs, and Rust doesn't use that.
    has_late_values: bool,
}

impl Writer<'_> {
    /// Writes the function `test{index}`, and what calls it.
    fn function(random: &mut Random, index: usize, runs: bool) -> (String, String) {
        let returns = TYPES[random.below(TYPES.len())];
        let mistakes = match runs {
            true => (random.below(3) == 0).then_some(40),
            false => Some(12),
        };
        let variable = |name: &str, ty| Variable { name: name.into(), ty, can_change: false };
        let variables = vec![variable("n", Type::I32), variable("q", Type::U8), variable("c", Type::Bool)];
        let mut writer = Writer {
            variables,
            loops: vec![],
            in_condition: false,
            names: 0,
            returns,
            mistakes,
            runs,
            has_late_values: random.below(2) == 0,
            random,
        };
        let body = writer.block_content(if runs { 4 } else { 3 }, Some(returns));
        let (n, q, c) = (random.below(9), 246 + random.below(10), random.pick(&["true", "false"]));
        let result = match returns {
            Type::Unit => format!("test{index}({n}, {q}, {c});"),
            Type::Array => {
                format!("let a = test{index}({n}, {q}, {c}); mix(a[0] + a[1] * 3 + a[2] * 5 + a[3] * 7);")
            }
            _ => format!("mix(test{index}({n}, {q}, {c}) as i32);"),
        };
        let head = format!("FN test{index}(n: i32, q: u8, c: bool) -> {}", returns.text());
        (format!("{head} {{ {body} }}"), format!("FUEL = 60; {result} print();"))
    }

    fn one_in(&mut self, chances: usize) -> bool {
        self.random.below(chances) == 0
    }

    fn is_wrong(&mut self) -> bool {
        self.mistakes.is_some_and(|chances| self.one_in(chances))
    }

    fn name(&mut self) -> String {
        self.names += 1;
        format!("v{}", self.names)
    }

    fn literal(&mut self, ty: Type) -> String {
        match ty {
            Type::I32 => self.random.below(12).to_string(),
            Type::U8 => self.random.pick(&["0u8", "1u8", "3u8", "254u8", "255u8"]).into(),
            Type::I8 => {
                self.random.pick(&["0i8", "2i8", "-1i8", "126i8", "127i8", "-127i8", "(-128i8)"]).into()
            }
            Type::I64 => self.random.pick(&["0i64", "-2i64", "5i64", "9223372036854775806i64"]).into(),
            Type::Bool if self.has_late_values => self.random.pick(&["(n < 9)", "(n > 9)"]).into(),
            Type::Bool => self.random.pick(&["true", "false"]).into(),
            Type::Unit => "()".into(),
            Type::Kind => self.random.pick(&["Kind::A", "Kind::B", "Kind::C"]).into(),
            Type::Array => {
                let values: Vec<_> = (0..4).map(|_| self.operand(Type::I32, 1)).collect();
                format!("[{}]", values.join(", "))
            }
        }
    }

    fn variable(&mut self, ty: Type) -> Option<String> {
        let fitting: Vec<_> = self.variables.iter().filter(|variable| variable.ty == ty).collect();
        (!fitting.is_empty()).then(|| fitting[self.random.below(fitting.len())].name.clone())
    }

    /// A value that is never of the type `!`, since Rust has no operators for that.
    fn operand(&mut self, ty: Type, depth: usize) -> String {
        if depth > 0 && self.one_in(3) {
            return match ty {
                Type::I32 if self.one_in(4) => format!("({} as i32)", self.operand(Type::Kind, depth - 1)),
                Type::I32 => format!("seen({})", self.value(Type::I32, depth - 1)),
                Type::U8 => format!("(seen({}) as u8)", self.value(Type::I32, depth - 1)),
                Type::I8 => format!("(seen({}) as i8)", self.value(Type::I32, depth - 1)),
                Type::I64 => format!("(seen({}) as i64)", self.value(Type::I32, depth - 1)),
                Type::Bool if self.one_in(3) => {
                    let op = if self.is_wrong() { "<" } else { self.random.pick(&["==", "!="]) };
                    let [left, right] = self.operands(Type::Kind, depth - 1, true);
                    format!("({left} {op} {right})")
                }
                Type::Bool => {
                    let of = [Type::I32, Type::U8, Type::I8, Type::I64][self.random.below(4)];
                    let op = self.random.pick(&["<", "==", ">=", "!="]);
                    let [left, right] = self.operands(of, depth - 1, true);
                    format!("({left} {op} {right})")
                }
                Type::Unit => format!("mix({})", self.value(Type::I32, depth - 1)),
                Type::Array | Type::Kind => self.literal(ty),
            };
        }
        match self.variable(ty) {
            Some(name) if !self.one_in(3) => name,
            _ => self.literal(ty),
        }
    }

    /// The two sides of an operator. As a mistake, one of them never has a value. In a comparison, that is always the
    /// left one, because on the right Rust accepts it for some types.
    fn operands(&mut self, ty: Type, depth: usize, is_comparison: bool) -> [String; 2] {
        let mut sides = [0; 2].map(|_| self.operand(ty, depth));
        if self.is_wrong() {
            let side = if is_comparison { 0 } else { self.random.below(2) };
            sides[side] = format!("({})", self.leave(0));
        }
        sides
    }

    /// A literal of this type, or of another one as a mistake.
    fn given(&mut self, ty: Type) -> String {
        let ty = if self.is_wrong() { TYPES[self.random.below(TYPES.len())] } else { ty };
        self.literal(ty)
    }

    /// Any expression with a value of this type, or one that never finishes.
    fn value(&mut self, ty: Type, depth: usize) -> String {
        let is_wrong = self.is_wrong();
        let ty = if is_wrong { TYPES[self.random.below(TYPES.len())] } else { ty };
        if depth == 0 {
            return if self.one_in(if self.runs { 12 } else { 6 }) {
                self.leave(0)
            } else {
                self.operand(ty, 0)
            };
        }
        match self.random.below(12) {
            0 | 1 => {
                let cond = self.value(Type::Bool, depth - 1);
                let (then, otherwise) = (self.block(depth - 1, Some(ty)), self.block(depth - 1, Some(ty)));
                format!("if ({cond}) {then} else {otherwise}")
            }
            2..=4 => self.loop_with_value(ty, depth),
            5 => self.block(depth - 1, Some(ty)),
            6 => {
                let of =
                    if self.is_wrong() { self.given(Type::I32) } else { self.operand(Type::I32, depth - 1) };
                let [first, second, rest] = [0; 3].map(|_| self.value(ty, depth - 1));
                match self.random.below(3) {
                    0 => format!("match {of} {{ 0..=2 => {first}, 3 | 5 => {{ {second} }} _ => {rest} }}"),
                    1 => {
                        // For Rust, the arms below can be reached even if the guard never finishes.
                        let guard = match self.has_late_values {
                            true => self.operand(Type::Bool, 0),
                            false => self.value(Type::Bool, depth - 1),
                        };
                        format!("match {of} {{ 0..=2 => {first}, _ if ({guard}) => {second}, _ => {rest} }}")
                    }
                    _ => format!("if let 1..=6 = {of} {{ {first} }} else {{ {second} }}"),
                }
            }
            7 => format!("({})", self.leave(depth - 1)),
            8 if ty == Type::I32 => {
                let op = self.random.pick(&["+", "-", "*", "&", "^"]);
                // With the type, since Rust only has a lint against a number that doesn't fit where it is wrong.
                let [left, right] = self.operands(ty, depth - 1, false);
                format!("(({left} {op} {right}) & 1023i32)")
            }
            8 if ty == Type::Bool => {
                let op = self.random.pick(&["&&", "||"]);
                format!("(({}) {op} {})", self.value(ty, depth - 1), self.value(ty, depth - 1))
            }
            _ => self.operand(ty, depth),
        }
    }

    /// A value for a place that doesn't say which type it needs. If the value never arrives, the type comes from another
    /// one, because Rust has the type `!` for such a variable.
    fn found_value(&mut self, ty: Type, depth: usize) -> String {
        format!("if n < 99 {{ {} }} else {{ {} }}", self.value(ty, depth), self.literal(ty))
    }

    /// Leaves or repeats a loop, or returns.
    fn leave(&mut self, depth: usize) -> String {
        if self.loops.is_empty() || self.one_in(6) {
            let has_no_value = self.returns == Type::Unit && self.one_in(2);
            return if has_no_value {
                "return".into()
            } else {
                format!("return {}", self.value(self.returns, depth.min(1)))
            };
        }
        let index = self.loops.len() - 1 - self.random.below(self.loops.len()).min(self.random.below(3));
        let Loop { label, value } = self.loops[index];
        // Another loop with the same name may be nearer.
        let is_reachable =
            !label.is_empty() && !self.loops[index + 1..].iter().any(|inner| inner.label == label);
        let is_nearest = index == self.loops.len() - 1 && !self.in_condition;
        let label = match (is_nearest, is_reachable) {
            (true, _) if !is_reachable || self.one_in(2) => "",
            (_, true) => label,
            _ => return format!("return {}", self.operand(self.returns, 0)),
        };
        let word = if self.one_in(3) { "continue" } else { "break" };
        match value {
            Some(ty) if word == "break" => {
                let has_no_value = ty == Type::Unit && self.one_in(2) || self.is_wrong();
                if has_no_value {
                    format!("break {label}")
                } else {
                    format!("break {label} {}", self.value(ty, depth))
                }
            }
            // Only a `loop` can have a value.
            None if word == "break" && self.is_wrong() => {
                format!("break {label} {}", self.operand(Type::I32, 0))
            }
            _ => format!("{word} {label}"),
        }
    }

    fn label(&mut self) -> (&'static str, String) {
        let label = ["", "'a", "'b", "'c"][self.random.below(4)];
        (label, if label.is_empty() { String::new() } else { format!("{label}: ") })
    }

    /// What each round starts with, so that no loop runs forever.
    fn out_of_fuel(&self) -> String {
        if self.runs {
            format!("if tick() {{ return {}; }} ", self.returns.any_value())
        } else {
            String::new()
        }
    }

    /// Writes the body of a loop.
    fn round(&mut self, label: &'static str, value: Option<Type>, depth: usize) -> String {
        let was_in_condition = std::mem::replace(&mut self.in_condition, false);
        self.loops.push(Loop { label, value });
        let content = self.block_content(depth, None);
        let last = match value {
            Some(ty) if !self.runs && self.one_in(3) => format!(" break {};", self.value(ty, depth)),
            Some(ty) if !self.one_in(4) => {
                let (cond, value) = (self.operand(Type::Bool, 1), self.value(ty, depth));
                format!(" if {cond} {{ break {value}; }}")
            }
            _ => String::new(),
        };
        self.loops.pop();
        self.in_condition = was_in_condition;
        format!("{{ {}{content}{last} }}", self.out_of_fuel())
    }

    fn loop_with_value(&mut self, ty: Type, depth: usize) -> String {
        let (label, before) = self.label();
        let body = self.round(label, Some(ty), depth - 1);
        // In front of a block, Rust reads a label as part of the block.
        format!("({before}loop {body})")
    }

    fn block(&mut self, depth: usize, value: Option<Type>) -> String {
        format!("{{ {} }}", self.block_content(depth, value))
    }

    /// Statements, and an expression at the end if the block has a value.
    fn block_content(&mut self, depth: usize, value: Option<Type>) -> String {
        let known = self.variables.len();
        let mut content = String::new();
        for _ in 0..self.random.below(depth + 1) {
            let statement = self.statement(depth);
            write!(content, "{statement} ").unwrap();
        }
        match value {
            // This has no value, but that is only wrong if the end can be reached.
            Some(_) if !self.runs && self.one_in(6) => {}
            Some(_) if self.one_in(12) => write!(content, "{};", self.leave(0)).unwrap(),
            Some(ty) => content += &self.value(ty, depth.saturating_sub(1)),
            None => {}
        }
        self.variables.truncate(known);
        content
    }

    fn statement(&mut self, depth: usize) -> String {
        let deeper = depth.saturating_sub(1);
        match self.random.below(14) {
            0..=2 => {
                let ty = TYPES[self.random.below(TYPES.len())];
                let (written, value) = match self.one_in(2) {
                    true => (format!(": {}", ty.text()), self.value(ty, deeper)),
                    false => (String::new(), self.found_value(ty, deeper)),
                };
                let (name, can_change) = (self.name(), !self.one_in(3));
                let is_mut = if can_change { "mut " } else { "" };
                self.variables.push(Variable { name: name.clone(), ty, can_change });
                format!("let {is_mut}{name}{written} = {value};")
            }
            3 if self.has_late_values => {
                // Gets its value later, which both compilers have to follow.
                let ty = [Type::I32, Type::Bool][self.random.below(2)];
                let (name, (label, before)) = (self.name(), self.label());
                self.loops.push(Loop { label, value: Some(Type::Unit) });
                let was_in_condition = std::mem::replace(&mut self.in_condition, false);
                let content = self.block_content(deeper, None);
                let cond = self.operand(Type::Bool, 1);
                let [first, second] = [0; 2].map(|_| self.value(ty, deeper));
                self.in_condition = was_in_condition;
                self.loops.pop();
                self.variables.push(Variable { name: name.clone(), ty, can_change: false });
                format!(
                    "let {name}: {}; {before}loop {{ {}{content} \
                     if {cond} {{ {name} = {first}; break; }} {name} = {second}; break; }}",
                    ty.text(),
                    self.out_of_fuel()
                )
            }
            4 | 5 => {
                let fitting: Vec<_> =
                    self.variables.iter().filter(|variable| variable.can_change).cloned().collect();
                if fitting.is_empty() {
                    return format!("mix({});", self.value(Type::I32, deeper));
                }
                let Variable { name, ty, .. } = &fitting[self.random.below(fitting.len())];
                if *ty == Type::Array && !self.one_in(4) {
                    let index = self.operand(Type::I32, deeper);
                    return format!("{name}[({index} & 3) as usize] = {};", self.value(Type::I32, deeper));
                }
                format!("{name} = {};", self.value(*ty, deeper))
            }
            6 => format!("mix({});", self.value(Type::I32, deeper)),
            7 => format!("if ({}) {};", self.value(Type::Bool, deeper), self.block(deeper, None)),
            8 if !self.runs && self.one_in(2) => format!("{};", self.leave(deeper)),
            8 => format!("if {} {{ {}; }}", self.operand(Type::Bool, 1), self.leave(deeper)),
            9 if depth > 0 => {
                let (label, before) = self.label();
                // The label of a `while` is known in its condition, but neither language leaves without one there. The
                // condition can repeat itself with `continue`, so it uses fuel as well.
                let was_in_condition = std::mem::replace(&mut self.in_condition, true);
                self.loops.push(Loop { label, value: None });
                let cond = self.value(Type::Bool, deeper);
                self.loops.pop();
                self.in_condition = was_in_condition;
                let round = self.round(label, None, deeper);
                match self.one_in(3) {
                    true => format!("{before}while let true = (!tick() && ({cond})) {round}"),
                    false => format!("{before}while !tick() && ({cond}) {round}"),
                }
            }
            _ if depth > 0 => self.for_loop(deeper),
            _ => format!("mix({});", self.operand(Type::I32, 1)),
        }
    }

    fn for_loop(&mut self, depth: usize) -> String {
        let (label, before) = self.label();
        let (known, name) = (self.variables.len(), self.name());
        let is_mut = if self.one_in(3) { "mut " } else { "" };
        let added = Variable { name: name.clone(), ty: Type::I32, can_change: !is_mut.is_empty() };
        let (prelude, head, shown) = match self.random.below(14) {
            0..=2 => {
                let ty = [Type::I32, Type::U8, Type::I8, Type::I64][self.random.below(4)];
                let dots = self.random.pick(&["..", "..="]);
                let (from, to) = match (ty, self.one_in(3)) {
                    (_, true) if self.one_in(2) => (self.found_value(ty, depth), self.value(ty, depth)),
                    (_, true) => (self.value(ty, depth), self.found_value(ty, depth)),
                    (Type::U8, _) => ("(q | 250)".into(), self.random.pick(&["255u8", "q", "254u8"]).into()),
                    (Type::I8, _) => {
                        ("124i8".into(), self.random.pick(&["127i8", "126i8", "(seen(n) as i8)"]).into())
                    }
                    (Type::I64, _) => {
                        let to = self.random.pick(&["9223372036854775807i64", "9223372036854775805i64"]);
                        ("9223372036854775803i64".into(), to.into())
                    }
                    _ => (self.operand(ty, 1), self.operand(ty, 1)),
                };
                self.variables.push(Variable { ty, ..added });
                (String::new(), format!("{is_mut}{name} in ({from}){dots}({to})"), format!("{name} as i32"))
            }
            3 | 4 => {
                // The variable gives the array its type if the value never arrives. Rust wants to know it even then.
                let head = match self.one_in(3) {
                    true => format!("{{ let a: [i32; 4] = {}; a }}", self.value(Type::Array, depth)),
                    false => self.operand(Type::Array, depth),
                };
                self.variables.push(added);
                (String::new(), format!("{is_mut}{name} in ({head})"), name)
            }
            5 => {
                // The array can't change in there, because Rust doesn't allow it.
                let array = self.given(Type::Array);
                let part = self.random.pick(&["", "[1..]", "[..2]", "[2..2]", "[..]"]);
                let fixed = format!("w{}", self.names);
                (format!("let {fixed} = {array}; "), format!("{name} in &{fixed}{part}"), format!("*{name}"))
            }
            6 => {
                let (array, fixed) = (self.given(Type::Array), format!("w{}", self.names));
                let prelude = format!("let mut {fixed} = {array}; ");
                (
                    prelude,
                    format!("{name} in WRITE {fixed}"),
                    format!("{{ *{name} = (*{name} * 3) & 1023; *{name} }}"),
                )
            }
            7 => {
                // The array changes while the loop goes through it.
                let fixed = format!("w{}", self.names);
                let prelude =
                    format!("let mut {fixed} = {}; let p{fixed} = RAW {fixed}; ", self.given(Type::Array));
                // Only through the pointer, because Rust may not allow both ways at once.
                self.variables.push(Variable {
                    name: format!("(*p{fixed})"),
                    ty: Type::Array,
                    can_change: true,
                });
                (prelude, format!("{name} in EACH(p{fixed})"), format!("*{name}"))
            }
            8 | 9 => {
                // Both ends change after the loop has read them, and the first one already in the second.
                let (from, to) = (format!("a{}", self.names), format!("b{}", self.names));
                let [first, last] = [0; 2].map(|_| self.operand(Type::I32, 1));
                let prelude = format!("let mut {from} = {first}; let mut {to} = {last}; ");
                let dots = self.random.pick(&["..", "..="]);
                let read = match self.one_in(2) {
                    true => format!("({{ {from} = seen({from} + 3); {to} }})"),
                    false => to.clone(),
                };
                self.variables.push(added);
                for name in [&from, &to] {
                    self.variables.push(Variable { name: name.clone(), ty: Type::I32, can_change: true });
                }
                let change = format!("{{ {to} = ({to} * 5 + 1) & 15; {from} += 1; {name} }}");
                (prelude, format!("{is_mut}{name} in {from}{dots}{read}"), change)
            }
            10 => {
                let array = format!("w{}", self.names);
                let prelude = format!("let mut {array} = {}; ", self.given(Type::Array));
                self.variables.push(added);
                self.variables.push(Variable { name: array.clone(), ty: Type::Array, can_change: true });
                let change =
                    format!("{{ {array}[({name} & 3) as usize] = 77; {array}[3] = seen({name}); {name} }}");
                (prelude, format!("{is_mut}{name} in {array}"), change)
            }
            11 => {
                // Only a pointer or another function changes the array.
                let array = format!("w{}", self.names);
                let prelude =
                    format!("let mut {array} = {}; let p{array} = RAW {array}; ", self.given(Type::Array));
                self.variables.push(added);
                let change = match self.one_in(2) {
                    true => format!("(*p{array})[(seen({name}) & 3) as usize] = 55;"),
                    false => format!("change(p{array}, {name} + 1);"),
                };
                (prelude, format!("{is_mut}{name} in (*p{array})"), format!("{{ {change} {name} }}"))
            }
            12 => {
                // The loop still goes through the first slice.
                let slice = format!("s{}", self.names);
                let [first, second] = [0; 2].map(|_| self.given(Type::Array));
                let [part, other] = [0; 2].map(|_| self.random.pick(&["[1..]", "[..2]", "[2..2]", "[..]"]));
                let prelude = format!(
                    "let f{slice} = {first}; let g{slice} = {second}; let mut {slice}: VIEW [i32] = &f{slice}{part}; "
                );
                let change = format!("{{ {slice} = &g{slice}{other}; mix({slice}.len() as i32); *{name} }}");
                (prelude, format!("{name} in {slice}"), change)
            }
            _ => {
                let [a, b, c, d] = [0; 4].map(|_| self.operand(Type::I32, depth));
                self.variables.push(added);
                let other = format!("({is_mut}{name}, _) in [({a}, {b}), ({c}, {d})]");
                (String::new(), other, name)
            }
        };
        let body = self.round(label, None, depth);
        self.variables.truncate(known);
        // Some variables of the head are declared before the loop, so they get a block of their own.
        format!("{{ {prelude}{before}for {head} {{ mix({shown}); {}; }}", &body[1..])
    }
}

/// The program in Crust and in Rust, without some of the functions. Each is still in the same line.
fn in_both_languages(functions: &[(String, String)], without: &Rejected) -> [String; 2] {
    let (mut source, mut calls) = (String::from(GIVEN), String::new());
    for (index, (function, call)) in functions.iter().enumerate() {
        let (function, call) = if without.contains_key(&index) { ("", "") } else { (&**function, &**call) };
        writeln!(source, "{function}").unwrap();
        writeln!(calls, "    {call}").unwrap();
    }
    let source = format!("{source}FN run() {{\n{calls}}}\n");
    [0, 1].map(|language| {
        let mut source = source.clone();
        for (mark, crust, rust) in MARKS {
            source = source.replace(mark, [crust, rust][language]);
        }
        source
    })
}

/// The functions that a compiler rejects, by their numbers, with one of its messages for each.
type Rejected = BTreeMap<usize, String>;

/// `position` starts with a line number.
fn add_rejected(rejected: &mut Rejected, position: &str, message: &str) {
    let line = position.split(':').next().unwrap().parse::<usize>().unwrap();
    let index = line.checked_sub(GIVEN_LINES + 1);
    rejected
        .insert(index.unwrap_or_else(|| panic!("not in a function: {position}: {message}")), message.into());
}

fn rejected_by_crust(path: &Path, [source, _]: [String; 2]) -> Rejected {
    let path = path.with_extension("crust");
    std::fs::write(&path, format!("{source}fn put(c: i32) {{ }} fn main() {{ run(); }}\n")).unwrap();
    let checked = crust(["check".as_ref(), path.as_os_str()]);
    let messages = text(&checked.stderr);
    assert!(matches!(checked.status.code(), Some(0 | 1)), "{}: {messages}", path.display());
    let (mut rejected, mut message) = (Rejected::new(), "");
    for line in messages.lines() {
        if line.starts_with("error[") {
            message = line;
        } else if let Some((_, position)) = line.split_once(".crust:")
            && line.trim_start().starts_with("--> ")
            && !message.is_empty()
        {
            add_rejected(&mut rejected, position, message);
            message = "";
        }
    }
    rejected
}

fn rejected_by_rust(path: &Path, [_, source]: [String; 2]) -> Rejected {
    let path = path.with_extension("rs");
    let put = "unsafe fn put(c: i32) { } fn main() { unsafe { run() } }";
    std::fs::write(&path, format!("{source}{put}\n")).unwrap();
    let mut rustc = Command::new("rustc");
    rustc.args(["--edition=2021", "--cap-lints=allow", "--error-format=short", "--emit=metadata", "-o"]);
    let checked = rustc.args([path.with_extension("rmeta"), path]).output().expect("`rustc` starts");
    let mut rejected = Rejected::new();
    for line in text(&checked.stderr).lines() {
        if let Some((_, position)) = line.split_once(".rs:")
            && let Some((position, message)) = position.split_once(": error")
        {
            add_rejected(&mut rejected, position, message);
        }
    }
    rejected
}

/// Asks a compiler again until it finds nothing more. Some rules are only checked in programs that are right otherwise.
fn all_rejected(functions: &[(String, String)], ask: impl Fn([String; 2]) -> Rejected) -> Rejected {
    let mut all = Rejected::new();
    loop {
        let new = ask(in_both_languages(functions, &all));
        if new.is_empty() {
            return all;
        }
        assert!(new.keys().all(|index| *index < functions.len()), "not in a function: {new:?}");
        all.extend(new);
    }
}

/// Makes and compares files with so many functions each. Without `runs`, both compilers only check them.
fn compare_loops(folder: &Path, files: usize, count: usize, runs: bool) {
    let results = side_by_side(files, |seed| {
        let (name, mut random) = (seed.to_string(), Random(seed as u64));
        let functions: Vec<_> = (0..count).map(|index| Writer::function(&mut random, index, runs)).collect();
        let path = folder.join(format!("{name}-check"));
        let mut by_crust = all_rejected(&functions, |sources| rejected_by_crust(&path, sources));
        let by_rust = all_rejected(&functions, |sources| rejected_by_rust(&path, sources));
        let mut problems = Vec::new();
        for (language, one, other) in [("Crust", &by_crust, &by_rust), ("Rust", &by_rust, &by_crust)] {
            for (index, message) in one.iter().filter(|(index, _)| !other.contains_key(index)) {
                let function = &functions[*index].0;
                problems
                    .push(format!("{name}: only {language} rejects test{index}: {message}\n{function}\n"));
            }
        }
        by_crust.extend(by_rust);
        if runs {
            let [in_crust, in_rust] = in_both_languages(&functions, &by_crust);
            problems.extend(compare_with_rust(folder, &name, &in_crust, &in_rust, &PROFILES));
        } else {
            // The file still has all functions that are right, and LLVM has to understand them.
            let path = path.with_extension("crust");
            let options = ["--release", "--dump", "llvm-ir"].map(OsStr::new);
            let built = crust(["check".as_ref(), path.as_os_str()].into_iter().chain(options));
            assert!(built.status.success(), "{}: {}", path.display(), text(&built.stderr));
        }
        (problems, by_crust.len())
    });
    let rejected: usize = results.iter().map(|(_, rejected)| rejected).sum();
    let share = rejected * 100 / (files * count);
    let mut problems: Vec<_> = results.into_iter().flat_map(|(problems, _)| problems).collect();
    // The shortest ones show best what is wrong.
    problems.sort_by_key(String::len);
    assert!(problems.is_empty(), "{} differ:\n{}", problems.len(), problems.join("\n"));
    let wanted = if runs { 5..50 } else { 25..75 };
    assert!(wanted.contains(&share), "{share}% of the functions are wrong, so some rules are hardly tested");
}

fn files() -> usize {
    std::env::var("CRUST_SEEDS").map_or(8, |count| count.parse().unwrap())
}

#[test]
fn random_loops_are_the_same_as_in_rust() {
    compare_loops(&folder("loops"), files(), 80, true);
}

#[test]
fn random_loops_are_rejected_like_in_rust() {
    compare_loops(&folder("loops-rejected"), files(), 400, false);
}
