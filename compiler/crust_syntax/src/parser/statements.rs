//! Blocks and the statements in them.

use super::Parser;
use crate::ast::{Block, Expr, ExprKind, PatternKind, Stmt};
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
        let in_condition = std::mem::take(&mut self.in_condition);
        let mut stmts = Vec::new();
        let mut tail = None;
        let mut last_is_broken = false;
        while tail.is_none() && (self.at_misplaced(open) || !self.at_end_of_statements()) {
            let (start, errors_before) = (self.position, self.recovery.count);
            self.restrict_before(|kind| kind == TokenKind::Let);
            match self.peek().kind {
                TokenKind::Semicolon => _ = self.advance(),
                TokenKind::Let => stmts.extend(self.let_statement()),
                TokenKind::Const | TokenKind::Static => self.constant_in_block(),
                TokenKind::Use => self.use_in_block(),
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
            last_is_broken = self.recovery.count > errors_before;
            debug_assert!(self.position > start, "the parser is stuck at token {start}");
        }
        if tail.is_none() && last_is_broken {
            tail = Some(self.missing_value());
        }
        self.close(open, "`}`");
        self.in_condition = in_condition;
        Block { stmts, tail, span: self.span_from(start) }
    }

    /// Stands in for a block that isn't there. Its value is an error, so nothing complains about it.
    pub(super) fn missing_block(&mut self) -> Block {
        Block { stmts: Vec::new(), tail: Some(self.missing_value()), span: self.peek().span }
    }

    /// Stands in for a value that is unknown because of a mistake that has been reported.
    fn missing_value(&mut self) -> Box<Expr> {
        Box::new(Expr { id: self.node(), kind: ExprKind::Error, span: self.peek().span })
    }

    /// Reads an expression at the start of a statement, and returns whether a `;` must follow it.
    ///
    /// `if`, `match`, loops and blocks end the statement here: in `if a { } -1`, the `-1` is a new one.
    pub(super) fn statement_expression(&mut self) -> (Expr, bool) {
        match self.peek().kind {
            TokenKind::If
            | TokenKind::Match
            | TokenKind::While
            | TokenKind::Loop
            | TokenKind::For
            | TokenKind::Label(_)
            | TokenKind::LeftBrace => (self.nested(Self::primary), false),
            _ => (self.expression(), true),
        }
    }

    /// Reads a `let`, or returns `None` when it has neither a name nor another pattern.
    fn let_statement(&mut self) -> Option<Stmt> {
        let start = self.advance().span;
        let mut pattern = self.pattern("a variable name");
        if matches!(pattern.kind, PatternKind::Error) && self.has_error_here() {
            self.skip_statement();
            return None;
        }
        let ty = self.eat(TokenKind::Colon).then(|| self.ty());
        let init = self.eat(TokenKind::Equal).then(|| self.expression());
        let is_name =
            matches!(pattern.kind, PatternKind::Bind { .. } | PatternKind::Any | PatternKind::Error);
        if init.is_none() && !is_name {
            let is_later = self.at(TokenKind::Semicolon);
            let help = is_later.then_some("only a single name can get its value later");
            self.unexpected_with_help("`=`", help);
            pattern.kind = PatternKind::Error;
        } else if self.at(TokenKind::Else) {
            self.unexpected_with_help("`;`", Some("write a `match`, or `if let`, for other values"));
            self.advance();
            self.skip_token();
            pattern.kind = PatternKind::Error;
        }
        let span = self.span_from(start);
        self.end_statement();
        Some(Stmt::Let { pattern, ty, init, span })
    }
}
