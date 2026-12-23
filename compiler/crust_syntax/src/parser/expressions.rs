//! Expressions, by precedence climbing.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Span};

use super::{MAX_DEPTH, Parser};
use crate::ast::{BinaryOp, Expr, ExprKind, UnaryOp};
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
    matches!(kind, Ident(_) | Int { .. } | Float { .. } | Str(_) | True | False | Error)
}

fn starts_expression(kind: TokenKind) -> bool {
    use TokenKind::*;
    matches!(
        kind,
        Ident(_)
            | Int { .. }
            | Float { .. }
            | True
            | False
            | LeftParen
            | LeftBrace
            | Minus
            | Star
            | And
            | AndAnd
            | Not
            | If
            | While
            | Return
            | Break
            | Continue
            | Error
    )
}

/// No expression starts with `+`, but `++i` gets a better error than a missing argument.
fn starts_argument(kind: TokenKind) -> bool {
    starts_expression(kind) || kind == TokenKind::Plus
}

impl Parser<'_> {
    /// Creates a node on top of the finished ones in the current frame, and checks the height of the tree.
    fn expr(&mut self, kind: ExprKind, span: Span) -> Expr {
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

    /// Reads any expression, assignments included.
    pub(super) fn expression(&mut self) -> Expr {
        self.nested(|parser| {
            let place = parser.binary(0);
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
                ExprKind::Name(ident) => self.names.get(ident.name),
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
        if self.at(TokenKind::Mut) && matches!(self.tokens[self.position - 1].kind, TokenKind::And) {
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

    /// Reads a value, the calls and indexes after it, and `++` and `--`, which are errors.
    fn call(&mut self) -> Expr {
        let mut callee = self.primary();
        loop {
            let next = self.peek();
            if next.kind == TokenKind::Error && !next.starts_line {
                let rest = self.reported();
                callee = self.expr(ExprKind::Error, callee.span.to(rest.span));
                continue;
            }
            let open = self.position;
            if next.kind == TokenKind::LeftBracket {
                self.advance();
                let index = self.expression();
                self.close(open, "`]`");
                let span = self.span_from(callee.span);
                let kind = ExprKind::Index { base: Box::new(callee), index: Box::new(index) };
                callee = self.expr(kind, span);
                continue;
            }
            if let Some(signs) = self.increment_after() {
                self.position += 2;
                callee = self.increment(signs, callee);
                continue;
            }
            if next.kind != TokenKind::LeftParen {
                return callee;
            }
            self.advance();
            let errors_before = self.recovery.count;
            let mut args = self.list(open, "an argument", starts_argument, Self::expression);
            let span = self.span_from(callee.span);
            if self.recovery.count > errors_before {
                // Stands for arguments that couldn't be read, so that nothing complains about their number.
                args.push(self.expr(ExprKind::Error, span));
            }
            callee = self.expr(ExprKind::Call { callee: Box::new(callee), args }, span);
        }
    }

    /// Skips something the lexer has reported, and the values after it on the same line. They are part of the
    /// same mistake: `$5`, or `a § b`.
    fn reported(&mut self) -> Expr {
        let start = self.advance().span;
        self.recovery.count += 1;
        while !self.peek().starts_line && is_single_value(self.peek().kind) {
            self.advance();
        }
        let span = self.span_from(start);
        self.expr(ExprKind::Error, span)
    }

    /// Reads an expression that has no operators around it.
    pub(super) fn primary(&mut self) -> Expr {
        let token = self.peek();
        let kind = match token.kind {
            TokenKind::If => return self.if_expression(),
            TokenKind::LeftParen => return self.parenthesized(),
            TokenKind::LeftBrace => {
                let block = self.block();
                let span = block.span;
                return self.expr(ExprKind::Block(block), span);
            }
            TokenKind::While => {
                self.advance();
                let cond = Box::new(self.expression());
                let body = self.block();
                let span = self.span_from(token.span);
                return self.expr(ExprKind::While { cond, body }, span);
            }
            TokenKind::Return => {
                self.advance();
                let has_value = starts_expression(self.peek().kind) || self.increment_signs().is_some();
                let value = has_value.then(|| Box::new(self.expression()));
                let span = self.span_from(token.span);
                return self.expr(ExprKind::Return(value), span);
            }
            TokenKind::Int { value, suffix } => ExprKind::Int { value, suffix },
            TokenKind::Float { text, suffix } => ExprKind::Float { text, suffix },
            TokenKind::True => ExprKind::Bool(true),
            TokenKind::False => ExprKind::Bool(false),
            TokenKind::Ident(name) => ExprKind::Name(Ident { name, span: token.span }),
            TokenKind::Break => ExprKind::Break,
            TokenKind::Continue => ExprKind::Continue,
            TokenKind::Error => return self.reported(),
            found => {
                let help = "`_` only stands for a name that is never used";
                let help = (found == TokenKind::Underscore).then_some(help);
                self.unexpected_with_help("an expression", help);
                return self.expr(ExprKind::Error, token.span);
            }
        };
        self.advance();
        self.expr(kind, token.span)
    }

    fn parenthesized(&mut self) -> Expr {
        let open = self.position;
        let start = self.advance().span;
        let inner = self.expression();
        self.close(open, "`)`");
        Expr { span: self.span_from(start), ..inner }
    }

    fn if_expression(&mut self) -> Expr {
        let start = self.advance().span;
        let cond = Box::new(self.expression());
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
        self.expr(ExprKind::If { cond, then, otherwise }, span)
    }
}
