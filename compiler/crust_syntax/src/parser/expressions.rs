//! Expressions, by precedence climbing.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Span, Symbol};

use super::recovery::{closing, is_opening};
use super::{MAX_DEPTH, Parser};
use crate::ast::{BinaryOp, Expr, ExprKind, FieldValue, Path, UnaryOp};
use crate::name_problem;
use crate::token::{Token, TokenKind};

/// An operator between two operands.
#[derive(Clone, Copy)]
enum Infix {
    Binary(BinaryOp),
    And,
    Or,
}

/// The operator a token stands for, and how tightly it binds. Higher binds tighter.
fn infix(kind: TokenKind) -> Option<(Infix, u8)> {
    use BinaryOp::*;
    let op = match kind {
        TokenKind::OrOr => return Some((Infix::Or, 1)),
        TokenKind::AndAnd => return Some((Infix::And, 2)),
        TokenKind::EqualEqual => Eq,
        TokenKind::NotEqual => Ne,
        TokenKind::Less => Lt,
        TokenKind::LessEqual => Le,
        TokenKind::Greater => Gt,
        TokenKind::GreaterEqual => Ge,
        TokenKind::Or => BitOr,
        TokenKind::Caret => BitXor,
        TokenKind::And => BitAnd,
        TokenKind::ShiftLeft => Shl,
        TokenKind::ShiftRight => Shr,
        TokenKind::Plus => Add,
        TokenKind::Minus => Sub,
        TokenKind::Star => Mul,
        TokenKind::Slash => Div,
        TokenKind::Percent => Rem,
        _ => return None,
    };
    Some((Infix::Binary(op), op.precedence()))
}

/// The operator in a compound assignment such as `+=`.
fn compound_assignment(kind: TokenKind) -> Option<BinaryOp> {
    use BinaryOp::*;
    Some(match kind {
        TokenKind::PlusEqual => Add,
        TokenKind::MinusEqual => Sub,
        TokenKind::StarEqual => Mul,
        TokenKind::SlashEqual => Div,
        TokenKind::PercentEqual => Rem,
        TokenKind::AndEqual => BitAnd,
        TokenKind::OrEqual => BitOr,
        TokenKind::CaretEqual => BitXor,
        TokenKind::ShiftLeftEqual => Shl,
        TokenKind::ShiftRightEqual => Shr,
        _ => return None,
    })
}

/// Whether this token is a whole value by itself, or stands for one.
fn is_single_value(kind: TokenKind) -> bool {
    use TokenKind::*;
    matches!(
        kind,
        Ident(_) | SelfValue | Int { .. } | Float { .. } | Char(_) | Str(_) | CStr(_) | True | False | Error
    )
}

fn starts_expression(kind: TokenKind) -> bool {
    use TokenKind::*;
    matches!(
        kind,
        Ident(_)
            | SelfValue
            | SelfType
            | Int { .. }
            | Float { .. }
            | Char(_)
            | Str(_)
            | CStr(_)
            | True
            | False
            | LeftParen
            | LeftBrace
            | LeftBracket
            | Minus
            | Star
            | And
            | AndAnd
            | Not
            | If
            | Match
            | While
            | Loop
            | Label(_)
            | Return
            | Break
            | Continue
            | Error
    )
}

/// Whether an expression can go on with this token after one of its values.
pub(super) fn continues_expression(kind: TokenKind) -> bool {
    use TokenKind::*;
    infix(kind).is_some() || matches!(kind, As | Dot | LeftParen | LeftBracket)
}

/// No expression starts with `+`, and none can be `..n`, but they get better errors than a missing argument.
fn starts_argument(kind: TokenKind) -> bool {
    starts_expression(kind) || matches!(kind, TokenKind::Plus | TokenKind::DotDot | TokenKind::DotDotEqual)
}

