//! Reporting syntax errors, and finding the place to continue from.
//!
//! The goal is one error per mistake. Two rules do most of the work: nothing is reported twice at the
//! same token, and a bracket whose partner exists is always closed there, whatever is in between.

use std::cell::OnceCell;

use crust_diagnostics::{Code, Diagnostic};
use crust_source::Span;

use super::{MAX_DEPTH, Parser};
use crate::token::{Token, TokenKind};

#[derive(Default)]
pub(super) struct Recovery {
    /// The index of the token where the last error was reported.
    last_error: Option<usize>,
    /// How many errors there were, including those that weren't shown.
    pub(super) count: usize,
    /// For each opening bracket, the index of its closing one. Built at the first error that needs it.
    partners: OnceCell<Vec<Option<usize>>>,
    /// The `{` of the function body being parsed. `None` in the value of a constant.
    pub(super) body: Option<usize>,
    /// Set when a function body or a constant is nested too deeply. The rest of it is then skipped.
    pub(super) gave_up: bool,
}

impl Parser<'_> {
    /// Reports an error at the next token, unless it already has one or the lexer reported it.
    pub(super) fn error_here(&mut self, diagnostic: Diagnostic) {
        if !self.has_error_here() && !self.at(TokenKind::Error) {
            self.out.push(diagnostic);
        }
        self.recovery.count += 1;
        self.recovery.last_error = Some(self.position);
    }

    /// Treats the next token as if it had an error, because it belongs to a mistake that has been reported.
    pub(super) fn mark_as_reported(&mut self) {
        self.recovery.last_error = Some(self.position);
    }

    pub(super) fn has_error_here(&self) -> bool {
        self.recovery.last_error == Some(self.position)
    }

    /// Reports that the next token isn't one of those that could be here.
    pub(super) fn unexpected(&mut self, expected: &str) {
        self.unexpected_with_help(expected, None);
    }

    pub(super) fn unexpected_with_help(&mut self, expected: &str, help: Option<&str>) {
        let found = self.peek();
        let message = format!("expected {expected}, found {}", found.kind.describe(self.names));
        let mut diagnostic = Diagnostic::error(Code::E0100, found.span, message);
        diagnostic.help = help.map(String::from);
        self.error_here(diagnostic);
    }

    /// Reports a mistake that isn't at the next token.
    pub(super) fn report(&mut self, at: Span, message: &str, help: &str) {
        self.recovery.count += 1;
        self.out.push(Diagnostic::error(Code::E0100, at, message).help(help));
    }

    /// Reads the bracket that closes `open`, the index of an opening one.
    ///
    /// If something else is here but the closing bracket exists, skips to it. If it doesn't exist,
    /// reports the opening bracket and stays here, as if the closing one had been read.
    pub(super) fn close(&mut self, open: usize, expected: &str) {
        let close = closing(self.tokens[open].kind);
        if self.recovery.gave_up || self.eat(close) {
            return;
        }
        if let Some(partner) = self.partner(open)
            && partner >= self.position
        {
            self.unexpected(expected);
            self.position = partner + 1;
            return;
        }
        let close = close.describe(self.names);
        let diagnostic = Diagnostic::error(
            Code::E0102,
            self.tokens[open].span,
            format!("{} is never closed", self.tokens[open].kind.describe(self.names)),
        )
        .label("never closed")
        .also(self.peek().span, format!("expected {close} before this"));
        self.error_here(diagnostic);
    }

    /// The index of the bracket that closes the one at `open`, if there is one.
    pub(super) fn partner(&self, open: usize) -> Option<usize> {
        self.recovery.partners.get_or_init(|| match_brackets(self.tokens))[open]
    }

    /// The token behind the block that starts here, or the one that is next if the block isn't closed.
    pub(super) fn after_block(&self) -> Token {
        self.partner(self.position).map_or(self.peek(), |end| self.tokens[end + 1])
    }

    /// Whether no statement can continue here.
    pub(super) fn at_end_of_statements(&self) -> bool {
        ends_statements(self.peek().kind) || starts_item(self.peek().kind)
    }

    /// Reads the `;` at the end of a statement.
    pub(super) fn end_statement(&mut self) {
        if self.eat(TokenKind::Semicolon) {
            return;
        }
        let next = self.peek();
        let follows_reported = next.starts_line && self.tokens[self.position - 1].kind == TokenKind::Error;
        if follows_reported && !self.has_error_here() {
            // What the lexer has reported may have stood for the `;`.
            return;
        }
        let is_forgotten = next.starts_line || starts_statement(next.kind) || self.at_end_of_statements();
        if self.has_error_here() || !is_forgotten {
            self.unexpected("`;`");
            self.skip_statement();
            return;
        }
        let end = self.tokens[self.position - 1].span.end;
        let gap = Span { start: end, end, ..self.tokens[self.position - 1].span };
        self.recovery.count += 1;
        self.out.push(Diagnostic::error(Code::E0101, gap, "missing `;`").label("add `;` here"));
    }

    /// Reads the `;` at the end of an item. Outside of functions, a `}` can't close anything there.
    pub(super) fn end_item(&mut self, is_outside: bool) {
        if is_outside && self.at(TokenKind::RightBrace) {
            self.unexpected("`;`");
        } else {
            self.end_statement();
        }
    }

    /// Skips to the end of a broken statement: past its `;`, or to something that can't be part of it.
    pub(super) fn skip_statement(&mut self) {
        loop {
            let next = self.peek();
            match next.kind {
                TokenKind::Semicolon => {
                    self.advance();
                    return;
                }
                TokenKind::Let if next.starts_line => return,
                _ if self.at_end_of_statements() => return,
                _ => self.skip_token(),
            }
        }
    }

    /// Skips to the next token that can start an item.
    pub(super) fn skip_to_item(&mut self) {
        while !starts_item(self.peek().kind) && !self.at(TokenKind::Eof) {
            self.skip_token();
        }
    }

    /// Skips to the next `{` in this statement, after a mistake that has been reported. If there is none, nothing
    /// says that it is missing.
    pub(super) fn skip_to_brace(&mut self) {
        let start = self.position;
        while !self.at(TokenKind::LeftBrace) {
            let next = self.peek();
            if next.kind == TokenKind::Semicolon || self.at_end_of_statements() || starts_statement(next.kind)
            {
                self.position = start;
                self.mark_as_reported();
                return;
            }
            self.skip_token();
        }
    }

    /// Skips one token, or everything between a bracket and its partner. The `const` of a `*const` goes with its `*`,
    /// so that nothing takes it for the start of a constant.
    pub(super) fn skip_token(&mut self) {
        let partner = if is_opening(self.peek().kind) { self.partner(self.position) } else { None };
        match partner {
            Some(partner) => self.position = partner + 1,
            None if self.advance().kind == TokenKind::Star => _ = self.eat(TokenKind::Const),
            None => {}
        }
    }

    /// Notes that everything from the token `first` up to the next one is missing in the tree.
    pub(super) fn lose(&mut self, first: usize) {
        let tokens = &self.tokens[first..self.position];
        let names = tokens.iter().filter_map(|token| match token.kind {
            TokenKind::Ident(name) => Some(name),
            _ => None,
        });
        let has_names = names.clone().next().is_some();
        self.lost.names.extend(names);
        self.lost.anything |= !has_names && tokens.iter().any(|token| token.kind.keyword().is_some());
    }

    /// Reports that the code is nested too deeply, and skips the rest of the function body or constant.
    pub(super) fn too_deep(&mut self) {
        if self.recovery.gave_up {
            return;
        }
        let diagnostic = Diagnostic::error(Code::E0105, self.peek().span, "this code is nested too deeply")
            .label(format!("more than {MAX_DEPTH} levels here"))
            .help("split it into several variables or functions");
        self.error_here(diagnostic);
        self.recovery.gave_up = true;
        match self.recovery.body {
            Some(body) => self.position = self.partner(body).unwrap_or(self.tokens.len() - 1),
            None => self.skip_to_item(),
        }
        self.mark_as_reported();
    }
}

