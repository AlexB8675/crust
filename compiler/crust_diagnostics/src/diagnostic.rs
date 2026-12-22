//! Building and collecting errors.

use crust_source::Span;

use crate::Code;

/// A place in the source, with a short note about it.
#[derive(Clone, Debug)]
pub struct Label {
    pub span: Span,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub code: Code,
    pub message: String,
    /// The mistake itself, marked with `^`.
    pub primary: Label,
    /// Other places that explain it, marked with `-`.
    pub secondary: Vec<Label>,
    pub help: Option<String>,
}

impl Diagnostic {
    pub fn error(code: Code, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            primary: Label { span, text: String::new() },
            secondary: Vec::new(),
            help: None,
        }
    }

    /// Sets the note beside the primary marker.
    pub fn label(mut self, text: impl Into<String>) -> Self {
        self.primary.text = text.into();
        self
    }

    /// Points at another place that helps explain the error.
    pub fn also(mut self, span: Span, text: impl Into<String>) -> Self {
        self.secondary.push(Label { span, text: text.into() });
        self
    }

    /// Suggests a fix.
    pub fn help(mut self, text: impl Into<String>) -> Self {
        self.help = Some(text.into());
        self
    }
}

/// Every error found so far. No stage stops at the first one.
#[derive(Default)]
pub struct Diagnostics {
    all: Vec<Diagnostic>,
}

impl Diagnostics {
    pub fn push(&mut self, diagnostic: Diagnostic) {
        self.all.push(diagnostic);
    }

    pub fn has_errors(&self) -> bool {
        !self.all.is_empty()
    }

    /// The errors in source order, whichever stage found them.
    pub fn into_sorted(mut self) -> Vec<Diagnostic> {
        self.all.sort_by_key(|d| (d.primary.span.file, d.primary.span.start, d.code));
        self.all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crust_source::{FileId, Id};

    #[test]
    fn diagnostics_are_sorted_by_position_then_code() {
        let at = |start| Span::new(FileId::from_index(0), start, start + 1);
        let mut all = Diagnostics::default();
        assert!(!all.has_errors());
        all.push(Diagnostic::error(Code::E0300, at(9), "c"));
        all.push(Diagnostic::error(Code::E0200, at(4), "b"));
        all.push(Diagnostic::error(Code::E0100, at(4), "a"));
        assert!(all.has_errors());
        let order: Vec<_> = all.into_sorted().into_iter().map(|d| d.message).collect();
        assert_eq!(order, ["a", "b", "c"]);
    }
}
