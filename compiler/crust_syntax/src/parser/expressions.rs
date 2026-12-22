//! Expressions, by precedence climbing.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Span};

use super::{MAX_DEPTH, Parser};
use crate::ast::{BinaryOp, Expr, ExprKind, UnaryOp};
use crate::token::TokenKind;

/// An operator between two operands.
#[derive(Clone, Copy)]
enum Infix {
    Binary(BinaryOp),
    And,
    Or,
}

/// The precedence of the comparison operators, which can't be chained.
const COMPARISON: u8 = 3;

/// The operator a token stands for, and how tightly it binds. Higher binds tighter.
fn infix(kind: TokenKind) -> Option<(Infix, u8)> {
    use BinaryOp::*;
    let (op, precedence) = match kind {
        TokenKind::OrOr => return Some((Infix::Or, 1)),
        TokenKind::AndAnd => return Some((Infix::And, 2)),
        TokenKind::EqualEqual => (Eq, COMPARISON),
        TokenKind::NotEqual => (Ne, COMPARISON),
        TokenKind::Less => (Lt, COMPARISON),
        TokenKind::LessEqual => (Le, COMPARISON),
        TokenKind::Greater => (Gt, COMPARISON),
        TokenKind::GreaterEqual => (Ge, COMPARISON),
        TokenKind::Or => (BitOr, 4),
        TokenKind::Caret => (BitXor, 5),
        TokenKind::And => (BitAnd, 6),
        TokenKind::ShiftLeft => (Shl, 7),
        TokenKind::ShiftRight => (Shr, 7),
        TokenKind::Plus => (Add, 8),
        TokenKind::Minus => (Sub, 8),
        TokenKind::Star => (Mul, 9),
        TokenKind::Slash => (Div, 9),
        TokenKind::Percent => (Rem, 9),
        _ => return None,
    };
    Some((Infix::Binary(op), precedence))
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
            | Not
            | If
            | While
            | Return
            | Break
            | Continue
            | Error
    )
}

impl Parser<'_> {
    fn expr(&mut self, kind: ExprKind, span: Span) -> Expr {
        Expr { id: self.node(), kind, span }
    }

    /// Runs `parse` one level deeper. Every recursive call goes through here, so that both the
    /// recursion of the parser and the height of the tree stay below [`MAX_DEPTH`].
    pub(super) fn nested(&mut self, parse: impl FnOnce(&mut Self) -> Expr) -> Expr {
        if self.depth >= MAX_DEPTH {
            self.too_deep();
            return self.expr(ExprKind::Error, self.peek().span);
        }
        let height_before = std::mem::take(&mut self.height);
        self.depth += 1;
        let expr = parse(self);
        self.depth -= 1;
        self.height = height_before.max(self.height + 1);
        expr
    }

    /// Counts a node that was put on top of a finished tree, as each `+` in `a + b + c` is.
    fn grow(&mut self) {
        self.height += 1;
        if self.depth + self.height > MAX_DEPTH {
            self.too_deep();
        }
    }

    /// Reads any expression, assignments included.
    pub(super) fn expression(&mut self) -> Expr {
        let place = self.binary(0);
        let kind = self.peek().kind;
        let op = compound_assignment(kind);
        if op.is_none() && kind != TokenKind::Equal {
            return place;
        }
        self.advance();
        let value = self.nested(Self::expression);
        self.grow();
        let span = place.span.to(value.span);
        let (place, value) = (Box::new(place), Box::new(value));
        let kind = match op {
            Some(op) => ExprKind::AssignOp { op, place, value },
            None => ExprKind::Assign { place, value },
        };
        self.expr(kind, span)
    }

    /// Reads operands joined by operators that bind at least as tightly as `minimum`.
    fn binary(&mut self, minimum: u8) -> Expr {
        self.nested(|parser| {
            let mut left = parser.cast();
            let mut comparisons = 0;
            while let Some((op, precedence)) = infix(parser.peek().kind)
                && precedence >= minimum
            {
                let operator = parser.advance().span;
                if precedence == COMPARISON {
                    comparisons += 1;
                }
                if comparisons == 2 && precedence == COMPARISON {
                    parser.chained_comparison(operator);
                }
                let right = parser.binary(precedence + 1);
                parser.grow();
                let span = left.span.to(right.span);
                let (first, second) = (Box::new(left), Box::new(right));
                let kind = match op {
                    Infix::Binary(op) if op.is_comparison() && comparisons > 1 => ExprKind::Error,
                    Infix::Binary(op) => ExprKind::Binary { op, left: first, right: second },
                    Infix::And => ExprKind::And(first, second),
                    Infix::Or => ExprKind::Or(first, second),
                };
                left = parser.expr(kind, span);
            }
            left
        })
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
            self.grow();
            let span = value.span.to(ty.span());
            value = self.expr(ExprKind::Cast { value: Box::new(value), ty }, span);
        }
        value
    }

    fn unary(&mut self) -> Expr {
        let op = match self.peek().kind {
            TokenKind::Minus => UnaryOp::Neg,
            TokenKind::Not => UnaryOp::Not,
            _ => return self.call(),
        };
        let start = self.advance().span;
        let operand = self.nested(Self::unary);
        self.grow();
        let span = start.to(operand.span);
        self.expr(ExprKind::Unary { op, operand: Box::new(operand) }, span)
    }

    /// Reads a value and the calls after it.
    fn call(&mut self) -> Expr {
        let mut callee = self.primary();
        while self.at(TokenKind::LeftParen) {
            let open = self.position;
            self.advance();
            let args = self.list(open, "an argument", starts_expression, Self::expression);
            self.grow();
            let span = self.span_from(callee.span);
            callee = self.expr(ExprKind::Call { callee: Box::new(callee), args }, span);
        }
        callee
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
                let value = starts_expression(self.peek().kind).then(|| Box::new(self.expression()));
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
            TokenKind::Error => ExprKind::Error,
            _ => {
                self.unexpected("an expression");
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
