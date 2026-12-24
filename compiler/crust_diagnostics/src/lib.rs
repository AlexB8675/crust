//! Errors and warnings: building them, collecting them, and printing them with the source they point at.
//!
//! See `docs/compiler/diagnostics.md`.

mod codes;
mod diagnostic;
mod render;

pub use codes::{Code, Severity};
pub use diagnostic::{Diagnostic, Diagnostics, Label};
pub use render::render;
