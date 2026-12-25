//! What the random programs consist of, and how they are written as source text.

use std::fmt::Write;

pub const NUMBERS: usize = 8;
pub const OBJECTS: usize = 4;

/// The memory that all pointers lead to in the end. `Z` is 0, which the compiler can't know, so it can't tell either
/// which pointers are equal.
pub const GIVEN: &str = "
extern \"C\" { fn putchar(c: i32) -> i32; fn getchar() -> i32; }
struct S { a: i32, b: i32, p: *i32, next: *S, all: [i32; 3] }
struct H { p: *i32, n: i32 }
enum Maybe { None, Some(*i32) }
static mut Z: usize = 0;
static mut NUMBERS: [i32; 9] = [0; 9];
static mut OBJECTS: [S; 5] = [S { a: 0, b: 0, p: &NUMBERS[0], next: &OBJECTS[0], all: [0; 3] }; 5];
static mut HOLD: *i32 = &NUMBERS[0];
static mut LINK: *S = &OBJECTS[0];

fn start() {
    let mut i = 0usize;
    while i < 8 { NUMBERS[i + Z] = i as i32 + 10; i += 1; }
    i = 0;
    while i < 4 {
        let n = i as i32 * 10;
        OBJECTS[i + Z] = S { a: n + 20, b: n + 21, p: &NUMBERS[i * 2 + Z], next: &OBJECTS[(i + 1) % 4 + Z],
            all: [n + 22, n + 23, n + 24] };
        i += 1;
    }
    HOLD = &NUMBERS[Z];
    LINK = &OBJECTS[Z];
}

fn put(n: i32) { putchar(97 + (n & 15)); }
fn same(p: *i32, q: *i32) -> bool { p == q }
fn same_object(p: *S, q: *S) -> bool { p == q }
struct Pair { p: *i32, q: *i32 }
fn same_pair(pair: Pair) -> bool { pair.p == pair.q }
fn same_objects(both: (*S, *S)) -> bool { both.0 == both.1 }
fn mix(sum: i32, n: i32) -> i32 { (sum * 31 + n) & 65535 }
fn number(sum: i32, p: *i32) -> i32 {
    let mut i = 0usize;
    while i < 8 { if p == &NUMBERS[i + Z] { return mix(sum, i as i32); } i += 1; }
    mix(sum, 99)
}
fn object(sum: i32, p: *S) -> i32 {
    let mut i = 0usize;
    while i < 4 { if p == &OBJECTS[i + Z] { return mix(sum, i as i32); } i += 1; }
    mix(sum, 99)
}

fn finish() {
    let mut sum = object(number(0, HOLD), LINK);
    let mut i = 0usize;
    while i < 8 { sum = mix(sum, NUMBERS[i + Z]); i += 1; }
    i = 0;
    while i < 4 {
        let o = &OBJECTS[i + Z];
        sum = object(number(mix(mix(sum, o.a), o.b), o.p), o.next);
        sum = mix(mix(mix(sum, o.all[0]), o.all[1]), o.all[2]);
        i += 1;
    }
    put(sum); put(sum >> 4); put(sum >> 8); put(sum >> 12); putchar(10);
}
";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    /// `i32`
    Int,
    /// `*i32`
    Pointer,
    /// `*S`
    Object,
    /// `*[i32]`
    Slice,
    /// `Maybe`
    Maybe,
    /// `**i32`
    Double,
    /// `H`, which is passed in registers.
    Small,
    /// `S`, which is passed in memory.
    Large,
}

/// The types of parameters.
pub const PASSED: [Ty; 7] = [Ty::Pointer, Ty::Object, Ty::Slice, Ty::Maybe, Ty::Double, Ty::Small, Ty::Large];

