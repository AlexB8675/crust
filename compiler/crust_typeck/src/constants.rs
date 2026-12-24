//! Works out the values of constants, the first values of global variables, and the lengths of arrays.

use std::sync::Arc;

use crust_diagnostics::Diagnostics;
use crust_hir::{self as hir, Body, LengthId, Program};
use crust_resolve::{ConstId, StaticId, Suggester};
use crust_source::{IdVec, Interner, Symbol};

use crate::adts;
use crate::check::{Because, BodyTypes, Checker, Expected, Globals};
use crate::errors::not_constant;
use crate::evaluate::Evaluator;
use crate::members::Members;
use crate::order::{Item, order};
use crate::types::{Type, TypeId, TypeStore, Types, written_type};

/// A value that is known while the program is compiled.
#[derive(Clone, PartialEq, Debug)]
pub enum ConstValue {
    /// A whole number, or a pointer that was made from one.
    Int(i128),
    /// An `f32` is one that fits, so converting it back changes nothing.
    Float(f64),
    Bool(bool),
    Char(char),
    Str(Symbol),
    /// The address of a text for C.
    CStr(Symbol),
    Unit,
    /// The parts of a struct, an enum, a tuple or an array, in the order of the type. Only an enum has variants
    /// other than 0.
    Aggregate {
        variant: u32,
        fields: Arc<[ConstValue]>,
    },
    /// An array with the same value `len` times.
    Repeat {
        value: Arc<ConstValue>,
        len: u64,
    },
    Address(Address),
    Slice {
        /// The address of the first value.
        start: Arc<ConstValue>,
        len: u64,
    },
}

/// The address of a global variable, or of a part of it.
#[derive(Clone, PartialEq, Debug)]
pub struct Address {
    pub of: StaticId,
    /// Leads to the part. Each step adds to the address, even if `as` has changed what it points to.
    pub path: Vec<Step>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// To a field of this struct or tuple.
    Field(TypeId, u32),
    /// Over this many values of a type, which lie next to each other.
    Values(TypeId, u64),
}

/// A constant or a global variable.
pub struct Global {
    pub ty: TypeId,
    /// The type of its address: `*T` for a `static mut`, and `*const T` for everything else.
    pub pointer: TypeId,
    /// Its first value, which is the only one if it isn't a `static mut`. `None` after an error.
    pub value: Option<ConstValue>,
}

impl Global {
    const UNKNOWN: Self = Self { ty: TypeId::ERROR, pointer: TypeId::ERROR, value: None };

    fn new(program: &Program, global: &hir::Global, lengths: &Lengths, types: &mut Types) -> Self {
        let ty = written_type(program, lengths, global.ty, types);
        let pointer = types.intern(Type::Pointer { to: ty, mutable: global.mutable });
        Self { ty, pointer, value: None }
    }
}

/// The calculated lengths of arrays. `None` for one that has an error, or that isn't known yet.
pub(crate) type Lengths = IdVec<LengthId, Option<u64>>;

/// Everything about constants and global variables. While it is worked out, the rest is unknown, as after an error.
pub(crate) struct Constants {
    pub consts: IdVec<ConstId, Global>,
    pub statics: IdVec<StaticId, Global>,
    pub lengths: Lengths,
}

/// A value, and the types of the expressions in it.
pub(crate) type CheckedBody<'a> = (&'a Body, BodyTypes);

/// Defines all structs and enums, and works out all constants. Returns also what `check_sizes` has to look at.
pub(crate) fn define<'a>(
    program: &'a Program,
    names: &Interner,
    types: &mut Types,
    members: &Members,
    suggester: &mut Suggester,
    out: &mut Diagnostics,
) -> (Constants, Vec<CheckedBody<'a>>) {
    adts::declare(program, names, types);
    let constants = Constants {
        consts: program.consts.iter().map(|_| Global::UNKNOWN).collect(),
        statics: program.statics.iter().map(|_| Global::UNKNOWN).collect(),
        lengths: program.lengths.iter().map(|_| None).collect(),
    };
    let order = order(program, names, out);
    let mut work = Work { program, names, types, members, suggester, out, constants, checked: Vec::new() };
    for item in order {
        work.item(item);
    }
    // Their values can only depend on what is known by now.
    for (id, global) in program.statics.iter_enumerated() {
        let ty = work.constants.statics[id].ty;
        work.constants.statics[id].value = work.global(global, ty);
    }
    (work.constants, work.checked)
}

struct Work<'a, 'w> {
    program: &'a Program,
    names: &'w Interner,
    types: &'w mut Types,
    members: &'w Members,
    suggester: &'w mut Suggester,
    out: &'w mut Diagnostics,
    constants: Constants,
    checked: Vec<CheckedBody<'a>>,
}

impl<'a> Work<'a, '_> {
    /// Works out one item. Everything that it needs is known, or has an error.
    fn item(&mut self, item: Item) {
        let program = self.program;
        match item {
            Item::Const(id) => {
                let global = &program.consts[id];
                let known = Global::new(program, global, &self.constants.lengths, self.types);
                let ty = known.ty;
                self.constants.consts[id] = known;
                self.constants.consts[id].value = self.global(global, ty);
            }
            Item::StaticType(id) => {
                let lengths = &self.constants.lengths;
                self.constants.statics[id] = Global::new(program, &program.statics[id], lengths, self.types);
            }
            Item::Adt(id) => adts::define(program, &self.constants.lengths, id, self.types),
            Item::Length(id) => {
                let expected = Expected { ty: TypeId::USIZE, because: Because::Always };
                let len = match self.value(&program.lengths[id], expected) {
                    Some(ConstValue::Int(len)) => u64::try_from(len).ok(),
                    _ => None,
                };
                self.constants.lengths[id] = len;
            }
        }
    }

    fn global(&mut self, global: &'a hir::Global, ty: TypeId) -> Option<ConstValue> {
        let because = Because::Declared(self.program.type_span(global.ty));
        self.value(&global.body, Expected { ty, because })
    }

    /// Checks a value and calculates it.
    fn value(&mut self, body: &'a Body, expected: Expected) -> Option<ConstValue> {
        if let Some(error) = not_constant(body) {
            self.out.push(error);
            return None;
        }
        let globals = Globals {
            program: self.program,
            names: self.names,
            types: self.types,
            signatures: None,
            members: self.members,
            constants: &self.constants,
        };
        let errors_before = self.out.error_count();
        let ((types, added), findings) = Checker::new(globals, &[], expected, body).body();
        findings.report(self.suggester, self.out);
        let types = types.translate(&self.types.absorb(added));
        if self.out.error_count() > errors_before {
            return None;
        }
        let mut evaluator = Evaluator {
            program: self.program,
            names: self.names,
            types: self.types,
            constants: &self.constants,
            body,
            known: &types,
            out: self.out,
            is_constant: true,
            cast: None,
        };
        let value = evaluator.value(body.root);
        // The part with the error may not have been needed for the value, but nobody knows what was meant.
        let value = value.filter(|_| evaluator.out.error_count() == errors_before);
        // Later stages rely on this: without an error, every value is known.
        if value.is_none() && !evaluator.out.has_errors() {
            evaluator.unknown_value(body.root);
        }
        self.checked.push((body, types));
        value
    }
}
