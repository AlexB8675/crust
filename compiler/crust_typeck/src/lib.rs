//! Works out the type of every expression and variable, and checks that they fit together.
//!
//! See `docs/compiler/typeck.md`.

mod adts;
mod check;
mod convert;
mod errors;
mod infer;
pub mod layout;
mod members;
mod overlay;
mod pointers;
mod sizes;
#[cfg(test)]
mod tests;
mod types;

pub use check::{BodyTypes, Signature, Typed, check};
pub use errors::{VariableKind, change_of_immutable};
pub use layout::{Layout, Layouts, Scalar, ValueKind};
pub use members::{Adjustment, Member};
pub use types::{Adt, Field, FloatType, IntType, ListId, Type, TypeId, Types, Variant};
