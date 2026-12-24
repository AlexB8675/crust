//! The mid-level representation: every function as simple steps in blocks that jump to each other.
//!
//! See `docs/compiler/mir.md`.

mod bit_set;
mod build;
mod graph;
mod init_check;
mod mir;
mod origins;
mod print;
mod simplify;
#[cfg(test)]
mod tests;
mod verify;

pub use bit_set::BitSet;
pub use build::{BuildOptions, build};
pub use graph::print_graph;
pub use init_check::check_initialized;
pub use mir::*;
pub use origins::{Origin, Origins, Region, Summaries, Summary, param_bit};
pub use print::print_mir;
pub use simplify::simplify;
pub use verify::verify;
