//! Positions in source files.

use crate::Symbol;

crate::define_id!(
    /// A file in a [`SourceMap`](crate::SourceMap).
    pub struct FileId
);

crate::define_id!(
    /// The macro call that produced a piece of code, or [`ExpansionId::ROOT`].
    pub struct ExpansionId
);

impl ExpansionId {
    /// Code written directly in a source file, not produced by a macro.
    pub const ROOT: Self = Self(0);
}

/// A range of bytes in a file, and the macro call it came from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Span {
    pub file: FileId,
    pub start: u32,
    pub end: u32,
    pub expansion: ExpansionId,
}

impl Span {
    /// A span in code that no macro produced.
    pub fn new(file: FileId, start: u32, end: u32) -> Self {
        Self { file, start, end, expansion: ExpansionId::ROOT }
    }

    /// How many bytes it covers.
    pub fn length(self) -> usize {
        self.end.saturating_sub(self.start) as usize
    }

    /// The span from the start of `self` to the end of `end`.
    pub fn to(self, end: Span) -> Span {
        Span { end: end.end, ..self }
    }
}

/// A name at a position in the source.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ident {
    pub name: Symbol,
    pub span: Span,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Id;

    #[test]
    fn to_covers_both_spans() {
        let file = FileId::from_index(0);
        let joined = Span::new(file, 3, 5).to(Span::new(file, 8, 9));
        assert_eq!(joined, Span::new(file, 3, 9));
    }
}
