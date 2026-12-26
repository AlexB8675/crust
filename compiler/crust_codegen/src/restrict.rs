//! Decides what LLVM learns about `restrict`: which parameters have the attribute `noalias`, and which calls it only
//! inlines after it has used this.
//!
//! See the section about `restrict` in `docs/compiler/codegen.md`.

use crust_mir::{BitSet, Body, Operand, Origins, Summaries, param_bit};
use crust_resolve::FnId;

use crate::{Input, Options};

pub struct Restrict<'a> {
    input: &'a Input<'a>,
    /// Those of all functions in the program, or `None` if `restrict` is ignored.
    summaries: Option<Summaries>,
    /// Whether LLVM inlines functions at all.
    pub has_inlining: bool,
}

impl<'a> Restrict<'a> {
    pub fn new(input: &'a Input<'a>, options: &Options) -> Self {
        let summaries = (!options.ignore_restrict)
            .then(|| Summaries::compute(input.program, input.types, input.layouts, input.functions));
        Self { input, summaries, has_inlining: options.profile.is_optimized() }
    }

    /// Whether LLVM may take a parameter for the only way to its memory. This needs more than a `restrict`: LLVM can use
    /// one pointer in place of another, see [`Summary::escapes`](crust_mir::Summary::escapes).
    pub fn is_noalias(&self, id: FnId, param: usize) -> bool {
        let (function, Some(summaries)) = (&self.input.program.fns[id], &self.summaries) else {
            return false;
        };
        function.signature.restrict[param]
            && !function.is_extern
            && !summaries[id].escapes.contains(param_bit(param))
    }

    fn has_noalias(&self, id: FnId) -> bool {
        (0..self.input.program.fns[id].signature.params.len()).any(|param| self.is_noalias(id, param))
    }

    /// Where the pointers of a function come from, if [`Self::has_to_wait`] needs that for its calls.
    pub fn origins<'b>(&self, id: FnId, body: &'b Body) -> Option<Origins<'b>>
    where
        'a: 'b,
    {
        let summaries = self.summaries.as_ref().filter(|_| self.has_inlining && self.has_noalias(id))?;
        Some(Origins::compute(body, summaries, self.input.types, self.input.layouts))
    }

    /// Whether a call must not be inlined at once, because LLVM would lose a promise that it hasn't used yet. The
    /// promise isn't lost if the caller makes the same one: each `noalias` parameter gets a pointer that comes from one
    /// of the caller's, and no other argument comes from that one too.
    ///
    /// `origins` are those of the caller. This is only about speed: the result is right either way.
    pub fn has_to_wait(
        &self,
        caller: FnId,
        callee: FnId,
        args: &[Operand],
        origins: Option<&Origins>,
    ) -> bool {
        if !self.has_inlining || !self.has_noalias(callee) {
            return false;
        }
        let Some(origins) = origins else { return true };
        let args: Vec<_> = args.iter().map(|arg| origins.of_value(arg)).collect();
        let (mut used, mut used_again) = (BitSet::EMPTY, BitSet::EMPTY);
        for arg in &args {
            let mut again = arg.params;
            again.intersect(&used);
            used_again.union(&again);
            used.union(&arg.params);
        }
        let is_promised = |param: usize| {
            args[param]
                .only_param()
                .is_some_and(|from| self.is_noalias(caller, from) && !used_again.contains(from))
        };
        (0..args.len()).any(|param| self.is_noalias(callee, param) && !is_promised(param))
    }
}
