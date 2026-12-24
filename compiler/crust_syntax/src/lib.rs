//! From text to syntax tree: the lexer, the tree, the parser and the tree's printer.
//!
//! See `docs/compiler/syntax.md`.

pub mod ast;
mod lexer;
mod parser;
mod primitive;
mod print;
mod token;

pub use lexer::{lex, name_problem};
pub use parser::{MAX_DEPTH, parse, with_deep_stack};
pub use primitive::{PrimitiveType, primitive};
pub use print::print_ast;
pub use token::{Token, TokenKind};