impl Parser<'_> {
    /// Creates a node on top of the finished ones in the current frame, and checks the height of the tree.
    pub(super) fn expr(&mut self, kind: ExprKind, span: Span) -> Expr {
        self.height += 1;
        if self.depth + self.height > MAX_DEPTH {
            self.too_deep();
        }
        // Whatever the parser gave up in is incomplete, such as an `if` without its `else`.
        let kind = if self.recovery.gave_up { ExprKind::Error } else { kind };
        Expr { id: self.node(), kind, span }
    }

    /// Runs `parse` one level deeper, with a height of its own. Every recursive call goes through here,
    /// so that both the recursion of the parser and the height of the tree stay below [`MAX_DEPTH`].
    pub(super) fn nested(&mut self, parse: impl FnOnce(&mut Self) -> Expr) -> Expr {
        if self.depth >= MAX_DEPTH {
            self.too_deep();
            return self.expr(ExprKind::Error, self.peek().span);
        }
        let height_before = std::mem::take(&mut self.height);
        self.depth += 1;
        let expr = parse(self);
        self.depth -= 1;
        self.height = height_before.max(self.height);
        expr
    }

    /// Reads any expression, assignments and ranges included.
    pub(super) fn expression(&mut self) -> Expr {
        self.nested(|parser| {
            if parser.at_range() {
                return parser.range(None);
            }
            let place = parser.binary(0);
            if parser.at_range() {
                return parser.range(Some(place));
            }
            let kind = parser.peek().kind;
            let op = compound_assignment(kind);
            if op.is_none() && kind != TokenKind::Equal {
                return place;
            }
            parser.advance();
            let value = parser.expression();
            let span = place.span.to(value.span);
            let (place, value) = (Box::new(place), Box::new(value));
            let kind = match op {
                Some(op) => ExprKind::AssignOp { op, place, value },
                None => ExprKind::Assign { place, value },
            };
            parser.expr(kind, span)
        })
    }

    fn at_range(&self) -> bool {
        matches!(self.peek().kind, TokenKind::DotDot | TokenKind::DotDotEqual)
    }

    /// Reads the `..` or `..=` that is next, and the end after it if there is one.
    fn range(&mut self, from: Option<Expr>) -> Expr {
        let operator = self.advance();
        let start = from.as_ref().map_or(operator.span, |from| from.span);
        let inclusive = operator.kind == TokenKind::DotDotEqual;
        let is_block = self.in_condition && self.at(TokenKind::LeftBrace);
        let has_end = inclusive || (starts_expression(self.peek().kind) && !is_block);
        let to = has_end.then(|| Box::new(self.nested(|parser| parser.binary(0))));
        let span = self.span_from(start);
        self.expr(ExprKind::Range { from: from.map(Box::new), to, inclusive }, span)
    }

    /// Reads operands joined by operators that bind at least as tightly as `minimum`.
    fn binary(&mut self, minimum: u8) -> Expr {
        let mut left = self.cast();
        let mut comparisons = 0;
        while let Some((op, precedence)) = infix(self.peek().kind)
            && precedence >= minimum
        {
            let operator = self.advance().span;
            if matches!(op, Infix::Binary(op) if op.is_comparison()) {
                comparisons += 1;
                if comparisons == 2 {
                    self.chained_comparison(operator);
                }
            }
            let right = self.nested(|parser| parser.binary(precedence + 1));
            let span = left.span.to(right.span);
            let (first, second) = (Box::new(left), Box::new(right));
            let kind = match op {
                Infix::Binary(op) if op.is_comparison() && comparisons > 1 => ExprKind::Error,
                Infix::Binary(op) => ExprKind::Binary { op, left: first, right: second },
                Infix::And => ExprKind::And(first, second),
                Infix::Or => ExprKind::Or(first, second),
            };
            left = self.expr(kind, span);
        }
        left
    }

    /// The two signs of `++` or `--`, if they are next.
    fn increment_signs(&self) -> Option<Token> {
        let (first, second) = (self.peek(), self.tokens.get(self.position + 1)?);
        let is_pair = matches!(first.kind, TokenKind::Plus | TokenKind::Minus)
            && second.kind == first.kind
            && second.span.start == first.span.end;
        is_pair.then(|| Token { span: first.span.to(second.span), ..first })
    }

    /// The two signs of `i++` or `i--`, if they are next. In `a--b`, they are two operators instead.
    fn increment_after(&self) -> Option<Token> {
        let signs = self.increment_signs()?;
        let next = self.tokens.get(self.position + 2).map_or(TokenKind::Eof, |next| next.kind);
        // Nothing starts with `+`, so in `i++ - 1` the `-` comes between two values.
        let is_operand = starts_expression(next) && (signs.kind == TokenKind::Minus || infix(next).is_none());
        (!is_operand).then_some(signs)
    }

    /// Reports `++` or `--` before or after `place`, which Crust doesn't have.
    fn increment(&mut self, signs: Token, place: Expr) -> Expr {
        let sign = if signs.kind == TokenKind::Plus { '+' } else { '-' };
        if !matches!(place.kind, ExprKind::Error) {
            self.recovery.count += 1;
            let what = match place.kind {
                ExprKind::Path(Path { ref prefix, name }) if prefix.is_empty() => self.names.get(name.name),
                _ => "…",
            };
            self.out.push(
                Diagnostic::error(Code::E0100, signs.span, format!("Crust has no `{sign}{sign}`"))
                    .help(format!("write `{what} {sign}= 1`")),
            );
        }
        let (first, last) = if signs.span.start < place.span.start {
            (signs.span, place.span)
        } else {
            (place.span, signs.span)
        };
        self.expr(ExprKind::Error, first.to(last))
    }

    fn chained_comparison(&mut self, operator: Span) {
        self.recovery.count += 1;
        self.out.push(
            Diagnostic::error(Code::E0103, operator, "comparisons can't be chained")
                .label("second comparison")
                .help("join two comparisons with `&&`, such as `a < b && b < c`"),
        );
    }

    /// Reads an expression without `&&` and `||`, unless they are in parentheses.
    pub(super) fn comparison(&mut self) -> Expr {
        self.binary(BinaryOp::Eq.precedence())
    }

    /// Reads a value and the conversions after it.
    fn cast(&mut self) -> Expr {
        let mut value = self.unary();
        while self.eat(TokenKind::As) {
            let ty = self.ty();
            let span = value.span.to(ty.span());
            value = self.expr(ExprKind::Cast { value: Box::new(value), ty }, span);
        }
        value
    }

    fn unary(&mut self) -> Expr {
        let start = self.peek().span;
        let kind: fn(Box<Expr>) -> ExprKind = match self.peek().kind {
            TokenKind::Minus => |operand| ExprKind::Unary { op: UnaryOp::Neg, operand },
            TokenKind::Not => |operand| ExprKind::Unary { op: UnaryOp::Not, operand },
            TokenKind::Star => ExprKind::Deref,
            TokenKind::And | TokenKind::AndAnd => ExprKind::AddressOf,
            TokenKind::Plus if let Some(signs) = self.increment_signs() => {
                self.position += 2;
                let place = self.nested(Self::unary);
                return self.increment(signs, place);
            }
            _ => return self.call(),
        };
        let is_double = self.advance().kind == TokenKind::AndAnd;
        let after = self.tokens[self.position - 1].kind;
        if self.at(TokenKind::Mut) && matches!(after, TokenKind::And | TokenKind::AndAnd) {
            let help = "write `&x`; it can change `x` if that is declared with `let mut`";
            self.unexpected_with_help("an expression", Some(help));
            self.advance();
        }
        let operand = self.nested(Self::unary);
        let span = start.to(operand.span);
        let value = self.expr(kind(Box::new(operand)), span);
        if !is_double {
            return value;
        }
        // `&&x` is the address of `&x`. Its second `&` starts one byte further on.
        let inner = Expr { span: Span { start: span.start + 1, ..span }, ..value };
        self.expr(ExprKind::AddressOf(Box::new(inner)), span)
    }

    /// Reads a value and what follows it: calls, indexes, fields, and `++` and `--`, which are errors.
    fn call(&mut self) -> Expr {
        let mut value = self.primary();
        loop {
            let next = self.peek();
            let start = value.span;
            let kind = match next.kind {
                TokenKind::Error if !next.starts_line => {
                    self.skip_reported();
                    ExprKind::Error
                }
                TokenKind::LeftBracket => {
                    let open = self.position;
                    self.advance();
                    let index = self.in_brackets(Self::expression);
                    self.close(open, "`]`");
                    ExprKind::Index { base: Box::new(value), index: Box::new(index) }
                }
                TokenKind::LeftParen => {
                    let args = self.arguments();
                    ExprKind::Call { callee: Box::new(value), args }
                }
                TokenKind::Dot => {
                    self.advance();
                    match self.name("a field or a method") {
                        Some(name) if self.at(TokenKind::LeftParen) => {
                            let args = self.arguments();
                            ExprKind::MethodCall { base: Box::new(value), name, args }
                        }
                        Some(name) => ExprKind::Field { base: Box::new(value), name },
                        None => ExprKind::Error,
                    }
                }
                _ => {
                    let Some(signs) = self.increment_after() else { return value };
                    self.position += 2;
                    value = self.increment(signs, value);
                    continue;
                }
            };
            let span = self.span_from(start);
            value = self.expr(kind, span);
        }
    }

    /// Reads the arguments of a call, with the parentheses.
    fn arguments(&mut self) -> Vec<Expr> {
        let (open, start) = (self.position, self.advance().span);
        let errors_before = self.recovery.count;
        let mut args = self.list(open, "an argument", starts_argument, Self::expression);
        if self.recovery.count > errors_before {
            // Stands for arguments that couldn't be read, so that nothing complains about their number.
            let span = self.span_from(start);
            args.push(self.expr(ExprKind::Error, span));
        }
        args
    }

    /// Reads something inside brackets, where a `{` can start a struct literal again.
    pub(super) fn in_brackets<T>(&mut self, read: impl FnOnce(&mut Self) -> T) -> T {
        let in_condition = std::mem::take(&mut self.in_condition);
        let result = read(self);
        self.in_condition = in_condition;
        result
    }

    /// Reads the condition of an `if` or `while`, or the value of a `match`. One with a syntax error is unknown.
    pub(super) fn condition(&mut self) -> Expr {
        let errors_before = self.recovery.count;
        let in_condition = std::mem::replace(&mut self.in_condition, true);
        let mut cond = self.expression();
        self.in_condition = in_condition;
        if self.recovery.count > errors_before {
            cond.kind = ExprKind::Error;
        }
        cond
    }

    /// Reads the rest of a path, or returns `None` if a name is missing. `what` says what the names are.
    pub(super) fn path_after(&mut self, first: Ident, what: &str) -> Option<Path> {
        let mut path = Path { prefix: Vec::new(), name: first };
        while self.eat(TokenKind::ColonColon) {
            let name = self.name(what)?;
            path.prefix.push(std::mem::replace(&mut path.name, name));
        }
        Some(path)
    }

    /// Reads a name, and a struct literal if it is the start of one.
    fn path(&mut self, first: Symbol) -> Expr {
        let start = self.advance().span;
        let Some(path) = self.path_after(Ident { name: first, span: start }, "a name") else {
            let span = self.span_from(start);
            return self.expr(ExprKind::Error, span);
        };
        if self.at_macro() && path.prefix.is_empty() {
            return self.macro_call(path.name);
        }
        let is_literal = self.at(TokenKind::LeftBrace) && first != Symbol::SELF_VALUE;
        if is_literal && (!self.in_condition || self.starts_fields()) {
            return self.struct_literal(path, start);
        }
        let span = self.span_from(start);
        self.expr(ExprKind::Path(path), span)
    }

    /// Whether the `!` and the bracket of a macro call are next.
    fn at_macro(&self) -> bool {
        let next = self.peek();
        next.kind == TokenKind::Not
            && !next.starts_line
            && self.tokens.get(self.position + 1).is_some_and(|token| is_opening(token.kind))
    }

    /// Reads what follows the name of a macro. `panic!` is the only one so far.
    fn macro_call(&mut self, name: Ident) -> Expr {
        self.advance();
        let open = self.position;
        self.advance();
        let text = if self.names.get(name.name) == "panic" {
            self.panic_text()
        } else {
            self.recovery.count += 1;
            let message = format!("there is no macro `{}!`", self.names.get(name.name));
            let error = Diagnostic::error(Code::E0204, name.span, message);
            self.out.push(error.help("`panic!` is the only macro so far"));
            None
        };
        if text.is_none()
            && let Some(partner) = self.partner(open)
        {
            self.position = partner;
        }
        self.close(open, &closing(self.tokens[open].kind).describe(self.names));
        let span = self.span_from(name.span);
        self.expr(text.map_or(ExprKind::Error, ExprKind::Panic), span)
    }

    /// Reads the text of a `panic!`, or reports what is there instead.
    fn panic_text(&mut self) -> Option<Symbol> {
        let first = self.peek();
        let TokenKind::Str(text) = first.kind else {
            let help = "write the message, as in `panic!(\"no space left\")`";
            self.unexpected_with_help("a text", Some(help));
            return None;
        };
        self.advance();
        let has_value = self.eat(TokenKind::Comma) && starts_argument(self.peek().kind);
        if has_value || self.names.get(text).contains(['{', '}']) {
            let help = "only text without `{` and `}` works for now; showing values comes later";
            self.report(first.span, "`panic!` can't show values yet", help);
            return None;
        }
        Some(text)
    }

    /// Whether the `{` that is next must start the fields of a struct literal: no block starts with `{ x:` or
    /// `{ x,`.
    fn starts_fields(&self) -> bool {
        let kind = |offset: usize| self.tokens.get(self.position + offset).map(|token| token.kind);
        matches!(kind(1), Some(TokenKind::Ident(_)))
            && matches!(kind(2), Some(TokenKind::Colon | TokenKind::Comma))
    }

    fn struct_literal(&mut self, path: Path, start: Span) -> Expr {
        let errors_before = self.recovery.count;
        let open = self.position;
        self.advance();
        let is_field = |kind| matches!(kind, TokenKind::Ident(_));
        let fields = self.list(open, "a field name", is_field, Self::field_value);
        let span = self.span_from(start);
        if self.in_condition && self.recovery.count == errors_before {
            let parts = path.prefix.iter().chain([&path.name]).map(|part| self.names.get(part.name));
            let name = parts.collect::<Vec<_>>().join("::");
            let help = &format!(
                "write `({name} {{ … }})`, so that the `{{` doesn't look like the start of the block"
            );
            self.report(span, "a struct literal needs parentheses here", help);
        }
        let is_broken = self.recovery.count > errors_before;
        let kind = if is_broken { ExprKind::Error } else { ExprKind::StructLiteral { path, fields } };
        self.expr(kind, span)
    }

    /// Reads `x: 1`, or `x`, which stands for `x: x`.
    fn field_value(&mut self) -> FieldValue {
        let name = match self.advance() {
            Token { kind: TokenKind::Ident(name), span, .. } => Ident { name, span },
            token => unreachable!("{token:?} doesn't start a field"),
        };
        let value = match self.eat(TokenKind::Colon) {
            true => self.expression(),
            false => {
                let path = Path { prefix: Vec::new(), name };
                self.nested(|parser| parser.expr(ExprKind::Path(path), name.span))
            }
        };
        FieldValue { name, value }
    }

    /// Skips something the lexer has reported, and the values after it on the same line. They are part of the
    /// same mistake: `$5`, or `a § b`.
    pub(super) fn skip_reported(&mut self) {
        self.advance();
        self.recovery.count += 1;
        while !self.peek().starts_line && is_single_value(self.peek().kind) {
            self.advance();
        }
    }

    /// Reads an expression that has no operators around it.
    pub(super) fn primary(&mut self) -> Expr {
        let token = self.peek();
        let kind = match token.kind {
            TokenKind::If => return self.if_expression(),
            TokenKind::Match => return self.match_expression(),
            TokenKind::LeftParen => return self.parenthesized(),
            TokenKind::LeftBracket => return self.array(),
            TokenKind::LeftBrace => {
                let block = self.block();
                let span = block.span;
                return self.expr(ExprKind::Block(block), span);
            }
            TokenKind::Ident(name) => return self.path(name),
            TokenKind::SelfValue => return self.path(Symbol::SELF_VALUE),
            TokenKind::SelfType => return self.path(Symbol::SELF_TYPE),
            TokenKind::Label(name) => return self.labelled(name),
            TokenKind::Loop | TokenKind::While => return self.loop_expression(None),
            TokenKind::Return => {
                self.advance();
                let value = self.value_to_leave_with();
                let span = self.span_from(token.span);
                return self.expr(ExprKind::Return(value), span);
            }
            TokenKind::Break => {
                self.advance();
                let label = self.used_label();
                // In `if break { … }`, this is the block of the `if`.
                let is_body = self.in_condition && self.at(TokenKind::LeftBrace);
                let value = if is_body { None } else { self.value_to_leave_with() };
                let span = self.span_from(token.span);
                return self.expr(ExprKind::Break { label, value }, span);
            }
            TokenKind::Continue => {
                self.advance();
                let label = self.used_label();
                let span = self.span_from(token.span);
                return self.expr(ExprKind::Continue { label }, span);
            }
            TokenKind::Int { value, suffix } => ExprKind::Int { value, suffix },
            TokenKind::Float { text, suffix } => ExprKind::Float { text, suffix },
            TokenKind::Char(value) => ExprKind::Char(value),
            TokenKind::Str(text) => ExprKind::Str(text),
            TokenKind::CStr(text) => ExprKind::CStr(text),
            TokenKind::True => ExprKind::Bool(true),
            TokenKind::False => ExprKind::Bool(false),
            TokenKind::Error => {
                self.skip_reported();
                let span = self.span_from(token.span);
                return self.expr(ExprKind::Error, span);
            }
            found => {
                let help = match found {
                    TokenKind::Underscore => Some("`_` only stands for a name that is never used"),
                    TokenKind::Let => Some("put this `let` into an `if` inside"),
                    _ => None,
                };
                self.unexpected_with_help("an expression", help);
                return self.expr(ExprKind::Error, token.span);
            }
        };
        self.advance();
        self.expr(kind, token.span)
    }

    /// Reads the value after `return` or `break`, if there is one.
    fn value_to_leave_with(&mut self) -> Option<Box<Expr>> {
        let has_value = starts_expression(self.peek().kind) || self.increment_signs().is_some();
        has_value.then(|| Box::new(self.expression()))
    }

    /// Reads the label after `break` or `continue`, if there is one. In `break 'a: loop { … }`, it is that of a new loop.
    fn used_label(&mut self) -> Option<Ident> {
        let Token { kind: TokenKind::Label(name), span, .. } = self.peek() else { return None };
        if self.tokens[self.position + 1].kind == TokenKind::Colon {
            return None;
        }
        self.advance();
        Some(Ident { name, span })
    }

    /// Reads a label, and the loop after it.
    fn labelled(&mut self, name: Symbol) -> Expr {
        let label = Ident { name, span: self.advance().span };
        let text = self.names.get(name);
        // The lexer has reported foreign letters.
        if let Some(problem) = name_problem(text).filter(|_| text.is_ascii()) {
            self.report(label.span, &format!("a label can't be called `{text}`"), problem);
        }
        self.expect(TokenKind::Colon);
        if let TokenKind::Loop | TokenKind::While = self.peek().kind {
            return self.loop_expression(Some(label));
        }
        let help = match self.peek().kind {
            TokenKind::Label(_) => "a loop can have only one label",
            _ => "only `loop`, `while` and `for` can have a label",
        };
        self.unexpected_with_help("a loop", Some(help));
        self.expr(ExprKind::Error, label.span)
    }

    /// Reads any kind of loop, whose keyword is next.
    fn loop_expression(&mut self, label: Option<Ident>) -> Expr {
        let keyword = self.advance();
        let kind = if keyword.kind == TokenKind::Loop {
            ExprKind::Loop { label, body: self.block() }
        } else if let Some((pattern, value)) = self.let_condition() {
            ExprKind::WhileLet { label, pattern, value: Box::new(value), body: self.block() }
        } else {
            ExprKind::While { label, cond: Box::new(self.condition()), body: self.block() }
        };
        let span = self.span_from(label.map_or(keyword.span, |label| label.span));
        self.expr(kind, span)
    }

    /// Reads `(a)`, or a tuple.
    fn parenthesized(&mut self) -> Expr {
        let (open, errors_before) = (self.position, self.recovery.count);
        let start = self.advance().span;
        let mut values = self.list(open, "an expression", starts_argument, Self::expression);
        let span = self.span_from(start);
        if values.len() == 1 && !self.ended_with_comma() {
            return Expr { span, ..values.remove(0) };
        }
        let is_broken = self.recovery.count > errors_before;
        self.expr(if is_broken { ExprKind::Error } else { ExprKind::Tuple(values) }, span)
    }

    /// Reads `[a, b]` or `[value; len]`.
    fn array(&mut self) -> Expr {
        let (open, errors_before) = (self.position, self.recovery.count);
        let start = self.advance().span;
        let (mut is_first, mut len) = (true, None);
        let mut values = self.list(open, "a value", starts_argument, |parser| {
            let value = parser.expression();
            if std::mem::take(&mut is_first) && parser.eat(TokenKind::Semicolon) {
                len = Some(Box::new(parser.expression()));
                if parser.at(TokenKind::Comma) {
                    parser.unexpected("`]`");
                }
            }
            value
        });
        let span = self.span_from(start);
        let kind = match len {
            _ if self.recovery.count > errors_before => ExprKind::Error,
            Some(len) => ExprKind::Repeat { value: Box::new(values.remove(0)), len },
            None => ExprKind::Array(values),
        };
        self.expr(kind, span)
    }

    fn if_expression(&mut self) -> Expr {
        let start = self.advance().span;
        let pattern = self.let_condition();
        let cond = pattern.is_none().then(|| Box::new(self.condition()));
        let then = self.block();
        let otherwise = self.eat(TokenKind::Else).then(|| {
            Box::new(self.nested(|parser| {
                if parser.at(TokenKind::If) {
                    return parser.if_expression();
                }
                let block = parser.block();
                let span = block.span;
                parser.expr(ExprKind::Block(block), span)
            }))
        });
        let span = self.span_from(start);
        let kind = match (cond, pattern) {
            (Some(cond), _) => ExprKind::If { cond, then, otherwise },
            (None, Some((pattern, value))) => {
                ExprKind::IfLet { pattern, value: Box::new(value), then, otherwise }
            }
            (None, None) => unreachable!("an `if` has a condition"),
        };
        self.expr(kind, span)
    }
}
