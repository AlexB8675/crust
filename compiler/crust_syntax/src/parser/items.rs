//! Functions, structs, enums, constants, global variables, and the blocks that functions can be in.

use crust_source::Span;
use rustc_hash::FxHashSet;

use super::Parser;
use super::recovery::{closing, ends_statements};
use super::types::starts_type;
use crate::ast::{
    Block, EnumItem, Expr, ExprKind, ExternBlock, FieldItem, FnItem, GlobalItem, ImplItem, Item, Param,
    Receiver, ReceiverKind, Shape, StructItem, TypeExpr, VariantItem,
};
use crate::token::TokenKind;

/// The help for `pub(crate)` and the like, which other languages have.
const ONLY_PUB: &str = "write `pub` alone; every module can use the item then";

/// What a function is written in.
#[derive(Clone, Copy, PartialEq)]
enum Container {
    File,
    Extern,
    Impl,
}

impl Parser<'_> {
    pub(super) fn items(&mut self) -> Vec<Item> {
        let mut items = Vec::new();
        let mut is_pub = false;
        while !self.at(TokenKind::Eof) {
            let (first, errors_before) = (self.position, self.recovery.count);
            let start = self.peek().span;
            let mut item = match self.after_pub() {
                TokenKind::Fn => self.function(Container::File).map(Item::Fn),
                TokenKind::Struct => self.structure().map(Item::Struct),
                TokenKind::Enum => self.enumeration().map(Item::Enum),
                TokenKind::Extern => self.extern_block().map(Item::Extern),
                TokenKind::Impl => self.impl_block().map(Item::Impl),
                TokenKind::Const | TokenKind::Static => self.global(),
                TokenKind::Use => Some(self.use_item()),
                _ => {
                    let has_pub = self.eat(TokenKind::Pub);
                    let help = match self.peek().kind {
                        TokenKind::Let => {
                            Some("write `const` for a constant, or `static mut` for a global variable")
                        }
                        TokenKind::LeftParen if has_pub => Some(ONLY_PUB),
                        _ => None,
                    };
                    self.unexpected_with_help("an item, such as `fn` or `struct`", help);
                    None
                }
            };
            if let Some(visible) = item.as_mut().filter(|_| is_pub).and_then(Item::is_pub_mut) {
                *visible = true;
            }
            items.push(item.unwrap_or_else(|| {
                self.skip_to_item();
                self.lose(first);
                Item::Error(self.span_from(start))
            }));
            is_pub = self.belongs_to_pub(is_pub, first, errors_before);
        }
        self.keep_misplaced(&mut items);
        items
    }

    /// Whether the next item belongs to a `pub` before it, because only a mistake in the same line is between them, as in
    /// `pub(crate) fn f()`. If it were private, everything that uses it would be an error.
    ///
    /// `first` is where the last item started, and `is_pub` what this function returned for that one.
    fn belongs_to_pub(&self, is_pub: bool, first: usize, errors_before: usize) -> bool {
        (is_pub || self.tokens[first].kind == TokenKind::Pub)
            && self.recovery.count > errors_before
            && !self.peek().starts_line
    }

    /// Adds the constants and `use` lines that were found inside functions, so that nothing complains about unknown
    /// names. Only one of each name is needed for that.
    fn keep_misplaced(&mut self, items: &mut Vec<Item>) {
        let mut known = FxHashSet::default();
        if !self.misplaced.is_empty() {
            known.extend(items.iter().filter_map(Item::name).map(|name| name.name));
            let foreign = items.iter().filter_map(|item| match item {
                Item::Extern(block) => Some(&block.fns),
                _ => None,
            });
            known.extend(foreign.flatten().map(|function| function.name.name));
        }
        let misplaced = std::mem::take(&mut self.misplaced).into_iter();
        items.extend(misplaced.filter(|item| item.name().is_none_or(|name| known.insert(name.name))));
    }

    /// Whether a constant, a global variable or a `use` starts here, in the block at `open`. If the block is never
    /// closed, it is probably meant to be outside.
    pub(super) fn at_misplaced(&self, open: usize) -> bool {
        let is_item = match self.peek().kind {
            TokenKind::Const | TokenKind::Static => {
                matches!(self.tokens[self.position + 1].kind, TokenKind::Ident(_) | TokenKind::Mut)
            }
            kind => kind == TokenKind::Use,
        };
        is_item && !self.has_error_here() && self.partner(open).is_some()
    }

    /// Reads and reports a constant or a global variable inside a function.
    pub(super) fn constant_in_block(&mut self) {
        let help = "constants and global variables belong outside of functions";
        self.unexpected_with_help("a statement", Some(help));
        let item = self.global();
        self.misplaced.extend(item);
    }

    /// Reads a constant or a global variable, or returns `None` when it has no name.
    fn global(&mut self) -> Option<Item> {
        let start = self.peek().span;
        let is_pub = self.eat(TokenKind::Pub);
        let is_static = self.advance().kind == TokenKind::Static;
        self.restrict_before_name();
        let mut mutable = self.at(TokenKind::Mut);
        if mutable && !is_static {
            let help = "a constant can't change; write `static mut` for a global variable";
            self.unexpected_with_help("a name", Some(help));
            mutable = false;
            self.advance();
        } else {
            self.eat(TokenKind::Mut);
        }
        if self.at(TokenKind::Fn) {
            let help = "functions can't run while the program is compiled; write `fn` alone";
            self.unexpected_with_help("a name", Some(help));
            return None;
        }
        let name = self.name("a name")?;
        let (what, example) = match (is_static, mutable) {
            (true, true) => ("a global variable", "static mut N: i32 = 4;"),
            (true, false) => ("a global variable", "static N: i32 = 4;"),
            (false, _) => ("a constant", "const N: i32 = 4;"),
        };
        let ty = if self.at(TokenKind::Equal) {
            self.unexpected_with_help("`:`", Some(&format!("write its type, as in `{example}`")));
            TypeExpr::Error(name.span)
        } else {
            self.expect(TokenKind::Colon);
            self.ty()
        };
        let value = if self.at(TokenKind::Semicolon) {
            self.unexpected_with_help("`=`", Some(&format!("{what} needs a value, as in `{example}`")));
            let span = self.advance().span;
            Expr { id: self.node(), kind: ExprKind::Error, span }
        } else {
            self.expect(TokenKind::Equal);
            self.global_value()
        };
        let item = GlobalItem { is_pub, mutable, name, ty, value, span: self.span_from(start) };
        Some(if is_static { Item::Static(item) } else { Item::Const(item) })
    }

    /// Reads the value of a constant or a global variable, and the `;` after it.
    fn global_value(&mut self) -> Expr {
        let body = self.recovery.body.take();
        let gave_up = std::mem::take(&mut self.recovery.gave_up);
        let errors_before = self.recovery.count;
        let mut value = self.expression();
        if !std::mem::replace(&mut self.recovery.gave_up, gave_up) {
            self.end_item(body.is_none());
        }
        self.recovery.body = body;
        if self.recovery.count > errors_before {
            value.kind = ExprKind::Error;
        }
        value
    }

    /// The next token, or the one after it if that is `pub`.
    fn after_pub(&self) -> TokenKind {
        let next = self.tokens.get(self.position + 1).filter(|_| self.at(TokenKind::Pub));
        next.map_or(self.peek().kind, |next| next.kind)
    }

    /// Reads the keyword of a block that can't be `pub`.
    fn block_keyword(&mut self, keyword: TokenKind) -> bool {
        if self.at(TokenKind::Pub) {
            let help = "write `pub` before the functions in it";
            self.unexpected_with_help(&keyword.describe(self.names), Some(help));
            self.advance();
        }
        self.expect(keyword)
    }

    fn extern_block(&mut self) -> Option<ExternBlock> {
        let start = self.peek().span;
        let next = self.tokens[self.position..].iter().map(|token| token.kind).take(4);
        if next.take_while(|kind| *kind != TokenKind::LeftBrace).any(|kind| kind == TokenKind::Fn) {
            // In `pub extern "C" fn f()`, only the missing block is a mistake.
            self.eat(TokenKind::Pub);
        }
        if !self.block_keyword(TokenKind::Extern) {
            return None;
        }
        match self.peek().kind {
            TokenKind::Str(abi) if self.names.get(abi) == "C" => _ = self.advance(),
            found => {
                self.unexpected_with_help("`\"C\"`", Some("write `extern \"C\" { … }`"));
                if matches!(found, TokenKind::Str(_)) {
                    self.advance();
                }
            }
        }
        let fns = self.functions(Container::Extern);
        Some(ExternBlock { fns, span: self.span_from(start) })
    }

    fn impl_block(&mut self) -> Option<ImplItem> {
        let start = self.peek().span;
        if !self.block_keyword(TokenKind::Impl) {
            return None;
        }
        let (first, errors_before) = (self.position, self.recovery.count);
        let ty = self.ty();
        if !self.at(TokenKind::LeftBrace) {
            self.unexpected("`{`");
            self.skip_to_brace();
        }
        let has_type = self.recovery.count == errors_before;
        let fns = self.functions(Container::Impl);
        if !has_type {
            self.lose(first);
        }
        Some(ImplItem { ty, fns, span: self.span_from(start) })
    }

    /// Reads the functions between the braces of an `impl` or `extern` block.
    fn functions(&mut self, container: Container) -> Vec<FnItem> {
        let mut fns = Vec::new();
        let open = self.position_of(TokenKind::LeftBrace);
        if !self.expect(TokenKind::LeftBrace) {
            return fns;
        }
        let mut is_pub = false;
        loop {
            let (start, errors_before) = (self.position, self.recovery.count);
            match self.peek().kind {
                TokenKind::Fn | TokenKind::Pub => match self.function(container) {
                    Some(function) => fns.push(FnItem { is_pub: function.is_pub || is_pub, ..function }),
                    None => {
                        self.skip_statement();
                        self.lose(start);
                    }
                },
                TokenKind::RightBrace | TokenKind::Eof => break,
                _ if self.partner(open).is_none() => break,
                found => {
                    let is_constant = matches!(found, TokenKind::Const | TokenKind::Static);
                    let help = "constants and global variables belong outside of blocks";
                    self.unexpected_with_help("`fn` or `}`", is_constant.then_some(help));
                    // `skip_statement` stays at a `let` that starts a line.
                    self.skip_token();
                    self.skip_statement();
                    self.lose(start);
                }
            }
            debug_assert!(self.position > start, "the parser is stuck at token {start}");
            is_pub = self.belongs_to_pub(is_pub, start, errors_before);
        }
        self.close(open, "`fn` or `}`");
        fns
    }

    /// Reads a struct, or returns `None` when it has no name.
    fn structure(&mut self) -> Option<StructItem> {
        let start = self.peek().span;
        let is_pub = self.eat(TokenKind::Pub);
        self.expect(TokenKind::Struct);
        let name = self.name("a struct name")?;
        let errors_before = self.recovery.count;
        let (shape, fields) = self.fields(false);
        if shape != Shape::Named {
            self.end_item(true);
        }
        let is_broken = self.recovery.count > errors_before;
        let span = self.span_from(start);
        Some(StructItem { is_pub, name, shape, fields, is_broken, span })
    }

    /// Reads the fields of a struct or of a variant in an enum, if there are any.
    fn fields(&mut self, in_enum: bool) -> (Shape, Vec<FieldItem>) {
        let open = self.position;
        match self.peek().kind {
            TokenKind::LeftBrace => {
                self.advance();
                let fields = self.list(open, "a field", starts_field, |parser| parser.field(in_enum));
                (Shape::Named, fields.into_iter().flatten().collect())
            }
            TokenKind::LeftParen => {
                self.advance();
                let read = |parser: &mut Self| {
                    let is_pub = parser.is_pub("a type", in_enum);
                    FieldItem { is_pub, name: None, ty: parser.ty() }
                };
                (Shape::Tuple, self.list(open, "a type", starts_tuple_field, read))
            }
            _ => (Shape::Unit, Vec::new()),
        }
    }

    /// Reads an enum, or returns `None` when it has no name.
    fn enumeration(&mut self) -> Option<EnumItem> {
        let start = self.peek().span;
        let is_pub = self.eat(TokenKind::Pub);
        self.expect(TokenKind::Enum);
        let name = self.name("an enum name")?;
        let (open, errors_before) = (self.position_of(TokenKind::LeftBrace), self.recovery.count);
        let variants = if self.expect(TokenKind::LeftBrace) {
            self.list(open, "a variant", starts_field, Self::variant)
        } else {
            Vec::new()
        };
        let variants = variants.into_iter().flatten().collect();
        let is_broken = self.recovery.count > errors_before;
        Some(EnumItem { is_pub, name, variants, is_broken, span: self.span_from(start) })
    }

    /// Reads a variant, or returns `None` when its name is a keyword.
    fn variant(&mut self) -> Option<VariantItem> {
        self.is_pub("a variant", true);
        let name = self.name("a variant");
        if name.is_none() {
            if !starts_field(self.peek().kind) {
                return None;
            }
            self.advance();
        }
        let (shape, fields) = self.fields(true);
        name.map(|name| VariantItem { name, shape, fields })
    }

    /// Reads the `pub` in front of a field, if there is one, and reports what can't follow it. Inside an enum, reports the
    /// `pub` itself.
    fn is_pub(&mut self, what: &str, in_enum: bool) -> bool {
        if in_enum && self.at(TokenKind::Pub) {
            let help = "a variant and its fields are as public as their enum";
            self.unexpected_with_help(what, Some(help));
            self.advance();
            // If nothing follows the `pub`, that is the same mistake.
            self.mark_as_reported();
            return true;
        }
        let is_pub = self.eat(TokenKind::Pub);
        // The type of `pub (i32, i32)` is a tuple, but nothing can follow that.
        let is_followed = |partner: usize| starts_type(self.tokens[partner + 1].kind);
        let help = match self.peek().kind {
            TokenKind::Pub if is_pub => "one `pub` is enough",
            TokenKind::LeftParen if is_pub && self.partner(self.position).is_some_and(is_followed) => {
                ONLY_PUB
            }
            _ => return is_pub,
        };
        self.unexpected_with_help(what, Some(help));
        self.skip_token();
        self.mark_as_reported();
        true
    }

    /// Reads a field, or returns `None` when it has no name, or a keyword as its name.
    fn field(&mut self, in_enum: bool) -> Option<FieldItem> {
        let is_pub = self.is_pub("a field name", in_enum);
        let name = self.name("a field name");
        match self.peek().kind {
            _ if name.is_some() => {}
            TokenKind::Colon => {}
            kind if starts_field(kind) => _ = self.advance(),
            _ => return None,
        }
        self.expect(TokenKind::Colon);
        let ty = self.ty();
        name.map(|name| FieldItem { is_pub, name: Some(name), ty })
    }

    /// Reads a function, or returns `None` when it has no name.
    fn function(&mut self, container: Container) -> Option<FnItem> {
        let start = self.peek().span;
        let is_pub = self.eat(TokenKind::Pub);
        if is_pub && self.at(TokenKind::LeftParen) {
            self.unexpected_with_help("`fn`", Some(ONLY_PUB));
        }
        if !self.expect(TokenKind::Fn) {
            return None;
        }
        let name = self.name("a function name")?;

        let errors_before = self.recovery.count;
        let open = self.position_of(TokenKind::LeftParen);
        let mut receiver = None;
        let params = if self.expect(TokenKind::LeftParen) {
            let first = self.position;
            let read = |parser: &mut Self| {
                if !parser.at_receiver() {
                    return parser.param();
                }
                let is_first = parser.position == first;
                let found = parser.receiver(container, is_first);
                receiver = receiver.or(found);
                None
            };
            self.list(open, "a parameter", starts_param, read).into_iter().flatten().collect()
        } else {
            Vec::new()
        };
        self.restrict_after_params();
        let is_extern = container == Container::Extern;
        let ret = self.result(is_extern);
        let signature_is_broken = self.recovery.count > errors_before;

        let body = if is_extern { self.no_body() } else { Some(self.body()) };
        let span = self.span_from(start);
        Some(FnItem { is_pub, name, receiver, params, ret, body, signature_is_broken, span })
    }

    /// Reads `->` and the type after it, if there are any. Without the arrow, reports that and still uses the type.
    fn result(&mut self, is_extern: bool) -> Option<TypeExpr> {
        if self.eat(TokenKind::Arrow) {
            return Some(self.ty());
        }
        let ends = |parser: &Self| {
            matches!(parser.peek().kind, TokenKind::LeftBrace | TokenKind::Semicolon)
                || parser.at_end_of_statements()
        };
        if ends(self) {
            return None;
        }
        let expected = if is_extern { "`->` or `;`" } else { "`->` or `{`" };
        self.unexpected_with_help(expected, Some("write `->` before the type of the result"));
        let start = self.peek().span;
        while !starts_type(self.peek().kind) && !ends(self) {
            self.advance();
        }
        Some(if starts_type(self.peek().kind) { self.ty() } else { TypeExpr::Error(start) })
    }

    fn body(&mut self) -> Block {
        if self.at(TokenKind::Semicolon) {
            let help = "only functions in an `extern \"C\"` block have no body";
            self.unexpected_with_help("`{`", Some(help));
            self.advance();
            return self.missing_block();
        }
        self.recovery.body = Some(self.position);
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

    /// Whether a `self` is next, with whatever could be written in front of it. `&self` is one too, so that it can be
    /// explained.
    fn at_receiver(&self) -> bool {
        use TokenKind::*;
        let is_in_front = |kind: &TokenKind| matches!(kind, Star | And | AndAnd | Const | Mut | Restrict);
        let mut kinds = self.tokens[self.position..].iter().map(|token| token.kind).skip_while(is_in_front);
        // With a type after it, this is a parameter with a name that doesn't work.
        kinds.next() == Some(SelfValue) && kinds.next() != Some(Colon)
    }

    /// Reads a `self` found by `at_receiver`, and reports one that can't be here.
    fn receiver(&mut self, container: Container, is_first: bool) -> Option<Receiver> {
        let start = self.peek();
        let mut in_front =
            self.tokens[self.position..].iter().take_while(|token| token.kind != TokenKind::SelfValue);
        let is_borrowed = in_front.any(|token| matches!(token.kind, TokenKind::And | TokenKind::AndAnd));
        let can_be_here = container == Container::Impl && is_first && !is_borrowed;
        let found = can_be_here.then(|| self.receiver_kind());
        while !self.eat(TokenKind::SelfValue) {
            self.advance();
        }
        let span = self.span_from(start.span);
        if let Some((kind, restrict)) = found {
            return Some(Receiver { id: self.node(), kind, restrict, span });
        }
        let (message, help) = match container {
            Container::File => (
                "only a function in an `impl` block can have a `self`",
                "put the function in an `impl` block, or give the parameter a name and a type",
            ),
            Container::Extern => ("a C function can't have a `self`", "give the parameter a name and a type"),
            Container::Impl if !is_first => {
                ("`self` must be the first parameter", "write it before the other parameters")
            }
            Container::Impl => (
                "Crust has pointers instead of references",
                "write `*self` to change the value, or `*const self` to only read it",
            ),
        };
        self.report(span, message, help);
        None
    }

    /// Reads what stands in front of a `self`, and returns where its `restrict` is. Reports whatever else is there.
    fn receiver_kind(&mut self) -> (ReceiverKind, Option<Span>) {
        let errors_before = self.recovery.count;
        let mut restrict = self.restrict();
        let mut kind = ReceiverKind::Value;
        if self.eat(TokenKind::Star) {
            let help = "write it before the `*`, as in `restrict *self`";
            kind = ReceiverKind::Pointer { mutable: self.after_star("`self`", help) };
        }
        if !self.at(TokenKind::SelfValue) && self.recovery.count == errors_before {
            self.unexpected_with_help("`self`", Some("write `self`, `*self` or `*const self`"));
            // It is probably meant for a pointer.
            restrict = restrict.filter(|_| kind != ReceiverKind::Value);
        }
        (kind, restrict)
    }

    /// Reads a parameter, or returns `None` when its name is a keyword.
    fn param(&mut self) -> Option<Param> {
        let id = self.node();
        self.mut_before_name();
        // Without a name after it, it is meant as one itself.
        let next = self.tokens.get(self.position + 1).map(|token| token.kind);
        let is_name = matches!(next, Some(TokenKind::Colon | TokenKind::Comma | TokenKind::RightParen));
        let restrict = if is_name { None } else { self.restrict() };
        self.mut_before_name();
        if self.at(TokenKind::SelfValue) {
            let help = "write `self`, `*self` or `*const self`, without a type";
            self.unexpected_with_help("a parameter name", Some(help));
        }
        let name = self.name_or_underscore("a parameter name");
        if name.is_none() {
            self.skip_token();
            if !self.at(TokenKind::Colon) {
                self.mark_as_reported();
            }
        }
        self.expect(TokenKind::Colon);
        let ty = self.ty();
        name.map(|name| Param { id, restrict, name, ty })
    }

    /// Skips and reports a `mut` in front of the name of a parameter.
    fn mut_before_name(&mut self) {
        // One of them is enough to report.
        while self.at(TokenKind::Mut) && self.tokens[self.position + 1].kind == TokenKind::Mut {
            self.advance();
        }
        if !self.at(TokenKind::Mut) {
            return;
        }
        let mut next = self.tokens[self.position + 1].kind;
        if next == TokenKind::Restrict {
            next = self.tokens[self.position + 2].kind;
        }
        let help = match next {
            TokenKind::Ident(name) => {
                let name = self.names.get(name);
                format!(
                    "leave out the `mut`; to change `{name}`, write `let mut {name} = {name};` in the function"
                )
            }
            TokenKind::Underscore | TokenKind::LeftParen => "leave out the `mut`".into(),
            // What is wrong with a `self` or a keyword is reported there.
            _ if next.keyword().is_some() => {
                self.advance();
                return;
            }
            _ => {
                let help = "leave out the `mut`, and give the parameter a name";
                return self.unexpected_with_help("a parameter name", Some(help));
            }
        };
        self.unexpected_with_help("a parameter name", Some(&help));
        self.advance();
        if self.at(TokenKind::LeftParen) {
            self.mark_as_reported();
        }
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
        let close = closing(self.tokens[open].kind).describe(self.names);
        // Whatever is around the brackets, a `{` inside them can start a struct literal.
        let in_condition = std::mem::take(&mut self.in_condition);
        let mut items = Vec::new();
        let mut expected = format!("{what} or {close}");
        while starts(self.peek().kind) {
            items.push(item(self));
            if self.eat(TokenKind::Comma) {
                continue;
            }
            expected = format!("`,` or {close}");
            let is_forgotten_comma = starts(self.peek().kind) && !self.has_error_here();
            if !is_forgotten_comma || self.partner(open).is_none() {
                break;
            }
            self.unexpected(&expected);
        }
        self.close(open, &expected);
        self.in_condition = in_condition;
        items
    }

    /// Whether the list that has just been read has a `,` after its last item.
    pub(super) fn ended_with_comma(&self) -> bool {
        self.position >= 2 && self.tokens[self.position - 2].kind == TokenKind::Comma
    }
}

/// Whether this token can start a parameter. Keywords do, because they are probably meant as names, and so do
/// `*self` and `&self`.
fn starts_param(kind: TokenKind) -> bool {
    use TokenKind::*;
    matches!(kind, Underscore | Star | And | AndAnd) || (starts_field(kind) && kind != Pub)
}

/// Whether this token can start a field with a name. Keywords do here too.
fn starts_field(kind: TokenKind) -> bool {
    let is_keyword = kind.keyword().is_some() && !ends_statements(kind);
    matches!(kind, TokenKind::Ident(_) | TokenKind::Pub) || is_keyword
}

fn starts_tuple_field(kind: TokenKind) -> bool {
    starts_type(kind) || kind == TokenKind::Pub
}
