//! How functions get their arguments and return their results.
//!
//! A [`ValueKind::Memory`] argument is passed as a pointer to a copy, which belongs to the called function. For
//! such a result, the function gets a pointer to the memory where it goes, before all arguments.

use crust_mir::{Operand, Place, Region, Slot};
use crust_resolve::FnId;
use crust_typeck::{Layout, Layouts, Scalar, Signature, Types, ValueKind};

use crate::Input;
use crate::aliasing::Rule;
use crate::function::FunctionGenerator;
use crate::llvm::{self, AttributePlace, Session, Value};
use crate::memory::{Loaded, scalar_type};

/// A parameter of a compiled function.
enum Param<'a> {
    Value {
        kind: Scalar,
        /// Whether it surely has a value.
        has_value: bool,
        /// Whether it is or belongs to a pointer parameter, which the aliasing rule is about.
        is_pointer: bool,
    },
    /// A pointer to a copy of a value.
    Copy(&'a Layout),
    /// A pointer to the memory for the result.
    Result(&'a Layout),
}

fn params<'a>(signature: &Signature, types: &Types, layouts: &'a Layouts) -> Vec<Param<'a>> {
    let result = layouts.of(signature.ret);
    let mut params = Vec::with_capacity(signature.params.len() + 1);
    if result.value == ValueKind::Memory {
        params.push(Param::Result(result));
    }
    for ty in &signature.params {
        let (layout, is_pointer) = (layouts.of(*ty), layouts.pointer(*ty, types).is_some());
        match layout.value {
            ValueKind::Nothing => {}
            ValueKind::Scalar(kind) => params.push(Param::Value { kind, has_value: true, is_pointer }),
            ValueKind::Pair(first, second, _) => {
                // The other part has no value if the pointer is null.
                let has_value = |other| other != Scalar::NullablePointer;
                params.push(Param::Value { kind: first, has_value: has_value(second), is_pointer });
                params.push(Param::Value { kind: second, has_value: has_value(first), is_pointer });
            }
            ValueKind::Memory => params.push(Param::Copy(layout)),
        }
    }
    params
}

fn return_type(session: &Session, kind: ValueKind) -> llvm::Type {
    match kind {
        ValueKind::Nothing | ValueKind::Memory => session.void_type(),
        ValueKind::Scalar(kind) => scalar_type(session, kind),
        ValueKind::Pair(first, second, _) => {
            session.pair_type(scalar_type(session, first), scalar_type(session, second))
        }
    }
}

/// Declares a function of the program.
///
/// Functions written in Crust get the prefix `crust.`. No C function and no function of the runtime has a name
/// that starts with it. Only `main` is the C function `main` itself, which the system calls.
pub fn declare(session: &Session, input: &Input, id: FnId, rule: Rule) -> llvm::Function {
    let (function, is_main) = (&input.program.fns[id], id == input.main());
    let params = params(&function.signature, input.types, input.layouts);
    let types: Vec<_> = params
        .iter()
        .map(|param| match param {
            Param::Value { kind, .. } => scalar_type(session, *kind),
            Param::Copy(_) | Param::Result(_) => session.pointer_type(),
        })
        .collect();
    let result = input.layouts.of(function.signature.ret).value;
    // It returns the exit code.
    let ret = if is_main { session.int_type(32) } else { return_type(session, result) };
    let is_extern = function.is_extern;
    let declared = if is_extern {
        session.c_function(input.names.get(function.name.name), &types, ret)
    } else if is_main {
        let declared = session.new_function("main", &types, ret);
        session.add_common_attributes(declared);
        declared
    } else {
        let declared = session.new_function(&format!("crust.{}", function.path), &types, ret);
        session.make_internal(declared);
        declared
    };
    let promises = if is_extern { promises_to_c } else { promises };
    for (index, param) in params.iter().enumerate() {
        let place = AttributePlace::Param(index);
        match param {
            Param::Value { kind, has_value, is_pointer } => {
                let is_address = matches!(kind, Scalar::Pointer | Scalar::NullablePointer);
                if *is_pointer && is_address && rule == Rule::Attributes {
                    add_all(session, declared, place, &["noalias"]);
                }
                if *has_value {
                    add_all(session, declared, place, promises(*kind));
                }
            }
            Param::Copy(layout) => own_memory(session, declared, place, layout),
            Param::Result(layout) => {
                own_memory(session, declared, place, layout);
                session.add_type_attribute(declared, place, "sret", session.bytes_type(layout.size));
            }
        }
    }
    match result {
        ValueKind::Scalar(kind) => add_all(session, declared, AttributePlace::Return, promises(kind)),
        // This is a promise about both parts.
        ValueKind::Pair(first, second, _) if ![first, second].contains(&Scalar::NullablePointer) => {
            add_all(session, declared, AttributePlace::Return, &["noundef"]);
        }
        ValueKind::Pair(..) | ValueKind::Nothing | ValueKind::Memory => {}
    }
    declared
}

