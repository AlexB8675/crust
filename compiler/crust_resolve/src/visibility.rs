//! Who can use what: something without `pub` belongs to the module that defines it and to those below that one.

use crust_diagnostics::{Code, Diagnostic};
use crust_source::Span;

use crate::{ModuleId, ModuleTree};

impl ModuleTree {
    /// Whether code in `module` can use what `owner` defines.
    pub fn can_use(&self, module: ModuleId, owner: ModuleId, is_pub: bool) -> bool {
        is_pub || self.is_inside(module, owner)
    }
}

/// The error for something private. `what` is its kind, such as `"function"`.
pub fn private(what: &str, name: &str, used: Span, defined: Span) -> Diagnostic {
    Diagnostic::error(Code::E0207, used, format!("the {what} `{name}` is private"))
        .label("can't be used here")
        .also(defined, "defined here without `pub`")
}