impl Ty {
    fn written(self) -> &'static str {
        match self {
            Ty::Int => "i32",
            Ty::Pointer => "*i32",
            Ty::Object => "*S",
            Ty::Slice => "*[i32]",
            Ty::Maybe => "Maybe",
            Ty::Double => "**i32",
            Ty::Small => "H",
            Ty::Large => "S",
        }
    }

    /// Whether a parameter with this type can be `restrict`.
    pub fn is_pointer(self) -> bool {
        !matches!(self, Ty::Int | Ty::Small | Ty::Large)
    }

    /// How many parts a value has. Each one is in a cell of its own.
    pub fn cells(self) -> usize {
        match self {
            Ty::Small => 2,
            Ty::Large => 7,
            _ => 1,
        }
    }
}

/// A field, by the number of its cell.
#[derive(Clone, Copy, Debug)]
pub struct Field(pub usize, pub &'static str);

pub const A: Field = Field(0, "a");
pub const B: Field = Field(1, "b");
pub const P: Field = Field(2, "p");
pub const NEXT: Field = Field(3, "next");
/// The first cell of `all`.
pub const ALL: usize = 4;
/// The fields of an `H`.
pub const SMALL_P: Field = Field(0, "p");
pub const SMALL_N: Field = Field(1, "n");

#[derive(Clone, Debug)]
pub enum Expr {
    Const(i32),
    Load(Place),
    Add(Box<Expr>, Box<Expr>),
    AddressOf(Place),
    /// The same pointer, but the compiler doesn't know that.
    Moved(Box<Expr>),
    /// To a number and back.
    ThroughNumber(Box<Expr>),
    /// The same with a number that is the difference of two pointers.
    ThroughDistance(Box<Expr>),
    /// 0 if two pointers with this type are equal, otherwise 1.
    Compare(Comparison, Ty, Box<[Expr; 2]>),
    /// The first value if the condition is even.
    Choose(Box<Expr>, Box<[Expr; 2]>),
    /// `&s[from..]`
    Rest(Box<Expr>, usize),
    /// `&NUMBERS[from..to]`
    SomeNumbers(usize, usize),
    /// `&o.all[..]`
    All(Box<Expr>),
    Some(Box<Expr>),
    None,
    Small(Box<[Expr; 2]>),
}

/// How two pointers are compared.
#[derive(Clone, Copy, Debug)]
pub enum Comparison {
    Equal,
    /// LLVM makes the first one out of this.
    NotLessOrGreater,
    /// In a function that is called.
    Called,
    /// In a function that gets both pointers in one parameter.
    CalledWithBoth,
}

#[derive(Clone, Debug)]
pub enum Place {
    Var(usize),
    /// A field of a variable that is a struct.
    VarField(usize, Field),
    Deref(Box<Expr>),
    Field(Box<Expr>, Field),
    /// `o.all[i]`, where the number is taken modulo 2.
    Element(Box<Expr>, Box<Expr>),
    /// `s[i]`, where the number is taken modulo 2.
    Item(Box<Expr>, Box<Expr>),
    Number(usize),
    /// The same as `Number`, but the compiler knows the address.
    Known(usize),
    Object(usize),
    KnownObject(usize),
    Hold,
    Link,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Let(usize, Ty, Expr),
    Set(Place, Ty, Expr),
    /// With a condition that is true for even numbers.
    If(Expr, [Vec<Stmt>; 2]),
    /// The variable counts up to a number. If the compiler knows it, it often copies the block instead.
    Repeat {
        counter: usize,
        count: i32,
        is_known: bool,
        body: Vec<Stmt>,
    },
    Match(Expr, usize, Vec<Stmt>),
    Call {
        function: usize,
        args: Vec<Expr>,
        into: Option<usize>,
        /// Whether it could go on forever, so that it is only done a few times.
        deeper: bool,
    },
    Put(Expr),
}

#[derive(Clone, Debug)]
pub struct Function {
    /// Those of the parameters come first. The last parameter is a number that limits recursion.
    pub vars: Vec<Ty>,
    pub params: usize,
    pub restrict: Vec<bool>,
    pub ret: Ty,
    pub body: Vec<Stmt>,
    /// The arguments for calling itself at the end, which LLVM turns into a loop.
    pub again: Option<Vec<Expr>>,
    pub result: Expr,
}

pub struct Test {
    pub functions: Vec<Function>,
    /// Calls from outside, of the last functions.
    pub calls: Vec<Stmt>,
    /// How many variables there are for them.
    pub vars: usize,
}

impl Expr {
    fn source(&self) -> String {
        match self {
            Expr::Const(value) => value.to_string(),
            Expr::Load(place) => place.source(),
            Expr::Add(left, right) => format!("(({} + {}) & 1023)", left.source(), right.source()),
            Expr::AddressOf(place) => format!("&{}", place.source()),
            Expr::Moved(pointer) => format!("({} + Z)", pointer.base()),
            Expr::ThroughNumber(pointer) => format!("({} as usize as *i32)", pointer.base()),
            Expr::ThroughDistance(pointer) => {
                format!("(((({} as *u8) - (1 as *u8)) as usize + 1) as *i32)", pointer.base())
            }
            Expr::Compare(..) => format!("(if {} {{ 0 }} else {{ 1 }})", self.is_even()),
            Expr::Choose(condition, values) => {
                let [even, odd] = values.each_ref().map(Expr::source);
                format!("(if {} {{ {even} }} else {{ {odd} }})", condition.is_even())
            }
            Expr::Rest(slice, from) => format!("&{}[{from}..]", slice.base()),
            Expr::SomeNumbers(from, to) => format!("&NUMBERS[Z + {from}..Z + {to}]"),
            Expr::All(object) => format!("&{}.all[..]", object.base()),
            Expr::Some(pointer) => format!("Maybe::Some({})", pointer.source()),
            Expr::None => "Maybe::None".into(),
            Expr::Small(parts) => {
                let [pointer, number] = parts.each_ref().map(Expr::source);
                format!("H {{ p: {pointer}, n: {number} }}")
            }
        }
    }

    /// The condition that this number is even.
    fn is_even(&self) -> String {
        let Expr::Compare(comparison, ty, pointers) = self else {
            return format!("({}) & 1 == 0", self.source());
        };
        let [left, right] = pointers.each_ref().map(Expr::base);
        match (comparison, ty) {
            (Comparison::Equal, _) => format!("{left} == {right}"),
            (Comparison::NotLessOrGreater, _) => format!("{left} <= {right} && {left} >= {right}"),
            (Comparison::Called, Ty::Object) => format!("same_object({left}, {right})"),
            (Comparison::Called, _) => format!("same({left}, {right})"),
            (Comparison::CalledWithBoth, Ty::Object) => format!("same_objects(({left}, {right}))"),
            (Comparison::CalledWithBoth, _) => format!("same_pair(Pair {{ p: {left}, q: {right} }})"),
        }
    }

    /// With parentheses if something can't follow it directly.
    fn base(&self) -> String {
        match self {
            Expr::Load(Place::Deref(_)) => format!("({})", self.source()),
            Expr::Load(_) | Expr::Choose(..) => self.source(),
            _ => format!("({})", self.source()),
        }
    }
}

impl Place {
    fn source(&self) -> String {
        let index = |index: &Expr| match index {
            Expr::Const(value) => (value % 2).to_string(),
            index => format!("({} & 1) as usize", index.base()),
        };
        match self {
            Place::Var(var) => format!("v{var}"),
            Place::VarField(var, field) => format!("v{var}.{}", field.1),
            Place::Deref(pointer) => format!("*{}", pointer.base()),
            Place::Field(object, field) => format!("{}.{}", object.base(), field.1),
            Place::Element(object, at) => format!("{}.all[{}]", object.base(), index(at)),
            Place::Item(slice, at) => format!("{}[{}]", slice.base(), index(at)),
            Place::Number(at) => format!("NUMBERS[Z + {at}]"),
            Place::Known(at) => format!("NUMBERS[{at}]"),
            Place::Object(at) => format!("OBJECTS[Z + {at}]"),
            Place::KnownObject(at) => format!("OBJECTS[{at}]"),
            Place::Hold => "HOLD".into(),
            Place::Link => "LINK".into(),
        }
    }
}

/// The compiler refuses calls with arguments that are obviously the same, so they get names first.
fn call(test: usize, function: usize, args: &[Expr], limit: &str) -> String {
    let values = args.iter().enumerate().map(|(index, arg)| format!("let a{index} = {}; ", arg.source()));
    let names: String = (0..args.len()).map(|index| format!("a{index}, ")).collect();
    format!("{}f{test}_{function}({names}{limit})", values.collect::<String>())
}

fn write_block(block: &[Stmt], test: usize, depth: &str, out: &mut String) {
    let inner = format!("{depth}    ");
    for stmt in block {
        out.push_str(depth);
        match stmt {
            Stmt::Let(var, _, value) => writeln!(out, "let mut v{var} = {};", value.source()),
            Stmt::Set(place, _, value) => writeln!(out, "{} = {};", place.source(), value.source()),
            Stmt::Put(value) => writeln!(out, "put({});", value.source()),
            Stmt::If(condition, [even, odd]) => {
                writeln!(out, "if {} {{", condition.is_even()).unwrap();
                write_block(even, test, &inner, out);
                writeln!(out, "{depth}}} else {{").unwrap();
                write_block(odd, test, &inner, out);
                writeln!(out, "{depth}}}")
            }
            Stmt::Repeat { counter, count, is_known, body } => {
                let unknown = if *is_known { "" } else { " + Z as i32" };
                writeln!(out, "let mut v{counter} = 0;\n{depth}while v{counter} < {count}{unknown} {{")
                    .unwrap();
                write_block(body, test, &inner, out);
                writeln!(out, "{inner}v{counter} += 1;\n{depth}}}")
            }
            Stmt::Match(value, var, body) => {
                writeln!(out, "if let Maybe::Some(v{var}) = {} {{", value.source()).unwrap();
                write_block(body, test, &inner, out);
                writeln!(out, "{depth}}}")
            }
            Stmt::Call { function, args, into, deeper } => {
                let call = call(test, *function, args, if *deeper { "n - 1" } else { "n" });
                match into {
                    Some(var) => writeln!(out, "let mut v{var} = {{ {call} }};"),
                    None if *deeper => writeln!(out, "if n > 0 {{ {call}; }}"),
                    None => writeln!(out, "{{ {call}; }}"),
                }
            }
        }
        .unwrap();
    }
}

impl Test {
    pub fn write(&self, index: usize, out: &mut String) {
        for (number, function) in self.functions.iter().enumerate() {
            let params = function.vars[..function.params - 1].iter().zip(&function.restrict).enumerate();
            let params = params.map(|(var, (ty, restrict))| {
                let restrict = if *restrict && ty.is_pointer() { "restrict " } else { "" };
                format!("{restrict}v{var}: {}, ", ty.written())
            });
            let (params, ret) = (params.collect::<String>(), function.ret.written());
            writeln!(out, "fn f{index}_{number}({params}n: i32) -> {ret} {{").unwrap();
            write_block(&function.body, index, "    ", out);
            if let Some(args) = &function.again {
                let call = call(index, number, args, "n - 1");
                writeln!(out, "    if n > 0 {{ return {{ {call} }}; }}").unwrap();
            }
            writeln!(out, "    {}\n}}", function.result.source()).unwrap();
        }
        writeln!(out, "fn test{index}() {{\n    start();\n    let n = 3;").unwrap();
        write_block(&self.calls, index, "    ", out);
        writeln!(out, "    finish();\n}}\n").unwrap();
    }
}
