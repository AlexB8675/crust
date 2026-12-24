//! Building and collecting errors and warnings.

use crust_source::Span;

use crate::{Code, Severity};

/// A place in the source, with a short note about it.
#[derive(Clone, Debug)]
pub struct Label {
    pub span: Span,
    pub text: String,
}

/// An error or a warning.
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
        assert_eq!(code.severity(), Severity::Error);
        Self::new(code, span, message.into())
    }

    pub fn warning(code: Code, span: Span, message: impl Into<String>) -> Self {
        assert_eq!(code.severity(), Severity::Warning);
        Self::new(code, span, message.into())
    }

    fn new(code: Code, span: Span, message: String) -> Self {
        Self {
            code,
            message,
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

    /// Points at another place that helps explain it.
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

/// Every error and warning found so far. No stage stops at the first one.
#[derive(Default)]
pub struct Diagnostics {
    all: Vec<Diagnostic>,
    error_count: usize,
}

impl Diagnostics {
    pub fn push(&mut self, diagnostic: Diagnostic) {
        self.error_count += usize::from(diagnostic.code.severity() == Severity::Error);
        self.all.push(diagnostic);
    }

    /// How many errors there are so far, without the warnings.
    pub fn error_count(&self) -> usize {
        self.error_count
    }

    /// Whether something was found that is more than a warning.
    pub fn has_errors(&self) -> bool {
        self.error_count > 0
    }

    /// Whether there is an error for a part of `span`.
    pub fn has_error_in(&self, span: Span) -> bool {
        self.all.iter().any(|found| {
            let at = found.primary.span;
            let is_inside = at.file == span.file && span.start <= at.start && at.end <= span.end;
            is_inside && found.code.severity() == Severity::Error
        })
    }

    /// Everything in source order, whichever stage found it.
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
        all.push(Diagnostic::warning(Code::W0001, at(12), "d"));
        assert!(!all.has_errors());
        all.push(Diagnostic::error(Code::E0300, at(9), "c"));
        all.push(Diagnostic::error(Code::E0200, at(4), "b"));
        all.push(Diagnostic::error(Code::E0100, at(4), "a"));
        assert_eq!((all.has_errors(), all.error_count()), (true, 3));
        assert!(all.has_error_in(at(9)) && !all.has_error_in(at(12)) && !all.has_error_in(at(8)));
        let order: Vec<_> = all.into_sorted().into_iter().map(|d| d.message).collect();
        assert_eq!(order, ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_program_with_only_warnings_has_no_errors() {
        let at = Span::new(FileId::from_index(0), 0, 1);
        let mut all = Diagnostics::default();
        all.push(Diagnostic::warning(Code::W0001, at, "never reached"));
        assert!(!all.has_errors());
        all.push(Diagnostic::error(Code::E0300, at, "wrong type"));
        assert!(all.has_errors());
        assert_eq!(all.into_sorted().len(), 2);
    }
}
