//! The data structures of the HIR.

use crust_resolve::{
    AdtId, AdtNames, ConstId, FnId, LibraryId, ModuleId, ModuleTree, PrimitiveType, StaticId,
};
use crust_source::{IdVec, Ident, Interner, Span, Symbol};
use crust_syntax::ast::Lost;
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
    /// A loop in a [`Body`], counted in the order in which they start.
    pub struct LoopId
);

crust_source::define_id!(
    /// A type written in the source, in [`Program::types`].
    pub struct TypeRefId
);

crust_source::define_id!(
    /// The length of an array, in [`Program::lengths`].
    pub struct LengthId
);

pub struct Program {
    pub modules: ModuleTree,
    pub fns: IdVec<FnId, Function>,
    pub adts: IdVec<AdtId, Adt>,
    pub consts: IdVec<ConstId, Global>,
    pub statics: IdVec<StaticId, Global>,
    /// The lengths of arrays, except for those that are just a number.
    pub lengths: IdVec<LengthId, Body>,
    /// Every type written in the program. A type comes after those inside it.
    pub types: IdVec<TypeRefId, TypeRef>,
    pub main: Option<FnId>,
    pub adt_names: AdtNames,
    /// What may be missing in each library because it couldn't be read.
    pub lost: IdVec<LibraryId, Lost>,
}

/// A type that the program defines ("algebraic data type").
pub struct Adt {
    pub kind: AdtKind,
    pub name: Ident,
    pub module: ModuleId,
    /// A struct has exactly one.
    pub variants: Vec<Variant>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AdtKind {
    Struct,
    Enum,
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
    /// Whether every module that can use the type can use the field. In a variant of an enum, that is always so.
    pub is_pub: bool,
}

pub struct Function {
    pub name: Ident,
    pub module: ModuleId,
    pub is_pub: bool,
    /// The type of the `impl` block it is in.
    pub owner: Option<AdtId>,
    pub is_extern: bool,
    /// Whether the first parameter is `self`, so that the function can be called as a method.
    pub has_receiver: bool,
    /// Whether the signature has a syntax error. The parameters may then be incomplete.
    pub is_broken: bool,
    pub params: Vec<Param>,
    /// `None` when no type is written, which means `()`.
    pub ret: Option<TypeRefId>,
    /// `None` for `extern` functions.
    pub body: Option<Body>,
    pub span: Span,
}

#[derive(Clone, Copy, Debug)]
pub struct Param {
    pub name: Ident,
    pub ty: TypeRefId,
    /// Where its `restrict` is, if it has one.
    pub restrict: Option<Span>,
}

/// A constant or a global variable.
pub struct Global {
    pub name: Ident,
    /// Whether it is a `static mut`.
    pub mutable: bool,
    pub ty: TypeRefId,
    /// Its value.
    pub body: Body,
}

/// How many values an array has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Length {
    Known(u64),
    /// It is calculated while the program is compiled.
    Calculated(LengthId),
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
        len: Length,
    },
    Error,
}

pub struct Body {
    /// The module it is written in, which decides what it can use.
    pub module: ModuleId,
    pub locals: IdVec<LocalId, Local>,
    pub exprs: IdVec<ExprId, Expr>,
    /// The block of a function, or the value of a constant.
    pub root: ExprId,
}

pub struct Local {
    pub name: Ident,
    pub mutable: bool,
}

/// What a value is compared with, and the variables that parts of it are put into.
#[derive(Clone, Debug)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub enum PatternKind {
    /// `_`
    Any,
    /// A variable. In a [`PatternKind::Or`], each alternative has the same ones.
    Bind(LocalId),
    /// A number, a character, a text, `true` or `false`, a number with a `-`, or a constant.
    Literal(ExprId),
    /// From the first of two such values to the second one, which is included.
    Range(ExprId, ExprId),
    /// `&p`: a pointer to something that fits `p`.
    Pointer(Box<Pattern>),
    /// Without patterns, this is `()`.
    Tuple(Vec<Pattern>),
    /// A struct, or a variant of an enum. The fields are listed by their index in the variant, at most once each.
    /// Those that are missing can be anything.
    Adt { adt: AdtId, variant: u32, fields: Vec<(u32, Pattern)> },
    /// Has at least two alternatives.
    Or(Vec<Pattern>),
    /// Stands for a pattern that has been reported. The ones inside it can still define variables.
    Error(Vec<Pattern>),
}

/// `pattern if guard => body`
#[derive(Clone, Debug)]
pub struct Arm {
    pub pattern: Pattern,
    pub guard: Option<ExprId>,
    pub body: ExprId,
}

/// What a [`ExprKind::Match`] is in the source.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MatchSource {
    /// Has an arm for every value.
    Match,
    /// An `if let` or `while let`. The second arm, if there is one, is the `else`. Nothing happens if there is none
    /// and the first arm doesn't fit.
    IfLet,
}

/// What an [`ExprKind::For`] goes through.
#[derive(Clone, Copy, Debug)]
pub enum ForValues {
    /// The whole numbers from the first one on. The last one is only part of it if it is `inclusive`.
    Range { from: ExprId, to: ExprId, inclusive: bool },
    /// The values in an array or a slice.
    Each(ExprId),
}

