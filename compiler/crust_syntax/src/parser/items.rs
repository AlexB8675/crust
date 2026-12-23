//! Functions and `extern` blocks.

use super::Parser;
use super::recovery::{ends_statements, starts_item};
use crate::ast::{Block, ExternBlock, FnItem, Item, Param, TypeExpr};
use crate::token::TokenKind;
use crust_source::Ident;

impl Parser<'_> {
    pub(super) fn items(&mut self) -> Vec<Item> {
        let mut items = Vec::new();
        while !self.at(TokenKind::Eof) {
            let start = self.peek().span;
            let item = match self.peek().kind {
                TokenKind::Extern => Some(Item::Extern(self.extern_block())),
                kind if starts_item(kind) => self.function(false).map(Item::Fn),
                _ => {
                    self.unexpected("`fn`, `pub` or `extern`");
                    None
                }
            };
            items.push(item.unwrap_or_else(|| {
                self.skip_to_item();
                Item::Error(self.span_from(start))
            }));
        }
        items
    }

    fn extern_block(&mut self) -> ExternBlock {
        let start = self.advance().span;
        match self.peek().kind {
            TokenKind::Str(abi) if self.names.get(abi) == "C" => _ = self.advance(),
            found => {
                self.unexpected_with_help("`\"C\"`", Some("write `extern \"C\" { … }`"));
                if matches!(found, TokenKind::Str(_)) {
                    self.advance();
                }
            }
        }
        let mut fns = Vec::new();
        let open = self.position;
        if self.expect(TokenKind::LeftBrace) {
            loop {
                let start = self.position;
                match self.peek().kind {
                    TokenKind::Fn | TokenKind::Pub => match self.function(true) {
                        Some(function) => fns.push(function),
                        None => self.skip_statement(),
                    },
                    kind if ends_statements(kind) || self.partner(open).is_none() => break,
                    _ => {
                        self.unexpected("`fn` or `}`");
                        // `skip_statement` stays at a `let` that starts a line.
                        self.skip_token();
                        self.skip_statement();
                    }
                }
                debug_assert!(self.position > start, "the parser is stuck at token {start}");
            }
            self.close(open, "`fn` or `}`");
        }
        ExternBlock { fns, span: self.span_from(start) }
    }

    /// Reads a function, or returns `None` when it has no name.
    fn function(&mut self, is_extern: bool) -> Option<FnItem> {
        let start = self.peek().span;
        let is_pub = self.eat(TokenKind::Pub);
        if !self.expect(TokenKind::Fn) {
            return None;
        }
        let name = self.name("a function name")?;

        let errors_before = self.recovery.count;
        let open = self.position;
        let params = if self.expect(TokenKind::LeftParen) {
            self.list(open, "a parameter", starts_param, Self::param).into_iter().flatten().collect()
        } else {
            Vec::new()
        };
        let ret = self.result(is_extern);
        let signature_is_broken = self.recovery.count > errors_before;

        let body = if is_extern { self.no_body() } else { Some(self.body()) };
        let span = self.span_from(start);
        Some(FnItem { is_pub, name, params, ret, body, signature_is_broken, span })
    }

    /// Reads `->` and the type after it, if there are any. Without the arrow, reports that and still uses the type.
    fn result(&mut self, is_extern: bool) -> Option<TypeExpr> {
        if self.eat(TokenKind::Arrow) {
            return Some(self.ty());
        }
        let ends =
            |kind| matches!(kind, TokenKind::LeftBrace | TokenKind::Semicolon) || ends_statements(kind);
        let is_type = |kind| matches!(kind, TokenKind::Ident(_) | TokenKind::LeftParen);
        if ends(self.peek().kind) {
            return None;
        }
        let expected = if is_extern { "`->` or `;`" } else { "`->` or `{`" };
        self.unexpected_with_help(expected, Some("write `->` before the type of the result"));
        let start = self.peek().span;
        while !is_type(self.peek().kind) && !ends(self.peek().kind) {
            self.advance();
        }
        Some(if is_type(self.peek().kind) { self.ty() } else { TypeExpr::Error(start) })
    }

    fn body(&mut self) -> Block {
        if self.at(TokenKind::Semicolon) {
            let help = "only functions in an `extern \"C\"` block have no body";
            self.unexpected_with_help("`{`", Some(help));
            self.advance();
            return self.missing_block();
        }
        self.recovery.body = self.position;
        let body = self.block();
        if std::mem::take(&mut self.recovery.gave_up) {
            self.eat(TokenKind::RightBrace);
        }
        body
    }

    /// Reads the `;` that ends a function in an `extern` block.
    fn no_body(&mut self) -> Option<Block> {
        if self.at(TokenKind::LeftBrace) {
            self.unexpected_with_help("`;`", Some("functions in an `extern` block have no body"));
            let open = self.position;
            self.advance();
            self.close(open, "`}`");
        } else {
            self.end_statement();
        }
        None
    }

    /// Reads a parameter, or returns `None` when its name is a keyword.
    fn param(&mut self) -> Option<Param> {
        let id = self.node();
        let name = self.name_or_underscore("a parameter name");
        if name.is_none() {
            self.advance();
        }
        self.expect(TokenKind::Colon);
        let ty = self.ty();
        name.map(|name| Param { id, name, ty })
    }

    pub(super) fn ty(&mut self) -> TypeExpr {
        let start = self.position;
        if self.eat(TokenKind::LeftParen) {
            self.close(start, "`)`");
            return TypeExpr::Unit(self.span_from(self.tokens[start].span));
        }
        let token = self.peek();
        if let TokenKind::Ident(name) = token.kind {
            self.advance();
            return TypeExpr::Name(Ident { name, span: token.span });
        }
        self.unexpected("a type");
        TypeExpr::Error(token.span)
    }

    /// Reads items separated by commas, up to the partner of the bracket at `open`.
    ///
    /// `starts` says which tokens can start an item, and `item` reads one that does.
    pub(super) fn list<T>(
        &mut self,
        open: usize,
        what: &str,
        starts: impl Fn(TokenKind) -> bool,
        mut item: impl FnMut(&mut Self) -> T,
    ) -> Vec<T> {
        let mut items = Vec::new();
        let mut expected = format!("{what} or `)`");
        while starts(self.peek().kind) {
            items.push(item(self));
            if self.eat(TokenKind::Comma) {
                continue;
            }
            expected = "`,` or `)`".into();
            let is_forgotten_comma = starts(self.peek().kind) && !self.has_error_here();
            if !is_forgotten_comma || self.partner(open).is_none() {
                break;
            }
            self.unexpected(&expected);
        }
        self.close(open, &expected);
        items
    }
}

/// Whether this token can start a parameter. Keywords do, because they are probably meant as names.
fn starts_param(kind: TokenKind) -> bool {
    let is_name = matches!(kind, TokenKind::Ident(_) | TokenKind::Underscore);
    is_name || (kind.keyword().is_some() && kind != TokenKind::Mut && !ends_statements(kind))
}
