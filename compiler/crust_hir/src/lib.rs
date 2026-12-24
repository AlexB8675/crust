//! The high-level representation: the program with names resolved and convenience syntax removed.
//!
//! See `docs/compiler/hir.md`.

mod hir;
mod lower;
mod print;
#[cfg(test)]
mod tests;
mod verify;

pub use hir::*;
pub use lower::lower;
pub use print::{print_hir, with_alias};
pub use verify::verify;
