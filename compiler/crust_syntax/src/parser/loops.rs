//! Loops and their labels.

use crust_source::{Ident, Span, Symbol};

use super::Parser;
use super::expressions::continues_expression;
use crate::ast::{Expr, ExprKind, Pattern, PatternKind};
use crate::name_problem;
use crate::token::{Token, TokenKind};

impl Parser<'_> {
    /// Reads the label after `break` or `continue`, if there is one. In `break 'a: loop { … }`, it is that of a new loop.
    pub(super) fn used_label(&mut self) -> Option<Ident> {
        let Token { kind: TokenKind::Label(name), span, .. } = self.peek() else { return None };
        if self.tokens[self.position + 1].kind == TokenKind::Colon {
            return None;
        }
        self.advance();
        Some(Ident { name, span })
    }

    /// Reads a label, and the loop after it.
    pub(super) fn labelled(&mut self, name: Symbol) -> Expr {
        let label = Ident { name, span: self.advance().span };
        let text = self.names.get(name);
        // The lexer has reported foreign letters.
        if let Some(problem) = name_problem(text).filter(|_| text.is_ascii()) {
            self.report(label.span, &format!("a label can't be called `{text}`"), problem);
        }
        self.expect(TokenKind::Colon);
        if let TokenKind::Loop | TokenKind::While | TokenKind::For = self.peek().kind {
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
    pub(super) fn loop_expression(&mut self, label: Option<Ident>) -> Expr {
        let keyword = self.advance();
        let kind = if keyword.kind == TokenKind::Loop {
            ExprKind::Loop { label, body: self.block() }
        } else if keyword.kind == TokenKind::For {
            let (pattern, values) = self.for_head();
            ExprKind::For { label, pattern, values: Box::new(values), body: self.block() }
        } else if let Some((pattern, value)) = self.let_condition() {
            ExprKind::WhileLet { label, pattern, value: Box::new(value), body: self.block() }
        } else {
            ExprKind::While { label, cond: Box::new(self.condition()), body: self.block() }
        };
        let span = self.span_from(label.map_or(keyword.span, |label| label.span));
        self.expr(kind, span)
    }

    /// Reads what is between a `for` and its block.
    fn for_head(&mut self) -> (Pattern, Expr) {
        let errors_before = self.recovery.count;
        if let Some(span) = self.head_from_c() {
            let help = "write `for i in 0..n { … }`, or use a `while` for other steps";
            self.report(span, "a `for` goes through values, and has no condition", help);
            self.skip_to_brace();
            return (Pattern { kind: PatternKind::Error, span }, self.expr(ExprKind::Error, span));
        }
        let mut pattern = self.pattern("a variable name");
        let has_values = self.recovery.count == errors_before && self.expect(TokenKind::In);
        if has_values && self.at(TokenKind::LeftBrace) && !self.block_has_more() {
            self.unexpected("what the loop goes through");
        }
        let values = match self.recovery.count == errors_before {
            true => self.condition(),
            false => self.expr(ExprKind::Error, self.peek().span),
        };
        if self.recovery.count > errors_before {
            self.skip_to_brace();
            pattern.kind = PatternKind::Error;
        }
        (pattern, values)
    }

    /// Whether the block that starts here is a part of the head of a loop. Otherwise it is the body.
    pub(super) fn block_has_more(&self) -> bool {
        use TokenKind::{DotDot, DotDotEqual, LeftBrace};
        let after = self.after_block();
        let goes_on = continues_expression(after.kind) || matches!(after.kind, DotDot | DotDotEqual);
        after.kind == LeftBrace || (goes_on && !after.starts_line)
    }

    /// Skips what comes next if it has a `;` but no `in`, as in C, and returns where it is.
    fn head_from_c(&mut self) -> Option<Span> {
        use TokenKind::{Eof, For, In, LeftBrace, LeftParen, Semicolon};
        let start = self.position;
        let end = if self.at(LeftParen) {
            self.partner(start)? + 1
        } else {
            let ends = |token: &Token| token.starts_line || matches!(token.kind, LeftBrace | For | Eof);
            start + 1 + self.tokens.get(start + 1..)?.iter().position(ends)?
        };
        let head = &self.tokens[start..end];
        let has = |kind| head.iter().any(|token| token.kind == kind);
        let is_whole = self.at(LeftParen) || self.tokens[end].kind == LeftBrace;
        (is_whole && has(Semicolon) && !has(In)).then(|| {
            self.position = end;
            head[0].span.to(head[head.len() - 1].span)
        })
    }
}
