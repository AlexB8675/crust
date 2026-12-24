//! Tells LLVM what the aliasing rule says about a function: which memory it only uses through one of its parameters.
//!
//! See the section about aliasing in `docs/compiler/codegen.md`.

use std::cell::RefCell;

use crust_mir::{BitSet, Function, Operand, Origin, Origins, Place, Region, Slot, Summaries, param_bit};
use crust_resolve::FnId;
use crust_source::Id;
use rustc_hash::FxHashMap;

use crate::Input;
use crate::function::FunctionGenerator;
use crate::llvm::{Scope, ScopeList, Session, Value};

/// How LLVM learns the rule for a function.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rule {
    /// Every pointer parameter has the attribute `noalias`.
    Attributes,
    /// Every use of memory says which parameters it is through, and which not. This is for functions where the
    /// attribute would promise too much: some parameters have an `alias`, or one without it gets to memory. Its bytes
    /// can be read as a number there, which LLVM can mix up with an equal number that is made from another pointer.
    Scopes,
    /// There is nothing to say.
    Nothing,
}

impl Rule {
    /// The rule for a function of the program, whose summary must be known.
    pub fn of(id: FnId, input: &Input, summaries: &Summaries) -> Self {
        let function = &input.program.fns[id];
        let (exclusive, aliased) = pointers(function, input);
        if function.is_extern || exclusive.is_empty() {
            Rule::Nothing
        } else if aliased.is_empty() && exclusive.without(&summaries[id].escapes) == exclusive {
            Rule::Attributes
        } else {
            Rule::Scopes
        }
    }
}

/// The pointer parameters without and with an `alias`, by [`param_bit`].
fn pointers(function: &Function, input: &Input) -> (BitSet, BitSet) {
    let (mut exclusive, mut aliased) = (BitSet::EMPTY, BitSet::EMPTY);
    let signature = &function.signature;
    for (index, (ty, alias)) in signature.params.iter().zip(&signature.alias).enumerate() {
        if input.layouts.pointer(*ty, input.types).is_some() {
            if *alias { &mut aliased } else { &mut exclusive }.insert(param_bit(index));
        }
    }
    (exclusive, aliased)
}

/// What each use of memory in a function says, if its rule is [`Rule::Scopes`].
pub struct Scopes<'a> {
    origins: Origins<'a>,
    /// The pointer parameters without an `alias`, each of which has a scope.
    exclusive: BitSet,
    /// The parameters whose memory can also be used through others.
    aliased: BitSet,
    /// By [`param_bit`].
    scopes: FxHashMap<usize, Scope>,
    lists: RefCell<FxHashMap<BitSet, ScopeList>>,
}

/// What is known about one use of memory.
#[derive(Clone, Copy, Default)]
struct Claim {
    /// It is through one of these parameters. Empty if that isn't sure.
    through: BitSet,
    /// It is through none of these.
    not_through: BitSet,
}

impl Claim {
    /// What is true for two uses of memory.
    fn and(mut self, other: &Self) -> Self {
        self.not_through.intersect(&other.not_through);
        if self.through.is_empty() || other.through.is_empty() {
            self.through = BitSet::EMPTY;
        } else {
            self.through.union(&other.through);
        }
        self
    }
}

impl<'a> Scopes<'a> {
    /// Declares the scopes. This must be at the start of the function: whenever it runs, its parameters are new ones.
    pub fn declare(session: &Session, input: &Input<'a>, id: FnId, summaries: &'a Summaries) -> Self {
        let function = &input.program.fns[id];
        let body = function.body.as_ref().expect("only functions with a body use memory");
        let (mut exclusive, mut aliased) = pointers(function, input);
        if body.param_count as usize >= BitSet::LIMIT {
            // Several parameters have this number.
            exclusive.remove(BitSet::LIMIT - 1);
            aliased.insert(BitSet::LIMIT - 1);
        }
        let name = format!("crust.{}", function.full_name(input.names));
        let domain = session.new_scope_domain(&name);
        let scopes = exclusive.iter().map(|param| {
            let param_name = body.slots[Slot::from_index(param + 1)].name.expect("parameters have names");
            let label = format!("{name}: {}", input.names.get(param_name.name));
            let scope = session.new_scope(domain, &label);
            session.declare_scope(scope);
            (param, scope)
        });
        let scopes = scopes.collect();
        let origins = Origins::compute(body, summaries, input.types, input.layouts);
        Self { origins, exclusive, aliased, scopes, lists: RefCell::default() }
    }

    /// `None` stands for memory of the function itself.
    fn claim(&self, origin: Option<Origin>) -> Claim {
        let Origin { params, elsewhere } = origin.unwrap_or(Origin::ELSEWHERE);
        if params.without(&self.aliased) != params {
            return Claim::default();
        }
        // The rule is only about pointer parameters. What a pointer in a struct leads to is any other memory.
        let is_sure = !elsewhere && params.without(&self.exclusive).is_empty();
        Claim {
            through: if is_sure { params } else { BitSet::EMPTY },
            not_through: self.exclusive.without(&params),
        }
    }

    fn tag(&self, session: &Session, instruction: Value, claim: &Claim) {
        let list = |params: &BitSet| {
            (!params.is_empty()).then(|| {
                let new = || {
                    session.scope_list(&params.iter().map(|param| self.scopes[&param]).collect::<Vec<_>>())
                };
                *self.lists.borrow_mut().entry(*params).or_insert_with(new)
            })
        };
        session.set_scopes(instruction, list(&claim.through), list(&claim.not_through));
    }
}

impl FunctionGenerator<'_, '_> {
    /// Says what is known about an instruction that uses this memory.
    pub fn tag(&self, instruction: Value, region: Region) {
        if let Some(scopes) = &self.scopes {
            scopes.tag(self.session, instruction, &scopes.claim(scopes.origins.of_access(region)));
        }
    }

    /// Like `tag`, for an instruction that uses two places.
    pub fn tag_copy(&self, instruction: Value, from: Region, to: Region) {
        if let Some(scopes) = &self.scopes {
            let [from, to] = [from, to].map(|region| scopes.claim(scopes.origins.of_access(region)));
            scopes.tag(self.session, instruction, &from.and(&to));
        }
    }

    /// Like `tag`, for everything that a call does.
    pub fn tag_call(&self, instruction: Value, callee: FnId, args: &[Operand], target: Place) {
        if let Some(scopes) = &self.scopes {
            let origin = scopes.origins.of_call(callee, args, target);
            scopes.tag(self.session, instruction, &scopes.claim(Some(origin)));
        }
    }
}
