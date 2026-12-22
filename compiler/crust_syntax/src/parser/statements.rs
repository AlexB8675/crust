//! Blocks and the statements in them.

use super::Parser;
use super::recovery::ends_statements;
use crate::ast::{Block, Expr, ExprKind, Stmt};
use crate::token::TokenKind;

impl Parser<'_> {
    /// Reads a block. If there is none here, reports it and looks for one further on.
    pub(super) fn block(&mut self) -> Block {
        if !self.at(TokenKind::LeftBrace) {
            let is_new_error = !self.has_error_here();
            self.unexpected("`{`");
            if is_new_error {
                self.skip_to_brace();
            }
            if !self.at(TokenKind::LeftBrace) {
                return self.missing_block();
            }
        }
        let open = self.position;
        let start = self.advance().span;
        let mut stmts = Vec::new();
        let mut tail = None;
        while tail.is_none() && !ends_statements(self.peek().kind) {
            match self.peek().kind {
                TokenKind::Semicolon => _ = self.advance(),
                TokenKind::Let => stmts.extend(self.let_statement()),
                _ => {
                    let (expr, needs_semicolon) = self.statement_expression();
                    if self.at(TokenKind::RightBrace) && !self.has_error_here() {
                        tail = Some(Box::new(expr));
                        break;
                    }
                    stmts.push(Stmt::Expr(expr));
                    if needs_semicolon {
                        self.end_statement();
                    } else if self.has_error_here() {
                        self.skip_statement();
                    }
                }
            }
        }
        self.close(open, "`}`");
        Block { stmts, tail, span: self.span_from(start) }
    }

    /// Stands in for a block that isn't there. Its value is an error, so nothing complains about it.
    pub(super) fn missing_block(&mut self) -> Block {
        let span = self.peek().span;
        let error = Expr { id: self.node(), kind: ExprKind::Error, span };
        Block { stmts: Vec::new(), tail: Some(Box::new(error)), span }
    }

    /// Reads an expression at the start of a statement, and returns whether a `;` must follow it.
    ///
    /// `if`, `while` and blocks end the statement here: in `if a { } -1`, the `-1` is a new one.
    fn statement_expression(&mut self) -> (Expr, bool) {
        match self.peek().kind {
            TokenKind::If | TokenKind::While | TokenKind::LeftBrace => (self.nested(Self::primary), false),
            _ => (self.expression(), true),
        }
    }

    /// Reads a `let`, or returns `None` when it has no name.
    fn let_statement(&mut self) -> Option<Stmt> {
        let start = self.advance().span;
        let mutable = self.eat(TokenKind::Mut);
        let Some(name) = self.name("a variable name") else {
            self.skip_statement();
            return None;
        };
        let id = self.node();
        let ty = self.eat(TokenKind::Colon).then(|| self.ty());
        let init = self.eat(TokenKind::Equal).then(|| self.expression());
        let span = self.span_from(start);
        self.end_statement();
        Some(Stmt::Let { id, mutable, name, ty, init, span })
    }
}
