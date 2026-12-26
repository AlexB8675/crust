//! The syntax tree: the program exactly as written, before names or types mean anything.
//!
//! Where the source has a mistake, the tree has an `Error` node, and later stages stay quiet about it.

use crust_source::{Ident, Interner, Span, Symbol};
use rustc_hash::FxHashSet;

crust_source::define_id!(
    /// A number given to every expression, parameter and name in a pattern, so later stages can refer to it.
    pub struct NodeId
);

#[derive(Clone, Debug)]
pub struct File {
    pub items: Vec<Item>,
    /// How many [`NodeId`]s the file uses.
    pub node_count: u32,
    pub lost: Lost,
}

/// What may be missing in a syntax tree because a part of the file couldn't be read.
#[derive(Clone, Debug, Default)]
pub struct Lost {
    /// The names in these parts, whatever they stand for.
    pub names: FxHashSet<Symbol>,
    /// Whether there was something without a name, so that anything may be missing.
    pub anything: bool,
}

impl Lost {
    /// Whether something with this name may have been lost, so that nobody should complain about it.
    pub fn may_have(&self, name: Symbol) -> bool {
        self.anything || self.names.contains(&name)
    }

    pub fn add(&mut self, other: &Self) {
        self.names.extend(&other.names);
        self.anything |= other.anything;
    }
}

impl File {
    /// About how many bytes of source it stands for, to divide work on it with `crust_source::parallel`.
    pub fn weight(&self) -> usize {
        self.node_count as usize * 8
    }
}

#[derive(Clone, Debug)]
pub enum Item {
    Use(UseItem),
    Fn(FnItem),
    Extern(ExternBlock),
    Struct(StructItem),
    Enum(EnumItem),
    Impl(ImplItem),
    /// `const N: usize = 4;`
    Const(GlobalItem),
    /// `static TABLE: [u8; 2] = [1, 2];` or `static mut COUNT: i32 = 0;`
    Static(GlobalItem),
    Error(Span),
}

impl Item {
    /// The name that it defines. A `use` or an `extern` block can bring in several, and an `impl` block defines none.
    pub fn name(&self) -> Option<Ident> {
        match self {
            Item::Fn(item) => Some(item.name),
            Item::Struct(item) => Some(item.name),
            Item::Enum(item) => Some(item.name),
            Item::Const(item) | Item::Static(item) => Some(item.name),
            Item::Use(_) | Item::Extern(_) | Item::Impl(_) | Item::Error(_) => None,
        }
    }

    /// Whether other modules can use it, for those that can have a `pub`.
    pub fn is_pub_mut(&mut self) -> Option<&mut bool> {
        match self {
            Item::Use(item) => Some(&mut item.is_pub),
            Item::Fn(item) => Some(&mut item.is_pub),
            Item::Struct(item) => Some(&mut item.is_pub),
            Item::Enum(item) => Some(&mut item.is_pub),
            Item::Const(item) | Item::Static(item) => Some(&mut item.is_pub),
            Item::Extern(_) | Item::Impl(_) | Item::Error(_) => None,
        }
    }
}

