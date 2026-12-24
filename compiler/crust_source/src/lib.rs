//! Source files, positions in them, and the names and ids every other stage shares.
//!
//! See `docs/compiler/source.md`.

mod id_vec;
mod interner;
pub mod parallel;
mod source_map;
mod span;

pub use id_vec::{Id, IdVec};
pub use interner::{Interner, Symbol};
pub use source_map::{Location, SourceMap, display_path};
pub use span::{ExpansionId, FileId, Ident, Span};
