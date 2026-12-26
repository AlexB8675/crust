//! Turns tokens into a syntax tree, and recovers from mistakes so one run shows them all.
//!
//! Every parsing function returns a node even when the source is wrong, so the tree is always complete.
//! `recovery` holds the rules for reporting a mistake and finding the place to continue from.

mod expressions;
mod items;
mod loops;
mod patterns;
mod recovery;
mod statements;
#[cfg(test)]
mod tests;
mod types;
mod uses;

use crust_diagnostics::Diagnostics;
use crust_source::parallel::STACK_BYTES;
use crust_source::{Ident, Interner, Span, Symbol};

use crate::ast::{File, Item, Lost, NodeId};
use crate::token::{Token, TokenKind};
use recovery::Recovery;

/// The highest tree the parser builds. Anything higher is an error, so that later stages can walk
/// the tree recursively. They need [`with_deep_stack`] for it.
pub const MAX_DEPTH: u32 = 2_000;

/// Runs `work` on a thread with enough stack for a tree of [`MAX_DEPTH`].
pub fn with_deep_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK_BYTES).spawn_scoped(scope, work);
        let result = thread.expect("the system can't start a thread").join();
        result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

/// Parses the tokens of one file. `tokens` must come from [`lex`](crate::lex).
pub fn parse(tokens: &[Token], names: &Interner, out: &mut Diagnostics) -> File {
    let mut parser = Parser {
        tokens,
        position: 0,
        names,
        out,
        node_count: 0,
        depth: 0,
        height: 0,
        in_condition: false,
        misplaced: Vec::new(),
        lost: Lost::default(),
        recovery: Recovery::default(),
    };
    let items = parser.items();
    File { items, node_count: parser.node_count, lost: parser.lost }
}

struct Parser<'a> {
    tokens: &'a [Token],
    /// The index of the next token.
    position: usize,
    names: &'a Interner,
    out: &'a mut Diagnostics,
    node_count: u32,
    /// How many expressions we are inside of.
    depth: u32,
    /// The height of the highest tree finished in the current call of `nested`.
    height: u32,
    /// Whether a `{` after a name starts a block, as in `if a { … }`, and not a struct literal.
    in_condition: bool,
    /// The constants and `use` lines that were found inside functions, which has been reported.
    misplaced: Vec<Item>,
    lost: Lost,
    recovery: Recovery,
}

impl Parser<'_> {
    fn peek(&self) -> Token {
        // The last token is always `Eof`, and nothing moves past it.
        self.tokens[self.position]
    }

    fn at(&self, kind: TokenKind) -> bool {
        self.peek().kind == kind
    }

    /// Moves past the next token and returns it.
    fn advance(&mut self) -> Token {
        let token = self.peek();
        if token.kind != TokenKind::Eof {
            self.position += 1;
        }
        token
    }

    fn eat(&mut self, kind: TokenKind) -> bool {
        let found = self.at(kind);
        if found {
            self.advance();
        }
        found
    }

    /// Moves past a token that must be here, or reports that it is missing.
    fn expect(&mut self, kind: TokenKind) -> bool {
        self.restrict_before(|next| next == kind);
        let found = self.eat(kind);
        if !found {
            self.unexpected(&kind.describe(self.names));
        }
        found
    }

    /// Where the bracket `open` is, which must be next.
    fn position_of(&mut self, open: TokenKind) -> usize {
        self.restrict_before(|next| next == open);
        self.position
    }

    /// Reads a name. `what` says what it is for: "a function name".
    fn name(&mut self, what: &str) -> Option<Ident> {
        self.restrict_before_name();
        let token = self.peek();
        if let TokenKind::Ident(name) = token.kind {
            self.advance();
            return Some(Ident { name, span: token.span });
        }
        let help = token.kind.keyword().map(|word| format!("`{word}` is a keyword; use another name"));
        self.unexpected_with_help(what, help.as_deref());
        None
    }

    /// Reads a name, or a `_` in its place, for something that is never used.
    fn name_or_underscore(&mut self, what: &str) -> Option<Ident> {
        let token = self.peek();
        if self.eat(TokenKind::Underscore) {
            return Some(Ident { name: Symbol::UNDERSCORE, span: token.span });
        }
        self.name(what)
    }

    fn node(&mut self) -> NodeId {
        self.node_count += 1;
        crust_source::Id::from_index(self.node_count as usize - 1)
    }

    /// The span from `start` to the end of the last token read.
    fn span_from(&self, start: Span) -> Span {
        let last = self.tokens[self.position.saturating_sub(1)].span;
        if last.end < start.end { start } else { start.to(last) }
    }
}
