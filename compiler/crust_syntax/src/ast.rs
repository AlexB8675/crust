//! The syntax tree: the program exactly as written, before names or types mean anything.
//!
//! Where the source has a mistake, the tree has an `Error` node, and later stages stay quiet about it.

use crust_source::{Ident, Span, Symbol};

crust_source::define_id!(
    /// A number given to every expression, `let` and parameter of a file, so later stages can refer to it.
    pub struct NodeId
);

#[derive(Clone, Debug)]
pub struct File {
    pub items: Vec<Item>,
    /// How many [`NodeId`]s the file uses.
    pub node_count: u32,
}

#[derive(Clone, Debug)]
pub enum Item {
    Fn(FnItem),
    Extern(ExternBlock),
    Struct(StructItem),
    Impl(ImplItem),
    Error(Span),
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

/// How the fields of a struct are written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    /// `struct Marker;`
    Unit,
    /// `struct Meters(f64);`
    Tuple,
    /// `struct P { x: f64 }`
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
    pub name: Ident,
    pub ty: TypeExpr,
}

#[derive(Clone, Debug)]
pub enum TypeExpr {
    Name {
        id: NodeId,
        name: Ident,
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
            TypeExpr::Name { name, .. } => name.span,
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
    Let { id: NodeId, mutable: bool, name: Ident, ty: Option<TypeExpr>, init: Option<Expr>, span: Span },
    Expr(Expr),
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: NodeId,
    pub kind: ExprKind,
    pub span: Span,
}

/// A name, with those of what it is in: `length`, or `Point::length`.
#[derive(Clone, Debug)]
pub struct Path {
    /// Empty for most names, and an empty list needs no memory of its own.
    pub prefix: Vec<Ident>,
    pub name: Ident,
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
    While {
        cond: Box<Expr>,
        body: Block,
    },
    Block(Block),
    Return(Option<Box<Expr>>),
    Break,
    Continue,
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
