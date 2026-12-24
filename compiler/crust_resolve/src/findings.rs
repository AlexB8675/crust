//! Errors whose help needs a search for similar names.

use crust_diagnostics::{Diagnostic, Diagnostics};
use crust_source::parallel;

use crate::Suggester;

/// Finds the help for an error.
pub type Search<'a> = Box<dyn FnOnce(&mut Suggester) -> Option<String> + Send + 'a>;

/// The errors in one part of a program, such as a function.
///
/// Many parts are checked at the same time, but there is one limit for the work on suggestions in all of them. If the
/// parts searched for similar names themselves, it would depend on the threads which one still can. So they only note
/// what to search, and [`Findings::report`] does it for one part after the other.
#[derive(Default)]
pub struct Findings<'a> {
    errors: Vec<(Diagnostic, Option<Search<'a>>)>,
}

impl<'a> Findings<'a> {
    pub fn push(&mut self, error: Diagnostic) {
        self.errors.push((error, None));
    }

    /// Reports an error that gets its help from a search.
    pub fn push_with_search(&mut self, error: Diagnostic, search: Search<'a>) {
        self.errors.push((error, Some(search)));
    }

    /// Reports an error about an unknown name. The help is the most similar one of the names that would be possible.
    pub fn push_unknown(
        &mut self,
        error: Diagnostic,
        written: &'a str,
        possible: impl Iterator<Item = &'a str> + Send + 'a,
    ) {
        let search = move |suggester: &mut Suggester| did_you_mean(suggester.closest(written, possible));
        self.push_with_search(error, Box::new(search));
    }

    /// Does the searches, and adds the errors to those of the whole program.
    pub fn report(self, suggester: &mut Suggester, out: &mut Diagnostics) {
        for (mut error, search) in self.errors {
            if let Some(search) = search {
                error.help = search(suggester);
            }
            out.push(error);
        }
    }

    /// Runs `work` on every item with [`parallel::map`], and reports what it finds in the order of the items.
    pub fn map<T: Send, R: Send>(
        items: impl IntoIterator<Item = T>,
        weight: impl Fn(&T) -> usize,
        work: impl Fn(T) -> (R, Findings<'a>) + Sync,
        suggester: &mut Suggester,
        out: &mut Diagnostics,
    ) -> Vec<R> {
        let mut take_in = |(result, findings): (R, Findings)| {
            findings.report(suggester, out);
            result
        };
        parallel::map(items, weight, work).into_iter().map(&mut take_in).collect()
    }
}

pub(crate) fn did_you_mean(meant: Option<&str>) -> Option<String> {
    meant.map(|meant| format!("did you mean `{meant}`?"))
}

#[cfg(test)]
mod tests {
    use crust_diagnostics::Code;
    use crust_source::{FileId, Id, Span};

    use super::*;

    #[test]
    fn many_parts_share_one_limit() {
        let known: Vec<String> = (0..10_000).map(|index| format!("some_function_{index}")).collect();
        let at = Span::new(FileId::from_index(0), 0, 1);
        let work = |_: usize| {
            let mut findings = Findings::default();
            let error = Diagnostic::error(Code::E0200, at, "unknown");
            findings.push_unknown(error, "some_funtcion_5", known.iter().map(String::as_str));
            ((), findings)
        };
        let mut out = Diagnostics::default();
        Findings::map(0..1_000, |_| 10_000, work, &mut Suggester::default(), &mut out);
        let errors = out.into_sorted();
        assert_eq!(errors.len(), 1_000);
        let is_helped = |error: &Diagnostic| error.help.as_deref() == Some("did you mean `some_function_5`?");
        let helped = errors.iter().take_while(|error| is_helped(error)).count();
        assert!((1..100).contains(&helped), "the first ones get help: {helped}");
        assert!(errors[helped..].iter().all(|error| error.help.is_none()));
    }
}
