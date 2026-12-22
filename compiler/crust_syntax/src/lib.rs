//! From text to syntax tree: the lexer, the tree, the parser and the tree's printer.
//!
//! See `docs/compiler/syntax.md`.

mod lexer;
mod primitive;
mod token;

pub use lexer::lex;
pub use primitive::{PrimitiveType, primitive};
pub use token::{Token, TokenKind};
