//! Finds out which parameters the aliasing rule is about, and which of them have an `alias`.

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_hir::Program;
use crust_resolve::FnId;
use crust_source::{IdVec, Interner};

use crate::check::Signature;
use crate::layout::Layouts;
use crate::types::{Type, TypeId, Types};

/// Completes [`Signature::alias`], which only says by now where an `alias` is written, and reports the wrong ones.
pub(crate) fn find_alias(
    program: &Program,
    types: &Types,
    layouts: &Layouts,
    names: &Interner,
    signatures: &mut IdVec<FnId, Signature>,
    out: &mut Diagnostics,
) {
    for (function, signature) in program.fns.iter().zip(signatures.iter_mut()) {
        let params = signature.alias.iter_mut().zip(&signature.params).zip(&function.params);
        for (index, ((alias, ty), written)) in params.enumerate() {
            match layouts.pointer(*ty, types) {
                Some(pointer) => {
                    // C promises nothing about its pointers.
                    *alias |= function.is_extern || leads_to_alias(pointer, types, layouts);
                }
                None => {
                    if let Some(at) = written.alias
                        && *ty != TypeId::ERROR
                    {
                        let message = format!("`alias` has no meaning for `{}`", types.name(*ty, names));
                        let help = if function.has_receiver && index == 0 {
                            "write `*alias self` to get a pointer to the value"
                        } else {
                            "only pointers, slices, text, and enums that are a pointer or null can have it"
                        };
                        out.push(Diagnostic::error(Code::E0106, at, message).help(help));
                    }
                    *alias = false;
                }
            }
        }
    }
}

/// Whether there is an `alias struct` behind a pointer.
fn leads_to_alias(pointer: TypeId, types: &Types, layouts: &Layouts) -> bool {
    match types.get(pointer) {
        Type::Pointer { to, .. } | Type::Slice { of: to, .. } => layouts.of(to).is_alias,
        _ => false,
    }
}
