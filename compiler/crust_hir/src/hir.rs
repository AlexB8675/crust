//! The data structures of the HIR.

use crust_resolve::{FnId, PrimitiveType};
use crust_source::{IdVec, Ident, Span};
pub use crust_syntax::ast::{BinaryOp, UnaryOp};

crust_source::define_id!(
    /// An expression in a [`Body`].
    pub struct ExprId
);

crust_source::define_id!(
    /// A variable or parameter in a [`Body`]. The parameters come first.
    pub struct LocalId
);

crust_source::define_id!(
    /// A type written in the source, in [`Program::types`].
    pub struct TypeRefId
);

pub struct Program {
    pub fns: IdVec<FnId, Function>,
    /// Every type written in the program. A type comes after those inside it.
    pub types: IdVec<TypeRefId, TypeRef>,
    pub main: Option<FnId>,
}

pub struct Function {
    pub name: Ident,
    pub is_extern: bool,
    pub params: Vec<(Ident, TypeRefId)>,
    /// `None` when no type is written, which means `()`.
    pub ret: Option<TypeRefId>,
    /// `None` for `extern` functions.
    pub body: Option<Body>,
    pub span: Span,
}

/// A type written in the source.
#[derive(Clone, Copy, Debug)]
pub struct TypeRef {
    pub kind: TypeRefKind,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TypeRefKind {
    Primitive(PrimitiveType),
    Unit,
    Pointer { mutable: bool, to: TypeRefId },
    Error,
}

pub struct Body {
    pub locals: IdVec<LocalId, Local>,
    pub exprs: IdVec<ExprId, Expr>,
    /// The block of the function.
    pub root: ExprId,
}

pub struct Local {
    pub name: Ident,
    pub mutable: bool,
    /// `None` when no type is written.
    pub ty: Option<TypeRefId>,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int {
        value: u128,
        suffix: Option<PrimitiveType>,
    },
    Float {
        value: FloatValue,
        suffix: Option<PrimitiveType>,
    },
    Bool(bool),
    Local(LocalId),
    Fn(FnId),
    Unary {
        op: UnaryOp,
        operand: ExprId,
    },
    Binary {
        op: BinaryOp,
        left: ExprId,
        right: ExprId,
    },
    /// `&x`
    AddressOf(ExprId),
    /// `*p`
    Deref(ExprId),
    Index {
        base: ExprId,
        index: ExprId,
    },
    Cast {
        value: ExprId,
        ty: TypeRefId,
    },
    Call {
        callee: ExprId,
        args: Vec<ExprId>,
    },
    Let {
        local: LocalId,
        init: Option<ExprId>,
    },
    Assign {
        place: ExprId,
        value: ExprId,
    },
    AssignOp {
        op: BinaryOp,
        place: ExprId,
        value: ExprId,
    },
    /// The branches are blocks, except when this stands for `&&` or `||`. See [`Body::is_block`].
    If {
        cond: ExprId,
        then: ExprId,
        otherwise: Option<ExprId>,
    },
    /// Repeats until a `Break`.
    Loop {
        body: ExprId,
    },
    Break,
    Continue,
    Return(Option<ExprId>),
    Block {
        stmts: Vec<ExprId>,
        tail: Option<ExprId>,
    },
    /// Stands for something that has already been reported.
    Error,
}

impl Program {
    /// The position of a type in the source.
    pub fn type_span(&self, id: TypeRefId) -> Span {
        self.types[id].span
    }
}

impl Body {
    pub fn is_block(&self, id: ExprId) -> bool {
        matches!(self.exprs[id].kind, ExprKind::Block { .. })
    }
}

impl ExprKind {
    /// Calls `visit` for each expression directly inside this one, in the order they are evaluated.
    pub fn for_each_child(&self, mut visit: impl FnMut(ExprId)) {
        match self {
            ExprKind::Unary { operand: only, .. }
            | ExprKind::AddressOf(only)
            | ExprKind::Deref(only)
            | ExprKind::Cast { value: only, .. }
            | ExprKind::Loop { body: only } => {
                visit(*only);
            }
            // The right side of an assignment comes before the place.
            ExprKind::Binary { left: first, right: second, .. }
            | ExprKind::Index { base: first, index: second }
            | ExprKind::Assign { value: first, place: second }
            | ExprKind::AssignOp { value: first, place: second, .. } => {
                visit(*first);
                visit(*second);
            }
            ExprKind::Call { callee, args } => {
                visit(*callee);
                args.iter().copied().for_each(visit);
            }
            ExprKind::If { cond, then, otherwise } => {
                visit(*cond);
                visit(*then);
                otherwise.iter().copied().for_each(visit);
            }
            ExprKind::Let { init: optional, .. } | ExprKind::Return(optional) => {
                optional.iter().copied().for_each(visit);
            }
            ExprKind::Block { stmts, tail } => stmts.iter().chain(tail).copied().for_each(visit),
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Bool(_)
            | ExprKind::Local(_)
            | ExprKind::Fn(_)
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Error => {}
        }
    }
}

/// A number with a decimal point, rounded once for each type it could turn out to have.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct FloatValue {
    pub as_f32: f32,
    pub as_f64: f64,
}

impl FloatValue {
    /// Reads a number the lexer accepted, without its suffix.
    pub(crate) fn parse(digits: &str) -> Self {
        let valid = "the lexer only accepts valid numbers";
        Self { as_f32: digits.parse().expect(valid), as_f64: digits.parse().expect(valid) }
    }
}
