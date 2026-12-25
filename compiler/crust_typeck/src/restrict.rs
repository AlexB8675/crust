//! Reports every `restrict` on a parameter that is no pointer.

use crust_diagnostics::{Code, Diagnostic, Diagnostics};
use crust_hir::Program;
use crust_resolve::FnId;
use crust_source::IdVec;

use crate::check::Signature;
use crate::layout::Layouts;
use crate::types::{TypeId, Types};

/// Reports the wrong ones, and removes them from [`Signature::restrict`].
pub(crate) fn check_restrict(
    program: &Program,
    types: &Types,
    layouts: &Layouts,
    signatures: &mut IdVec<FnId, Signature>,
    out: &mut Diagnostics,
) {
    for (function, signature) in program.fns.iter().zip(signatures.iter_mut()) {
        let params = signature.restrict.iter_mut().zip(&signature.params).zip(&function.params);
        for (index, ((restrict, ty), written)) in params.enumerate() {
            let Some(at) = written.restrict.filter(|_| layouts.pointer(*ty, types).is_none()) else {
                continue;
            };
            *restrict = false;
            if *ty == TypeId::ERROR {
                continue;
            }
            let message = format!("`restrict` has no meaning for `{}`", types.name(*ty));
            let help = if function.has_receiver && index == 0 {
                "write `restrict *self` to get a pointer to the value"
            } else {
                "only pointers, slices, text, and enums that are a pointer or null can have it"
            };
            out.push(Diagnostic::error(Code::E0106, at, message).help(help));
        }
    }
}
