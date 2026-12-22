//! The mid-level representation: every function as simple steps in blocks that jump to each other.
//!
//! See `docs/compiler/mir.md`.

mod build;
mod graph;
mod mir;
mod print;
mod simplify;
#[cfg(test)]
mod tests;
mod verify;

pub use build::{BuildOptions, build};
pub use graph::print_graph;
pub use mir::*;
pub use print::print_mir;
pub use simplify::simplify;
pub use verify::verify;
