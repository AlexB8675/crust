//! Works out the type of every expression and variable, and checks that they fit together.
//!
//! See `docs/compiler/typeck.md`.

mod adts;
mod arrays;
mod calculate;
mod check;
mod constants;
mod convert;
mod coverage;
mod errors;
mod evaluate;
mod infer;
mod kept;
pub mod layout;
mod loops;
mod members;
mod order;
mod overlap;
mod overlay;
mod patterns;
mod pointers;
mod restrict;
mod sizes;
#[cfg(test)]
mod tests;
mod types;
mod verify;

pub use check::{BodyTypes, Signature, Typed, check};
pub use constants::{Address, ConstValue, Global, Step};
pub use errors::{VariableKind, change_of_immutable};
pub use layout::{Layout, Layouts, Scalar, Tag, ValueKind};
pub use members::{Adjustment, Builtin, Member};
pub use patterns::{Pattern, PatternKind};
pub use types::{Adt, Field, FloatType, IntType, ListId, Type, TypeId, Types, Variant};
pub use verify::verify;
