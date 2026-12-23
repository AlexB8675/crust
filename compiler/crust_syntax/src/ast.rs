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
    Error(Span),
}

#[derive(Clone, Debug)]
pub struct FnItem {
    pub is_pub: bool,
    pub name: Ident,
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

#[derive(Clone, Debug)]
pub struct Param {
    pub id: NodeId,
    pub name: Ident,
    pub ty: TypeExpr,
}

#[derive(Clone, Debug)]
pub enum TypeExpr {
    Name(Ident),
    Unit(Span),
    /// `*T`, or `*const T` if it isn't mutable.
    Pointer {
        mutable: bool,
        to: Box<TypeExpr>,
        span: Span,
    },
    Error(Span),
}

impl TypeExpr {
    pub fn span(&self) -> Span {
        match self {
            TypeExpr::Name(name) => name.span,
            TypeExpr::Unit(span) | TypeExpr::Pointer { span, .. } | TypeExpr::Error(span) => *span,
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
    Name(Ident),
    Call {
        callee: Box<Expr>,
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
