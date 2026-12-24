//! `use` lines, which bring in names from other modules.

use super::recovery::ends_statements;
use super::{MAX_DEPTH, Parser};
use crate::ast::{Item, Path, UseItem, UseTree};
use crate::token::TokenKind;

impl Parser<'_> {
    /// Reads `use a::{b, c::d as e};`.
    pub(super) fn use_item(&mut self) -> Item {
        let start = self.peek().span;
        let is_pub = self.eat(TokenKind::Pub);
        self.expect(TokenKind::Use);
        let body = self.recovery.body.take();
        let gave_up = std::mem::take(&mut self.recovery.gave_up);
        let errors_before = self.recovery.count;
        let tree = self.use_tree(true);
        if !std::mem::replace(&mut self.recovery.gave_up, gave_up) {
            self.end_item(body.is_none());
        }
        // Whatever stands in front of the `;` could belong to the path.
        let is_broken = self.recovery.count > errors_before;
        self.recovery.body = body;
        Item::Use(UseItem { is_pub, tree, is_broken, span: self.span_from(start) })
    }

    /// Reads and reports a `use` inside a function. The names it would bring in stay unknown, without more errors.
    pub(super) fn use_in_block(&mut self) {
        let help = "`use` belongs outside of functions, and works in the whole file";
        self.unexpected_with_help("a statement", Some(help));
        if let Item::Use(item) = self.use_item() {
            self.misplaced.push(Item::Use(UseItem { tree: None, is_broken: true, ..item }));
        }
    }

    /// Reads a path with everything that is brought in from there, or returns `None` when a part of it is missing.
    /// `is_first` says whether it starts the whole `use`.
    fn use_tree(&mut self, is_first: bool) -> Option<UseTree> {
        if self.depth >= MAX_DEPTH {
            self.too_deep();
            return None;
        }
        self.explain_in_use(is_first);
        let mut path = Path { prefix: Vec::new(), name: self.name("a name")? };
        while self.eat(TokenKind::ColonColon) {
            if self.at(TokenKind::LeftBrace) {
                let open = self.position;
                self.advance();
                self.depth += 1;
                let trees = self.list(open, "a name", starts_use, |parser| parser.use_tree(false));
                self.depth -= 1;
                return Some(UseTree::Group { prefix: path, trees: trees.into_iter().flatten().collect() });
            }
            self.explain_in_use(false);
            let name = self.name("a name")?;
            path.prefix.push(std::mem::replace(&mut path.name, name));
        }
        if self.at(TokenKind::Dot) {
            self.unexpected_with_help("`::` or `;`", Some("write `::` between the names"));
            return None;
        }
        let rename = if self.eat(TokenKind::As) { Some(self.name("a new name")?) } else { None };
        Some(UseTree::Name { path, rename })
    }

    /// Reports what other languages have in a `use`. After that, nothing is reported for the name that is missing.
    fn explain_in_use(&mut self, is_first: bool) {
        let help = match self.peek().kind {
            TokenKind::Star => "name what is needed, as in `use a::{b, c};`",
            TokenKind::Super | TokenKind::SelfValue if is_first => {
                "paths in `use` start at the top of the project, in every file"
            }
            TokenKind::SelfValue => "bring in the module with a `use` of its own",
            TokenKind::Str(_) => "write the name of the module, as in `use shapes;`",
            TokenKind::LeftBrace if is_first => "write one `use` for each",
            _ => return,
        };
        self.unexpected_with_help("a name", Some(help));
    }
}

/// Whether this token can start a part of a `use` in braces. Keywords and `*` do, so that they can be explained.
fn starts_use(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::Ident(_) | TokenKind::Star)
        || kind.keyword().is_some() && !ends_statements(kind)
}
