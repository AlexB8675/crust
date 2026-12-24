//! Types as they are written in the source.

use super::{MAX_DEPTH, Parser};
use crate::ast::{Expr, TypeExpr};
use crate::token::TokenKind;
use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Span, Symbol};

/// Whether this token can start a type.
pub(super) fn starts_type(kind: TokenKind) -> bool {
    use TokenKind::*;
    // `&` and `alias` don't, but they get a better error than a missing type.
    matches!(kind, Ident(_) | SelfType | LeftParen | LeftBracket | Star | And | AndAnd | Alias)
}

impl Parser<'_> {
    /// Reads the type of a parameter, and finds the `alias` in it.
    pub(super) fn param_type(&mut self) -> (TypeExpr, Option<Span>) {
        let is_first = self.at(TokenKind::Alias);
        let alias = self.find_alias();
        let ty = self.ty();
        if let Some(alias) = alias
            && is_first
            && matches!(ty, TypeExpr::Pointer { .. } | TypeExpr::Slice { .. })
        {
            self.misplaced_alias(alias, "write it after the `*`, as in `*alias T`");
            return (ty, None);
        }
        (ty, alias)
    }

    /// Finds the `alias` that belongs to the parameter whose type starts here: the one behind the first `*`, or the one
    /// in front of a type without a `*`. It isn't reported when it is read.
    pub(super) fn find_alias(&mut self) -> Option<Span> {
        let mut at = self.position;
        if matches!(self.peek().kind, TokenKind::Star | TokenKind::And) {
            at += 1;
            while matches!(self.tokens[at].kind, TokenKind::Const | TokenKind::Mut) {
                at += 1;
            }
        }
        let found = self.tokens[at];
        self.param_alias = (found.kind == TokenKind::Alias).then_some(at);
        self.param_alias.map(|_| found.span)
    }

    /// Skips an `alias`, if there is one. Reports it unless it belongs to the parameter being read.
    pub(super) fn skip_alias(&mut self) {
        let mut is_reported = false;
        while self.at(TokenKind::Alias) {
            if self.param_alias != Some(self.position) && !std::mem::replace(&mut is_reported, true) {
                let help = "only the type of a parameter can have it, as in `p: *alias T`";
                self.misplaced_alias(self.peek().span, help);
            }
            self.advance();
        }
    }

    /// Reports an `alias` without a meaning. What is around it isn't broken.
    pub(super) fn misplaced_alias(&mut self, at: Span, help: &str) {
        self.out.push(Diagnostic::error(Code::E0106, at, "`alias` has no meaning here").help(help));
    }

    /// Reads what can stand between a `*` and `what` it points to. Returns whether that can be changed.
    pub(super) fn after_star(&mut self, what: &str) -> bool {
        let mut mutable = !self.eat(TokenKind::Const);
        if self.skip_mut(what) && self.eat(TokenKind::Const) {
            mutable = false;
        }
        self.skip_alias();
        self.skip_mut(what);
        if self.at(TokenKind::Const) {
            let help = if mutable { "write `*const alias T`" } else { "write `const` once" };
            self.unexpected_with_help(what, Some(help));
            self.advance();
            self.skip_alias();
            return false;
        }
        mutable
    }

    /// Reports and skips a `mut`, if there is one.
    fn skip_mut(&mut self, what: &str) -> bool {
        let is_here = self.at(TokenKind::Mut);
        if is_here {
            let help = "write `*T`; a pointer can change what it points to unless it is `*const T`";
            self.unexpected_with_help(what, Some(help));
            self.advance();
        }
        is_here
    }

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
        self.skip_alias();
        let start = self.position;
        let token = self.advance();
        match token.kind {
            TokenKind::Ident(name) => self.named_type(Ident { name, span: token.span }),
            TokenKind::SelfType => self.named_type(Ident { name: Symbol::SELF_TYPE, span: token.span }),
            TokenKind::LeftParen => {
                let errors_before = self.recovery.count;
                let mut types = self.list(start, "a type", starts_type, Self::ty);
                let span = self.span_from(token.span);
                match types.len() {
                    _ if self.recovery.count > errors_before => TypeExpr::Error(span),
                    0 => TypeExpr::Unit(span),
                    1 if !self.ended_with_comma() => types.remove(0),
                    _ => TypeExpr::Tuple(types, span),
                }
            }
            TokenKind::Star => {
                let mutable = self.after_star("a type");
                self.pointer_to(mutable, token.span)
            }
            TokenKind::LeftBracket => {
                self.position = start;
                self.bracketed(None)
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
                self.skip_alias();
                let pointer = self.pointer_to(mutable, token.span);
                let span = pointer.span();
                match kind {
                    TokenKind::AndAnd => TypeExpr::Pointer { mutable: false, to: Box::new(pointer), span },
                    _ => pointer,
                }
            }
        }
    }

    /// Reads the rest of a pointer or a slice, which starts with its `*` at `star`.
    fn pointer_to(&mut self, mutable: bool, star: Span) -> TypeExpr {
        if self.at(TokenKind::LeftBracket) {
            return self.bracketed(Some((mutable, star)));
        }
        let to = Box::new(self.ty());
        TypeExpr::Pointer { mutable, span: star.to(to.span()), to }
    }

    /// Reads `[T]` or `[T; 3]`. `pointer` is what stands in front of it: whether it is mutable, and its `*`.
    fn bracketed(&mut self, pointer: Option<(bool, Span)>) -> TypeExpr {
        let (open, errors_before) = (self.position, self.recovery.count);
        let start = self.advance().span;
        let of = Box::new(self.ty());
        let len = self.eat(TokenKind::Semicolon).then(|| Box::new(self.array_length(open)));
        self.close(open, if len.is_some() { "`]`" } else { "`;` or `]`" });
        let span = self.span_from(start);
        if self.recovery.count > errors_before {
            return TypeExpr::Error(span);
        }
        match (len, pointer) {
            (Some(len), None) => TypeExpr::Array { of, len, span },
            (Some(len), Some((mutable, star))) => {
                let to = Box::new(TypeExpr::Array { of, len, span });
                TypeExpr::Pointer { mutable, to, span: star.to(span) }
            }
            (None, Some((mutable, star))) => TypeExpr::Slice { mutable, of, span: star.to(span) },
            (None, None) => {
                let help = "write `*const […]` or `*[…]` for a slice, or `[…; 3]` for an array with 3 values";
                self.report(span, "this type doesn't say how many values it has", help);
                TypeExpr::Error(span)
            }
        }
    }

    /// Reads the length in the brackets at `open`. If it is nested too deeply, only the brackets are skipped, since
    /// there may be no function body around them.
    fn array_length(&mut self, open: usize) -> Expr {
        let body = self.recovery.body.replace(open);
        let gave_up = self.recovery.gave_up;
        let len = self.expression();
        self.recovery.body = body;
        self.recovery.gave_up = gave_up;
        len
    }

    /// Reads the rest of a path to a type.
    fn named_type(&mut self, first: Ident) -> TypeExpr {
        match self.path_after(first, "the name of a type") {
            Some(path) => TypeExpr::Name { id: self.node(), path },
            None => TypeExpr::Error(self.span_from(first.span)),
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
            TokenKind::Star
                | TokenKind::Const
                | TokenKind::And
                | TokenKind::AndAnd
                | TokenKind::Mut
                | TokenKind::Alias
        ) {
            self.advance();
        }
        if starts_type(self.peek().kind) {
            self.skip_token();
        }
        TypeExpr::Error(self.span_from(start))
    }
}
