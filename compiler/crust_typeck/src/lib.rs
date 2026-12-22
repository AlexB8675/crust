//! Works out the type of every expression and variable, and checks that they fit together.
//!
//! See `docs/compiler/typeck.md`.

mod check;
mod errors;
mod infer;
#[cfg(test)]
mod tests;
mod types;

pub use check::{BodyTypes, Signature, Typed, check};
pub use types::{FloatType, IntType, Type, TypeId, Types};
