//! The data structures of the HIR.

use crust_resolve::{AdtId, FnId, PrimitiveType};
use crust_source::{IdVec, Ident, Span, Symbol};
pub use crust_syntax::ast::{BinaryOp, Shape, UnaryOp};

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
    pub adts: IdVec<AdtId, Adt>,
    /// Every type written in the program. A type comes after those inside it.
    pub types: IdVec<TypeRefId, TypeRef>,
    pub main: Option<FnId>,
}

/// A type that the program defines ("algebraic data type").
pub struct Adt {
    pub name: Ident,
    /// A struct has exactly one.
    pub variants: Vec<Variant>,
}

pub struct Variant {
    pub name: Ident,
    pub shape: Shape,
    /// Each has a different name.
    pub fields: Vec<Field>,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    /// `None` in a [`Shape::Tuple`].
    pub name: Option<Ident>,
    pub ty: TypeRefId,
}

pub struct Function {
    pub name: Ident,
    /// The type of the `impl` block it is in.
    pub owner: Option<AdtId>,
    pub is_extern: bool,
    /// Whether the first parameter is `self`, so that the function can be called as a method.
    pub has_receiver: bool,
    /// Whether the signature has a syntax error. The parameters may then be incomplete.
    pub is_broken: bool,
    pub params: Vec<(Ident, TypeRefId)>,
    /// `None` when no type is written, which means `()`.
    pub ret: Option<TypeRefId>,
    /// `None` for `extern` functions.
    pub body: Option<Body>,
    pub span: Span,
}

/// A type written in the source.
#[derive(Clone, Debug)]
pub struct TypeRef {
    pub kind: TypeRefKind,
    pub span: Span,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TypeRefKind {
    Primitive(PrimitiveType),
    Unit,
    /// Has at least one part.
    Tuple(Vec<TypeRefId>),
    Adt(AdtId),
    Pointer {
        mutable: bool,
        to: TypeRefId,
    },
    /// `*[T]`, or `*const [T]`
    Slice {
        mutable: bool,
        of: TypeRefId,
    },
    Array {
        of: TypeRefId,
        len: u64,
    },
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
    Char(char),
    Str(Symbol),
    /// Text for C, without the zero byte at its end.
    CStr(Symbol),
    Local(LocalId),
    Fn(FnId),
    /// `P::new`. Type checking finds out what it is.
    TypeMember {
        ty: TypeRefId,
        name: Ident,
    },
    /// A new value of a struct. The fields are in the order they are written, by their index in the variant, and
    /// each is there exactly once.
    Construct {
        adt: AdtId,
        variant: u32,
        fields: Vec<(u32, ExprId)>,
    },
    /// Without values, this is `()`.
    Tuple(Vec<ExprId>),
    Array(Vec<ExprId>),
    /// An array with the same value `len` times.
    Repeat {
        value: ExprId,
        len: u64,
    },
    Field {
        base: ExprId,
        name: Ident,
    },
    MethodCall {
        base: ExprId,
        name: Ident,
        args: Vec<ExprId>,
    },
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
    /// `&base[from..to]`: a pointer to some of the values in an array, a slice or behind a pointer, or a part of a
    /// text. Without its ends, it starts at the first value and goes on to the last.
    Slice {
        base: ExprId,
        from: Option<ExprId>,
        to: Option<ExprId>,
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
    /// Ends the program with a message.
    Panic(Symbol),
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
    /// Whether it can be on the left side of an assignment, as far as that is known without types.
    pub fn is_place(&self) -> bool {
        use ExprKind::*;
        matches!(self, Local(_) | Deref(_) | Index { .. } | Field { .. } | Error)
    }

    /// Calls `visit` for each expression directly inside this one, in the order they are evaluated.
    pub fn for_each_child(&self, mut visit: impl FnMut(ExprId)) {
        match self {
            ExprKind::Unary { operand: only, .. }
            | ExprKind::AddressOf(only)
            | ExprKind::Deref(only)
            | ExprKind::Field { base: only, .. }
            | ExprKind::Cast { value: only, .. }
            | ExprKind::Repeat { value: only, .. }
            | ExprKind::Loop { body: only } => {
                visit(*only);
            }
            ExprKind::Slice { base, from, to } => {
                visit(*base);
                from.iter().chain(to).copied().for_each(visit);
            }
            // The right side of an assignment comes before the place.
            ExprKind::Binary { left: first, right: second, .. }
            | ExprKind::Index { base: first, index: second }
            | ExprKind::Assign { value: first, place: second }
            | ExprKind::AssignOp { value: first, place: second, .. } => {
                visit(*first);
                visit(*second);
            }
            ExprKind::Call { callee: first, args } | ExprKind::MethodCall { base: first, args, .. } => {
                visit(*first);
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
            ExprKind::Construct { fields, .. } => fields.iter().for_each(|(_, value)| visit(*value)),
            ExprKind::Tuple(values) | ExprKind::Array(values) => values.iter().copied().for_each(visit),
            ExprKind::Block { stmts, tail } => stmts.iter().chain(tail).copied().for_each(visit),
            ExprKind::Int { .. }
            | ExprKind::Float { .. }
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::CStr(_)
            | ExprKind::Local(_)
            | ExprKind::Fn(_)
            | ExprKind::TypeMember { .. }
            | ExprKind::Break
            | ExprKind::Continue
            | ExprKind::Panic(_)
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