/// `use a::b;`, or `pub use a::b;` if other modules can use the name too.
#[derive(Clone, Debug)]
pub struct UseItem {
    pub is_pub: bool,
    /// `None` if nothing of it could be read.
    pub tree: Option<UseTree>,
    /// Whether it has a syntax error. Names that it should bring in may then be missing.
    pub is_broken: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum UseTree {
    /// `a::b`, or `a::b as c`
    Name { path: Path, rename: Option<Ident> },
    /// `a::{b, c::d}`
    Group { prefix: Path, trees: Vec<UseTree> },
}

#[derive(Clone, Debug)]
pub struct FnItem {
    pub is_pub: bool,
    pub name: Ident,
    /// The `self` that makes a function a method. It is not in `params`.
    pub receiver: Option<Receiver>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    /// `None` for functions in an `extern` block.
    pub body: Option<Block>,
    /// Whether the part before the body has a syntax error. The parameters may then be incomplete.
    pub signature_is_broken: bool,
    pub span: Span,
}

/// `extern "C" { … }`: functions that are defined in another language.
#[derive(Clone, Debug)]
pub struct ExternBlock {
    pub fns: Vec<FnItem>,
    pub span: Span,
}

/// `impl P { … }`: functions that belong to a type.
#[derive(Clone, Debug)]
pub struct ImplItem {
    pub ty: TypeExpr,
    pub fns: Vec<FnItem>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct StructItem {
    pub is_pub: bool,
    pub name: Ident,
    pub shape: Shape,
    pub fields: Vec<FieldItem>,
    /// Whether it has a syntax error. The fields may then be incomplete.
    pub is_broken: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct EnumItem {
    pub is_pub: bool,
    pub name: Ident,
    pub variants: Vec<VariantItem>,
    /// Whether it has a syntax error. The variants may then be incomplete.
    pub is_broken: bool,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct VariantItem {
    pub name: Ident,
    pub shape: Shape,
    pub fields: Vec<FieldItem>,
}

/// A constant or a global variable.
#[derive(Clone, Debug)]
pub struct GlobalItem {
    pub is_pub: bool,
    /// Whether it is a `static mut`.
    pub mutable: bool,
    pub name: Ident,
    pub ty: TypeExpr,
    pub value: Expr,
    pub span: Span,
}

/// How the fields of a struct or a variant are written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    /// `struct Marker;`, or `Null` in an enum.
    Unit,
    /// `struct Meters(f64);`, or `Number(f64)`.
    Tuple,
    /// `struct P { x: f64 }`, or `Pair { a: i32 }`.
    Named,
}

#[derive(Clone, Debug)]
pub struct FieldItem {
    pub is_pub: bool,
    /// `None` in a [`Shape::Tuple`].
    pub name: Option<Ident>,
    pub ty: TypeExpr,
}

/// The first parameter of a method.
#[derive(Clone, Copy, Debug)]
pub struct Receiver {
    pub id: NodeId,
    pub kind: ReceiverKind,
    /// Where its `restrict` is, if it has one.
    pub restrict: Option<Span>,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReceiverKind {
    /// `self`
    Value,
    /// `*self`, or `*const self` if it isn't mutable.
    Pointer { mutable: bool },
}

#[derive(Clone, Debug)]
pub struct Param {
    pub id: NodeId,
    /// Where its `restrict` is, if it has one.
    pub restrict: Option<Span>,
    pub name: Ident,
    pub ty: TypeExpr,
}

#[derive(Clone, Debug)]
pub enum TypeExpr {
    Name {
        id: NodeId,
        path: Path,
    },
    Unit(Span),
    /// At least one type in parentheses. A single one has a `,` after it.
    Tuple(Vec<TypeExpr>, Span),
    /// `*T`, or `*const T` if it isn't mutable.
    Pointer {
        mutable: bool,
        to: Box<TypeExpr>,
        span: Span,
    },
    /// `*[T]`, or `*const [T]` if it isn't mutable.
    Slice {
        mutable: bool,
        of: Box<TypeExpr>,
        span: Span,
    },
    /// `[T; 3]`
    Array {
        of: Box<TypeExpr>,
        len: Box<Expr>,
        span: Span,
    },
    Error(Span),
}

impl TypeExpr {
    pub fn span(&self) -> Span {
        match self {
            TypeExpr::Name { path, .. } => path.span(),
            TypeExpr::Unit(span)
            | TypeExpr::Tuple(_, span)
            | TypeExpr::Pointer { span, .. }
            | TypeExpr::Slice { span, .. }
            | TypeExpr::Array { span, .. }
            | TypeExpr::Error(span) => *span,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// The last expression, when no `;` follows it. It is the value of the block.
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Let { pattern: Pattern, ty: Option<TypeExpr>, init: Option<Expr>, span: Span },
    Expr(Expr),
}

/// What a value is compared with. It can give names to parts of the value.
#[derive(Clone, Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatternKind {
    /// `_`
    Any,
    /// `name`, which can also be a constant or a struct without fields, or `mut name`.
    Bind {
        id: NodeId,
        mutable: bool,
        name: Ident,
    },
    /// A number, a character, a text, `true` or `false`.
    Literal(Box<Expr>),
    /// `from..=to`, between two literals or names of constants.
    Range {
        from: Box<Expr>,
        to: Box<Expr>,
    },
    /// `&p`
    Pointer(Box<Pattern>),
    /// `(p, q)`. Without patterns, this is `()`.
    Tuple(Vec<Pattern>),
    /// `V::Null`
    Path {
        id: NodeId,
        path: Path,
    },
    /// `V::Number(p)`
    TupleStruct {
        id: NodeId,
        path: Path,
        fields: Vec<Pattern>,
    },
    /// `V::Pair { a: p, b, .. }`
    Struct {
        id: NodeId,
        path: Path,
        fields: Vec<FieldPattern>,
        /// Whether it ends with `..`, so that fields can be left out.
        rest: bool,
    },
    /// `p | q`, with at least two patterns.
    Or(Vec<Pattern>),
    Error,
}

/// `x: p` in a pattern. `x` alone stands for `x: x`.
#[derive(Clone, Debug)]
pub struct FieldPattern {
    pub name: Ident,
    pub pattern: Pattern,
}

/// `pattern if guard => body` in a `match`.
#[derive(Clone, Debug)]
pub struct Arm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: NodeId,
    pub kind: ExprKind,
    pub span: Span,
}

/// A name, with those of what it is in: `length`, `Point::length`, or `shapes::Point::length`.
#[derive(Clone, Debug)]
pub struct Path {
    /// Empty for most names, and an empty list needs no memory of its own.
    pub prefix: Vec<Ident>,
    pub name: Ident,
}

impl Path {
    pub fn span(&self) -> Span {
        self.prefix.first().map_or(self.name.span, |first| first.span.to(self.name.span))
    }

    /// The path as it is written.
    pub fn text(&self, names: &Interner) -> String {
        let all: Vec<&str> =
            self.prefix.iter().chain([&self.name]).map(|name| names.get(name.name)).collect();
        all.join("::")
    }
}

/// `x: 1` in a struct literal. `x` alone stands for `x: x`.
#[derive(Clone, Debug)]
pub struct FieldValue {
    pub name: Ident,
    pub value: Expr,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int {
        value: u128,
        suffix: Option<Symbol>,
    },
    Float {
        text: Symbol,
        suffix: Option<Symbol>,
    },
    Bool(bool),
    Char(char),
    Str(Symbol),
    /// `c"text"`, without the zero byte at its end.
    CStr(Symbol),
    Path(Path),
    /// `(a, b)`. Without values, this is `()`.
    Tuple(Vec<Expr>),
    /// `[a, b]`
    Array(Vec<Expr>),
    /// `[value; len]`
    Repeat {
        value: Box<Expr>,
        len: Box<Expr>,
    },
    /// `from..to`, or `from..=to` if it includes its end.
    Range {
        from: Option<Box<Expr>>,
        to: Option<Box<Expr>>,
        inclusive: bool,
    },
    /// `P { x: 1 }`
    StructLiteral {
        path: Path,
        fields: Vec<FieldValue>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Field {
        base: Box<Expr>,
        /// A number for a tuple.
        name: Ident,
    },
    MethodCall {
        base: Box<Expr>,
        name: Ident,
        args: Vec<Expr>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<Expr>,
    },
    /// `&x`
    AddressOf(Box<Expr>),
    /// `*p`
    Deref(Box<Expr>),
    Index {
        base: Box<Expr>,
        index: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Cast {
        value: Box<Expr>,
        ty: TypeExpr,
    },
    Assign {
        place: Box<Expr>,
        value: Box<Expr>,
    },
    AssignOp {
        op: BinaryOp,
        place: Box<Expr>,
        value: Box<Expr>,
    },
    If {
        cond: Box<Expr>,
        then: Block,
        otherwise: Option<Box<Expr>>,
    },
    /// `if let pattern = value { … }`
    IfLet {
        pattern: Pattern,
        value: Box<Expr>,
        then: Block,
        otherwise: Option<Box<Expr>>,
    },
    Match {
        value: Box<Expr>,
        arms: Vec<Arm>,
    },
    /// Repeats until a `break`, whose value it has.
    Loop {
        label: Option<Ident>,
        body: Block,
    },
    While {
        label: Option<Ident>,
        cond: Box<Expr>,
        body: Block,
    },
    /// `while let pattern = value { … }`
    WhileLet {
        label: Option<Ident>,
        pattern: Pattern,
        value: Box<Expr>,
        body: Block,
    },
    /// `for pattern in values { … }`. The values can be a [`Range`](Self::Range).
    For {
        label: Option<Ident>,
        pattern: Pattern,
        values: Box<Expr>,
        body: Block,
    },
    Block(Block),
    Return(Option<Box<Expr>>),
    /// `break 'label value`. Without a label, it leaves the innermost loop.
    Break {
        label: Option<Ident>,
        value: Option<Box<Expr>>,
    },
    Continue {
        label: Option<Ident>,
    },
    /// `panic!("text")`
    Panic(Symbol),
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl UnaryOp {
    pub fn symbol(self) -> &'static str {
        match self {
            UnaryOp::Neg => "-",
            UnaryOp::Not => "!",
        }
    }
}

impl BinaryOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Rem => "%",
            BinaryOp::BitAnd => "&",
            BinaryOp::BitOr => "|",
            BinaryOp::BitXor => "^",
            BinaryOp::Shl => "<<",
            BinaryOp::Shr => ">>",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
        }
    }

    /// How tightly the operator binds. Higher binds tighter. `||` is 1 and `&&` is 2.
    pub fn precedence(self) -> u8 {
        use BinaryOp::*;
        match self {
            Eq | Ne | Lt | Le | Gt | Ge => 3,
            BitOr => 4,
            BitXor => 5,
            BitAnd => 6,
            Shl | Shr => 7,
            Add | Sub => 8,
            Mul | Div | Rem => 9,
        }
    }

    pub fn is_comparison(self) -> bool {
        use BinaryOp::*;
        matches!(self, Eq | Ne | Lt | Le | Gt | Ge)
    }

    pub fn is_shift(self) -> bool {
        matches!(self, BinaryOp::Shl | BinaryOp::Shr)
    }
}