/// Finds the partner of every opening bracket, in one pass.
///
/// `}` is trusted more than `)` and `]`: it closes any of those that are still open inside its block,
/// while they never reach past a `{`.
fn match_brackets(tokens: &[Token]) -> Vec<Option<usize>> {
    let mut partners = vec![None; tokens.len()];
    let mut open: Vec<usize> = Vec::new();
    let mut open_braces = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            kind if is_opening(kind) => {
                open.push(index);
                open_braces += usize::from(kind == TokenKind::LeftBrace);
            }
            TokenKind::RightBrace if open_braces > 0 => {
                while let Some(last) = open.pop() {
                    if tokens[last].kind == TokenKind::LeftBrace {
                        partners[last] = Some(index);
                        open_braces -= 1;
                        break;
                    }
                }
            }
            TokenKind::RightParen | TokenKind::RightBracket => {
                if let Some(&last) = open.last()
                    && closing(tokens[last].kind) == token.kind
                {
                    partners[last] = Some(index);
                    open.pop();
                }
            }
            _ => {}
        }
    }
    partners
}

pub(super) fn is_opening(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::LeftParen | TokenKind::LeftBrace | TokenKind::LeftBracket)
}

/// The bracket that closes `open`.
pub(super) fn closing(open: TokenKind) -> TokenKind {
    match open {
        TokenKind::LeftParen => TokenKind::RightParen,
        TokenKind::LeftBracket => TokenKind::RightBracket,
        _ => TokenKind::RightBrace,
    }
}

fn starts_item(kind: TokenKind) -> bool {
    use TokenKind::*;
    matches!(kind, Use | Fn | Pub | Extern | Struct | Enum | Impl | Const | Static)
}

/// Whether no statement can continue past this token.
pub(super) fn ends_statements(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::RightBrace | TokenKind::Eof) || starts_item(kind)
}

/// Whether this keyword is normally found at the start of a statement.
fn starts_statement(kind: TokenKind) -> bool {
    use TokenKind::*;
    matches!(kind, Let | If | Match | While | Loop | For | Label(_) | Return | Break | Continue)
}