/// How a [`ExprKind::Loop`] is written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoopSource {
    Loop,
    /// `while cond { … }` stands for `loop { if cond { … } else { break; } }`.
    While,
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
    Const(ConstId),
    Static(StaticId),
    Fn(FnId),
    /// `P::new`. Type checking finds out what it is.
    TypeMember {
        ty: TypeRefId,
        name: Ident,
    },
    /// A new value of a struct or an enum. The fields are in the order they are written, by their index in the
    /// variant, and each is there exactly once.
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
        len: Length,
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
        pattern: Pattern,
        /// `None` when no type is written.
        ty: Option<TypeRefId>,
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
    /// Runs the first arm that fits the value.
    Match {
        value: ExprId,
        arms: Vec<Arm>,
        source: MatchSource,
    },
    /// Repeats until a `Break` with its id. Only that of a `loop` can have a value.
    Loop {
        id: LoopId,
        source: LoopSource,
        body: ExprId,
    },
    /// The values are read once, before the first round. In each round, one of them goes into the pattern.
    For {
        id: LoopId,
        pattern: Pattern,
        values: ForValues,
        body: ExprId,
    },
    Break {
        target: LoopId,
        value: Option<ExprId>,
    },
    Continue {
        target: LoopId,
    },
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

impl AdtKind {
    /// The word for it in the source.
    pub fn name(self) -> &'static str {
        match self {
            AdtKind::Struct => "struct",
            AdtKind::Enum => "enum",
        }
    }
}

impl Adt {
    /// Whether this is an enum without fields in any of its variants. Its values can be compared, and are numbers.
    pub fn is_plain_enum(&self) -> bool {
        self.kind == AdtKind::Enum && self.variants.iter().all(|variant| variant.fields.is_empty())
    }

    /// The name of a variant as it is used in the module of the enum: `Value::Null`, or only `Point` for a struct.
    pub fn variant_name(&self, variant: u32, names: &Interner) -> String {
        let name = names.get(self.name.name);
        match self.kind {
            AdtKind::Struct => name.into(),
            AdtKind::Enum => format!("{name}::{}", names.get(self.variants[variant as usize].name.name)),
        }
    }
}

impl Pattern {
    /// The patterns directly inside this one, in the order of the source.
    pub fn parts(&self) -> impl Iterator<Item = &Pattern> {
        let (patterns, fields): (&[Pattern], &[(u32, Pattern)]) = match &self.kind {
            PatternKind::Pointer(inner) => (std::slice::from_ref(inner), &[]),
            PatternKind::Tuple(parts) | PatternKind::Or(parts) | PatternKind::Error(parts) => (parts, &[]),
            PatternKind::Adt { fields, .. } => (&[], fields),
            PatternKind::Any | PatternKind::Bind(_) | PatternKind::Literal(_) | PatternKind::Range(..) => {
                (&[], &[])
            }
        };
        patterns.iter().chain(fields.iter().map(|(_, pattern)| pattern))
    }

    pub fn has_variables(&self) -> bool {
        matches!(self.kind, PatternKind::Bind(_)) || self.parts().any(Pattern::has_variables)
    }

    /// Calls `visit` for each literal in this pattern.
    pub fn for_each_literal(&self, visit: &mut impl FnMut(ExprId)) {
        match self.kind {
            PatternKind::Literal(literal) => visit(literal),
            PatternKind::Range(from, to) => [from, to].into_iter().for_each(visit),
            _ => self.parts().for_each(|part| part.for_each_literal(visit)),
        }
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
        matches!(self, Local(_) | Static(_) | Deref(_) | Index { .. } | Field { .. } | Error)
    }

    /// The number and the body of a loop. What a `for` goes through isn't part of the body, and `break` and `continue`
    /// there mean another loop.
    pub fn as_loop(&self) -> Option<(LoopId, ExprId)> {
        match self {
            ExprKind::Loop { id, body, .. } | ExprKind::For { id, body, .. } => Some((*id, *body)),
            _ => None,
        }
    }

    /// Calls `visit` for each expression directly inside this one, in the order they are evaluated. The literals in
    /// patterns are among them.
    pub fn for_each_child(&self, mut visit: impl FnMut(ExprId)) {
        match self {
            ExprKind::Unary { operand: only, .. }
            | ExprKind::AddressOf(only)
            | ExprKind::Deref(only)
            | ExprKind::Field { base: only, .. }
            | ExprKind::Cast { value: only, .. }
            | ExprKind::Repeat { value: only, .. }
            | ExprKind::Loop { body: only, .. } => {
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
            ExprKind::Let { pattern, init, .. } => {
                init.iter().copied().for_each(&mut visit);
                pattern.for_each_literal(&mut visit);
            }
            ExprKind::Match { value, arms, .. } => {
                visit(*value);
                for Arm { pattern, guard, body } in arms {
                    pattern.for_each_literal(&mut visit);
                    guard.iter().chain([body]).copied().for_each(&mut visit);
                }
            }
            ExprKind::For { pattern, values, body, .. } => {
                match *values {
                    ForValues::Range { from, to, .. } => [from, to].into_iter().for_each(&mut visit),
                    ForValues::Each(values) => visit(values),
                }
                pattern.for_each_literal(&mut visit);
                visit(*body);
            }
            ExprKind::Return(value) | ExprKind::Break { value, .. } => {
                value.iter().copied().for_each(visit);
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
            | ExprKind::Const(_)
            | ExprKind::Static(_)
            | ExprKind::Fn(_)
            | ExprKind::TypeMember { .. }
            | ExprKind::Continue { .. }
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
