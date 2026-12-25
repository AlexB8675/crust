//! Types as they are written in the source.

use super::{MAX_DEPTH, Parser};
use crate::ast::{Expr, TypeExpr};
use crate::token::TokenKind;
use crust_diagnostics::{Code, Diagnostic};
use crust_source::{Ident, Span, Symbol};

/// The help for a `restrict` in a type or in front of another name.
const RESTRICT_PLACE: &str = "it belongs before the name of a parameter, as in `restrict p: *T`";

/// Whether this token can start a type.
pub(super) fn starts_type(kind: TokenKind) -> bool {
    use TokenKind::*;
    // `&` and `restrict` don't, but they get a better error than a missing type.
    matches!(kind, Ident(_) | SelfType | LeftParen | LeftBracket | Star | And | AndAnd | Restrict)
}

/// Whether this token is a name, or can stand in front of one.
fn is_name_or_mut(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::Ident(_) | TokenKind::Underscore | TokenKind::Mut)
}

impl Parser<'_> {
    /// Reads the `restrict` of a parameter, if it has one, and returns where it is. Reports a second one.
    pub(super) fn restrict(&mut self) -> Option<Span> {
        let first = self.peek().span;
        let is_here = self.eat(TokenKind::Restrict);
        self.skip_restrict("write it once");
        is_here.then_some(first)
    }

    /// Skips a `restrict` without a meaning, if there is one, and reports it. What is around it isn't broken.
    fn skip_restrict(&mut self, help: &str) {
        let at = self.peek().span;
        if self.eat(TokenKind::Restrict) {
            self.out.push(Diagnostic::error(Code::E0106, at, "`restrict` has no meaning here").help(help));
            while self.eat(TokenKind::Restrict) {}
        }
    }

    /// The same for one in front of a name that isn't that of a parameter. Without a name after it, it is probably meant
    /// as one itself.
    pub(super) fn restrict_before_name(&mut self) {
        self.restrict_before(is_name_or_mut);
    }

    /// Skips and reports a `restrict` without a meaning if something that `starts` accepts comes after it.
    pub(super) fn restrict_before(&mut self, starts: impl Fn(TokenKind) -> bool) {
        let next = self.tokens[self.position..].iter().find(|token| token.kind != TokenKind::Restrict);
        if next.is_some_and(|next| starts(next.kind)) {
            self.skip_restrict(RESTRICT_PLACE);
        }
    }

    /// Skips and reports a `restrict` behind the parameters. C++ has it there.
    pub(super) fn restrict_after_params(&mut self) {
        self.skip_restrict(RESTRICT_PLACE);
    }

    /// Reads what can stand between a `*` and `what` it points to. Returns whether that can be changed. `restrict` is the
    /// help for a `restrict` there.
    pub(super) fn after_star(&mut self, what: &str, restrict: &str) -> bool {
        let mut mutable = true;
        loop {
            self.skip_restrict(restrict);
            if self.at(TokenKind::Const) && !mutable {
                self.unexpected_with_help(what, Some("write `const` once"));
            }
            if self.eat(TokenKind::Const) {
                mutable = false;
            } else if !self.skip_mut(what) {
                return mutable;
            }
        }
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
        self.skip_restrict(RESTRICT_PLACE);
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
                let mutable = self.after_star("a type", RESTRICT_PLACE);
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
                | TokenKind::Restrict
        ) {
            self.advance();
        }
        if starts_type(self.peek().kind) {
            self.skip_token();
        }
        TypeExpr::Error(self.span_from(start))
    }
}