fn add_all(session: &Session, function: llvm::Function, place: AttributePlace, names: &[&str]) {
    names.iter().for_each(|name| session.add_attribute(function, place, name, 0));
}

/// What the language promises about a parameter or a result: it has a value, and a pointer isn't null. LLVM
/// isn't told that a pointer leads to memory, since it may dangle while nobody uses it, or that a `*const T`
/// leads to memory that doesn't change, since other pointers can change it.
fn promises(kind: Scalar) -> &'static [&'static str] {
    match kind {
        Scalar::Pointer => &["noundef", "nonnull"],
        Scalar::NullablePointer | Scalar::Int(_) | Scalar::Float(_) | Scalar::Bool => &["noundef"],
    }
}

/// C passes a `bool` as a whole byte that is 0 or 1. LLVM doesn't do that by itself.
fn promises_to_c(kind: Scalar) -> &'static [&'static str] {
    if kind == Scalar::Bool { &["zeroext"] } else { &[] }
}

/// Tells LLVM that a parameter points to memory that nothing else uses during the call.
fn own_memory(session: &Session, function: llvm::Function, place: AttributePlace, layout: &Layout) {
    add_all(session, function, place, &["noalias", "noundef", "writable"]);
    session.add_attribute(function, place, "align", layout.align);
    session.add_attribute(function, place, "dereferenceable", layout.size);
}

impl FunctionGenerator<'_, '_> {
    /// Puts what the caller has passed into the slots of the result and the parameters.
    pub fn receive(&mut self) {
        let mut indices = 0..;
        let mut next = || self.session.param(self.function, indices.next().expect("the range has no end"));
        for (slot, decl) in self.body.passed_slots() {
            match self.layout(decl.ty).value {
                ValueKind::Memory => self.slots[slot] = Some(next()),
                _ if slot == Slot::RETURN => {}
                ValueKind::Nothing => {}
                ValueKind::Scalar(_) => self.store(slot.into(), Loaded::One(next())),
                ValueKind::Pair(..) => {
                    let first = next();
                    self.store(slot.into(), Loaded::Two(first, next()));
                }
            }
        }
    }

    pub fn call(&self, callee: FnId, args: &[Operand], target: Place) {
        let result = self.place_layout(target).value;
        let (mut values, mut copies) = (Vec::with_capacity(args.len() + 1), Vec::new());
        if result == ValueKind::Memory {
            values.extend(self.address(target, true));
        }
        for arg in args {
            match self.operand(arg) {
                Loaded::Nothing => {}
                Loaded::One(value) => values.push(value),
                Loaded::Two(first, second) => values.extend([first, second]),
                // Nothing else uses this one, so it needs no copy.
                Loaded::InMemory(address, _) if self.body.passed_temporary(arg).is_some() => {
                    values.push(address)
                }
                Loaded::InMemory(address, region) => {
                    let copy = self.copy_argument(address, region, self.layout(self.operand_type(arg)));
                    copies.push(copy);
                    values.push(copy);
                }
            }
        }
        let value = self.session.call(self.module.function(callee), &values);
        self.tag_call(value, callee, args, target);
        for copy in copies {
            self.session.end_lifetime(copy);
        }
        match result {
            ValueKind::Nothing | ValueKind::Memory => {}
            ValueKind::Scalar(_) => self.store(target, Loaded::One(value)),
            ValueKind::Pair(..) => {
                let (first, second) = (self.session.extract(value, 0), self.session.extract(value, 1));
                self.store(target, Loaded::Two(first, second));
            }
        }
    }

    fn copy_argument(&self, from: Value, region: Region, layout: &Layout) -> Value {
        let ty = self.session.bytes_type(layout.size);
        let copy = self.session.allocate_at_start(self.start, ty, layout.align);
        self.session.start_lifetime(copy);
        self.tag_copy(self.session.copy(from, copy, layout.size, layout.align), region, Region::Local);
        copy
    }

    pub fn return_result(&self) {
        match self.load(Slot::RETURN.into()) {
            // Everything went well.
            Loaded::Nothing if self.is_main => {
                self.session.return_value(self.session.int(self.session.int_type(32), 0, true));
            }
            Loaded::Nothing | Loaded::InMemory(..) => self.session.return_nothing(),
            Loaded::One(value) => self.session.return_value(value),
            Loaded::Two(first, second) => self.session.return_value(self.session.pair(first, second)),
        }
    }
}
