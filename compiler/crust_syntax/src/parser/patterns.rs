//! Patterns, and the arms of a `match`.

use crust_source::{Ident, Span, Symbol};

use super::expressions::continues_expression;
use super::recovery::ends_statements;
use super::{MAX_DEPTH, Parser};
use crate::ast::{Arm, Expr, ExprKind, FieldPattern, Path, Pattern, PatternKind, UnaryOp};
use crate::token::{Token, TokenKind};

/// Whether this token can start a pattern, or something that gets a better error than a missing one.
fn starts_pattern(kind: TokenKind) -> bool {
    use TokenKind::*;
    starts_literal(kind)
        || matches!(
            kind,
            Ident(_)
                | SelfType
                | Underscore
                | Mut
                | And
                | AndAnd
                | Or
                | LeftParen
                | LeftBracket
                | DotDot
                | Error
        )
}

fn starts_literal(kind: TokenKind) -> bool {
    use TokenKind::*;
    matches!(kind, Int { .. } | Float { .. } | Char(_) | Str(_) | CStr(_) | True | False | Minus)
}

impl Parser<'_> {
    /// Reads a pattern, with all its alternatives. `what` says what is missing if there is none.
    pub(super) fn pattern(&mut self, what: &str) -> Pattern {
        let start = self.peek().span;
        if self.depth >= MAX_DEPTH {
            self.too_deep();
            return Pattern { kind: PatternKind::Error, span: start };
        }
        self.depth += 1;
        self.restrict_before(starts_pattern);
        self.eat(TokenKind::Or);
        let mut alternatives = vec![self.single_pattern(what)];
        loop {
            if self.at(TokenKind::OrOr) {
                self.unexpected_with_help("`|`", Some("write `|` between two patterns"));
            } else if !self.at(TokenKind::Or) {
                break;
            }
            self.advance();
            alternatives.push(self.single_pattern("a pattern"));
        }
        self.depth -= 1;
        if alternatives.len() == 1 {
            return alternatives.remove(0);
        }
        Pattern { kind: PatternKind::Or(alternatives), span: self.span_from(start) }
    }

    /// Reads a pattern without alternatives, unless they are in parentheses.
    fn single_pattern(&mut self, what: &str) -> Pattern {
        self.restrict_before(starts_pattern);
        let token = self.peek();
        let kind = match token.kind {
            TokenKind::Underscore => {
                self.advance();
                PatternKind::Any
            }
            TokenKind::Mut => {
                self.advance();
                match self.name("a variable name") {
                    Some(name) => PatternKind::Bind { id: self.node(), mutable: true, name },
                    None => PatternKind::Error,
                }
            }
            TokenKind::Ident(_) if self.starts_range() => self.literal_pattern(),
            TokenKind::Ident(name) => self.path_pattern(name),
            TokenKind::SelfType => self.path_pattern(Symbol::SELF_TYPE),
            TokenKind::And | TokenKind::AndAnd => return self.pointer_pattern(),
            TokenKind::LeftParen => return self.parenthesized_pattern(),
            kind if starts_literal(kind) => self.literal_pattern(),
            TokenKind::LeftBracket => {
                let help = "arrays and slices can't be taken apart yet; use `a[0]`";
                self.unexpected_with_help(what, Some(help));
                self.skip_token();
                PatternKind::Error
            }
            TokenKind::DotDot => {
                self.unexpected_with_help(what, Some("write `_` for each value that isn't needed"));
                self.advance();
                PatternKind::Error
            }
            TokenKind::Error => {
                self.skip_reported();
                PatternKind::Error
            }
            found => {
                let help = found.keyword().map(|word| format!("`{word}` is a keyword; use another name"));
                self.unexpected_with_help(what, help.as_deref());
                return Pattern { kind: PatternKind::Error, span: token.span };
            }
        };
        Pattern { kind, span: self.span_from(token.span) }
    }

    /// Reads `&p`. As with expressions, `&&p` is the same as `&(&p)`.
    fn pointer_pattern(&mut self) -> Pattern {
        let token = self.advance();
        let inner = self.nested_pattern(Self::single_pattern);
        let span = self.span_from(token.span);
        let pattern = Pattern { kind: PatternKind::Pointer(Box::new(inner)), span };
        if token.kind == TokenKind::And {
            return pattern;
        }
        let inner = Pattern { span: Span { start: span.start + 1, ..span }, ..pattern };
        Pattern { kind: PatternKind::Pointer(Box::new(inner)), span }
    }

    /// Reads the pattern inside another one, which counts as one level deeper.
    fn nested_pattern(&mut self, read: impl FnOnce(&mut Self, &str) -> Pattern) -> Pattern {
        if self.depth >= MAX_DEPTH {
            return self.pattern("a pattern");
        }
        self.depth += 1;
        let pattern = read(self, "a pattern");
        self.depth -= 1;
        pattern
    }

    /// Reads `(p)`, or a tuple.
    fn parenthesized_pattern(&mut self) -> Pattern {
        let start = self.peek().span;
        let patterns = self.pattern_list();
        let span = self.span_from(start);
        let Some(mut patterns) = patterns else { return Pattern { kind: PatternKind::Error, span } };
        if patterns.len() == 1 && !self.ended_with_comma() {
            return patterns.remove(0);
        }
        Pattern { kind: PatternKind::Tuple(patterns), span }
    }

    /// Reads the patterns between the parentheses that are next, or returns `None` if one of them is wrong.
    fn pattern_list(&mut self) -> Option<Vec<Pattern>> {
        let (open, errors_before) = (self.position, self.recovery.count);
        self.advance();
        let starts = |kind| starts_pattern(kind) || kind.keyword().is_some() && !ends_statements(kind);
        let patterns = self.list(open, "a pattern", starts, |parser| {
            let start = parser.position;
            let pattern = parser.pattern("a pattern");
            if parser.position == start {
                // A keyword that was meant as a name.
                parser.advance();
            }
            pattern
        });
        (self.recovery.count == errors_before).then_some(patterns)
    }

    /// Reads a pattern that starts with a name: a new variable, or something with a path.
    fn path_pattern(&mut self, first: Symbol) -> PatternKind {
        let span = self.advance().span;
        let first = Ident { name: first, span };
        let Some(path) = self.path_after(first, "a name") else { return PatternKind::Error };
        let id = self.node();
        match self.peek().kind {
            TokenKind::LeftParen => match self.pattern_list() {
                Some(fields) => PatternKind::TupleStruct { id, path, fields },
                None => PatternKind::Error,
            },
            TokenKind::LeftBrace => self.struct_pattern(path),
            _ if path.prefix.is_empty() && first.name != Symbol::SELF_TYPE => {
                PatternKind::Bind { id, mutable: false, name: path.name }
            }
            _ => PatternKind::Path { id, path },
        }
    }

    /// Reads the fields in the braces that are next.
    fn struct_pattern(&mut self, path: Path) -> PatternKind {
        let id = self.node();
        let (open, errors_before) = (self.position, self.recovery.count);
        self.advance();
        let mut rest: Option<Span> = None;
        let starts = |kind| {
            matches!(kind, TokenKind::Ident(_) | TokenKind::Mut | TokenKind::Restrict | TokenKind::DotDot)
        };
        let fields = self.list(open, "a field name or `..`", starts, |parser| {
            if let Some(rest) = rest.take() {
                parser.report(rest, "nothing can follow `..`", "write the `..` at the end");
            }
            if parser.at(TokenKind::DotDot) {
                rest = Some(parser.advance().span);
                return None;
            }
            parser.field_pattern()
        });
        if self.recovery.count > errors_before {
            return PatternKind::Error;
        }
        PatternKind::Struct { id, path, fields: fields.into_iter().flatten().collect(), rest: rest.is_some() }
    }

    /// Reads `x: p`, or `x` or `mut x`, which put the field into a variable with its name.
    fn field_pattern(&mut self) -> Option<FieldPattern> {
        self.restrict_before_name();
        let start = self.peek().span;
        let mutable = self.eat(TokenKind::Mut);
        let name = self.name("a field name")?;
        let pattern = if !mutable && self.eat(TokenKind::Colon) {
            self.pattern("a pattern")
        } else {
            let kind = PatternKind::Bind { id: self.node(), mutable, name };
            Pattern { kind, span: self.span_from(start) }
        };
        Some(FieldPattern { name, pattern })
    }

    /// Whether the name or path that is next is the first value of a range.
    fn starts_range(&self) -> bool {
        let mut after = self.position + 1;
        while self.tokens[after].kind == TokenKind::ColonColon
            && matches!(self.tokens[after + 1].kind, TokenKind::Ident(_))
        {
            after += 2;
        }
        matches!(self.tokens[after].kind, TokenKind::DotDot | TokenKind::DotDotEqual)
    }

    /// Reads a literal, or a range between two of them. The ends of a range can also be names of constants.
    fn literal_pattern(&mut self) -> PatternKind {
        let from = self.literal();
        let range = self.peek();
        if !matches!(range.kind, TokenKind::DotDot | TokenKind::DotDotEqual) {
            return from.map_or(PatternKind::Error, |literal| PatternKind::Literal(Box::new(literal)));
        }
        let help = "write `..=` and the last value, as in `0..=9`";
        if range.kind == TokenKind::DotDot {
            self.unexpected_with_help("`..=`", Some(help));
        }
        self.advance();
        if !starts_literal(self.peek().kind) && !matches!(self.peek().kind, TokenKind::Ident(_)) {
            if range.kind == TokenKind::DotDotEqual {
                self.unexpected_with_help("the last value", Some(help));
            }
            return PatternKind::Error;
        }
        match (from, self.literal()) {
            (Some(from), Some(to)) if range.kind == TokenKind::DotDotEqual => {
                PatternKind::Range { from: Box::new(from), to: Box::new(to) }
            }
            _ => PatternKind::Error,
        }
    }

    /// Reads a literal, which can have a `-` if it is a number, or the name of a constant.
    fn literal(&mut self) -> Option<Expr> {
        let token = self.advance();
        let span = token.span;
        let kind = match token.kind {
            TokenKind::Int { value, suffix } => ExprKind::Int { value, suffix },
            TokenKind::Float { text, suffix } => ExprKind::Float { text, suffix },
            TokenKind::Char(value) => ExprKind::Char(value),
            TokenKind::Str(text) => ExprKind::Str(text),
            TokenKind::True => ExprKind::Bool(true),
            TokenKind::False => ExprKind::Bool(false),
            TokenKind::Ident(name) => {
                ExprKind::Path(self.path_after(Ident { name, span }, "the name of a constant")?)
            }
            TokenKind::CStr(text) => {
                let help = format!("write `{:?}`, and match a `str`", self.names.get(text));
                self.report(span, "text for C can't be a pattern", &help);
                return None;
            }
            TokenKind::Minus
                if matches!(self.peek().kind, TokenKind::Int { .. } | TokenKind::Float { .. }) =>
            {
                let operand = Box::new(self.literal()?);
                ExprKind::Unary { op: UnaryOp::Neg, operand }
            }
            _ => {
                self.unexpected("a number");
                return None;
            }
        };
        Some(Expr { id: self.node(), kind, span: self.span_from(span) })
    }

    /// Reads a `match`.
    pub(super) fn match_expression(&mut self) -> Expr {
        let start = self.advance().span;
        let value = if self.starts_arms() {
            self.unexpected_with_help("a value", Some("write the value to match before the `{`"));
            self.expr(ExprKind::Error, self.peek().span)
        } else {
            self.condition()
        };
        let value = Box::new(value);
        if !self.at(TokenKind::LeftBrace) {
            self.unexpected("`{`");
            self.skip_to_brace();
        }
        let mut arms = Vec::new();
        if self.at(TokenKind::LeftBrace) {
            let open = self.position;
            self.advance();
            self.in_brackets(|parser| {
                while !parser.at_end_of_statements() {
                    parser.arm(&mut arms);
                }
            });
            let errors_before = self.recovery.count;
            self.close(open, "a pattern or `}`");
            if self.recovery.count > errors_before {
                arms.push(self.broken_arm());
            }
        } else {
            arms.push(self.broken_arm());
        }
        let span = self.span_from(start);
        self.expr(ExprKind::Match { value, arms }, span)
    }

    /// Whether the braces that are next have the arms of a `match` in them. They could also be a block, as in
    /// `match { a } + 1 { … }`.
    fn starts_arms(&self) -> bool {
        if !self.at(TokenKind::LeftBrace) {
            return false;
        }
        let Some(end) = self.partner(self.position) else { return false };
        let mut at = self.position + 1;
        while at < end {
            if self.tokens[at].kind == TokenKind::FatArrow {
                return true;
            }
            at = self.partner(at).unwrap_or(at) + 1;
        }
        let next = self.tokens[end + 1].kind;
        next != TokenKind::LeftBrace && !continues_expression(next)
    }

    /// Stands for arms that couldn't be read, so that nothing complains about values without an arm.
    fn broken_arm(&mut self) -> Arm {
        let span = self.peek().span;
        let body = Expr { id: self.node(), kind: ExprKind::Error, span };
        Arm { pattern: Pattern { kind: PatternKind::Error, span }, guard: None, body }
    }

    /// Reads an arm, and the `,` after it.
    fn arm(&mut self, arms: &mut Vec<Arm>) {
        let pattern = self.pattern("a pattern");
        let guard = self.eat(TokenKind::If).then(|| self.expression());
        match self.peek().kind {
            TokenKind::FatArrow => _ = self.advance(),
            TokenKind::Arrow | TokenKind::Equal | TokenKind::Colon => {
                let help = "write `=>` between a pattern and its value";
                self.unexpected_with_help("`=>`", Some(help));
                self.advance();
            }
            _ => {
                self.unexpected("`=>`");
                self.skip_arm();
                arms.push(self.broken_arm());
                return;
            }
        }
        let (body, needs_comma) = self.statement_expression();
        arms.push(Arm { pattern, guard, body });
        let next = self.peek();
        if self.eat(TokenKind::Comma) || self.at_end_of_statements() || !needs_comma && !self.has_error_here()
        {
            return;
        }
        if next.kind == TokenKind::Semicolon {
            self.unexpected_with_help("`,` or `}`", Some("write `,` after the value of an arm"));
            self.advance();
            return;
        }
        self.unexpected("`,` or `}`");
        let is_arm = next.starts_line || self.tokens[self.position + 1].kind == TokenKind::FatArrow;
        if !starts_pattern(next.kind) || !is_arm {
            self.skip_arm();
            arms.push(self.broken_arm());
        }
    }

    /// Skips the rest of an arm that can't be read, with the `,` after it.
    fn skip_arm(&mut self) {
        while !self.at_end_of_statements() {
            if self.eat(TokenKind::Comma) {
                return;
            }
            self.skip_token();
        }
    }

    /// Reads the condition after `if` or `while`, up to the block, if it is a `let`.
    pub(super) fn let_condition(&mut self) -> Option<(Pattern, Expr)> {
        let errors_before = self.recovery.count;
        if !self.eat(TokenKind::Let) {
            return None;
        }
        let in_condition = std::mem::replace(&mut self.in_condition, true);
        let mut pattern = self.pattern("a pattern");
        let mut value = if self.recovery.count == errors_before && self.expect(TokenKind::Equal) {
            // `&&` and `||` would belong to the condition, as in Rust.
            self.nested(Self::comparison)
        } else {
            self.expr(ExprKind::Error, self.peek().span)
        };
        if let Token { kind: TokenKind::AndAnd | TokenKind::OrOr, .. } = self.peek() {
            let help = "put the second condition into an `if` inside, or write `(a && b)` for one value";
            self.unexpected_with_help("`{`", Some(help));
        }
        if self.recovery.count > errors_before {
            self.skip_to_brace();
            value.kind = ExprKind::Error;
            pattern.kind = PatternKind::Error;
        }
        self.in_condition = in_condition;
        Some((pattern, value))
    }
}
