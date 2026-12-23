//! Types as they are written in the source.

use super::{MAX_DEPTH, Parser};
use crate::ast::TypeExpr;
use crate::token::TokenKind;
use crust_diagnostics::{Code, Diagnostic};
use crust_source::Ident;

/// Whether this token can start a type.
pub(super) fn starts_type(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::Ident(_) | TokenKind::LeftParen | TokenKind::Star)
}

impl Parser<'_> {
    pub(super) fn ty(&mut self) -> TypeExpr {
        if self.depth >= MAX_DEPTH {
            return self.type_too_deep();
        }
        self.depth += 1;
        let ty = self.type_inside();
        self.depth -= 1;
        ty
    }

    /// Reads a type. Those inside it go through `ty`, which counts how deep they are.
    fn type_inside(&mut self) -> TypeExpr {
        let start = self.position;
        let token = self.advance();
        match token.kind {
            TokenKind::Ident(name) => TypeExpr::Name(Ident { name, span: token.span }),
            TokenKind::LeftParen => {
                self.close(start, "`)`");
                TypeExpr::Unit(self.span_from(token.span))
            }
            TokenKind::Star => {
                let mutable = !self.eat(TokenKind::Const);
                if self.at(TokenKind::Mut) {
                    let help = "write `*T`; a pointer can change what it points to unless it is `*const T`";
                    self.unexpected_with_help("a type", Some(help));
                    self.advance();
                }
                let to = Box::new(self.ty());
                TypeExpr::Pointer { mutable, span: token.span.to(to.span()), to }
            }
            kind => {
                self.position = start;
                let is_reference = matches!(kind, TokenKind::And | TokenKind::AndAnd);
                let help = "Crust has pointers instead of references: write `*const T` or `*T`";
                self.unexpected_with_help("a type", is_reference.then_some(help));
                if !is_reference {
                    return TypeExpr::Error(token.span);
                }
                // The rest of the program is checked as if a pointer had been written.
                self.advance();
                let mutable = self.eat(TokenKind::Mut);
                let to = Box::new(self.ty());
                let span = token.span.to(to.span());
                let pointer = TypeExpr::Pointer { mutable, to, span };
                match kind {
                    TokenKind::AndAnd => TypeExpr::Pointer { mutable: false, to: Box::new(pointer), span },
                    _ => pointer,
                }
            }
        }
    }

    /// Reports a type that is nested too deeply, and skips the rest of it.
    fn type_too_deep(&mut self) -> TypeExpr {
        let start = self.peek().span;
        let diagnostic = Diagnostic::error(Code::E0105, start, "this type is nested too deeply")
            .label(format!("more than {MAX_DEPTH} levels here"));
        self.error_here(diagnostic);
        while matches!(
            self.peek().kind,
            TokenKind::Star | TokenKind::Const | TokenKind::And | TokenKind::AndAnd | TokenKind::Mut
        ) {
            self.advance();
        }
        if starts_type(self.peek().kind) {
            self.skip_token();
        }
        TypeExpr::Error(self.span_from(start))
    }
}
