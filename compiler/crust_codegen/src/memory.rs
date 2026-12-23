//! Reads and writes memory, and calculates addresses.

use crust_mir::{Operand, Place, Projection};
use crust_typeck::{Layout, Scalar, Type, ValueKind};
use llvm_sys::LLVMOpcode;

use crate::function::FunctionGenerator;
use crate::llvm::{self, Session, Value};

/// The size of a pointer and a `usize`.
const POINTER_BITS: u32 = 64;

/// A value that code works with. See [`ValueKind`].
#[derive(Clone, Copy)]
pub enum Loaded {
    Nothing,
    One(Value),
    Two(Value, Value),
    /// At this address.
    InMemory(Value),
}

/// The type of a simple value while code works with it.
pub fn scalar_type(session: &Session, kind: Scalar) -> llvm::Type {
    match kind {
        Scalar::Int(bits) => session.int_type(bits),
        Scalar::Float(bits) => session.float_type(bits),
        Scalar::Bool => session.int_type(1),
        Scalar::Pointer => session.pointer_type(),
    }
}

/// The type that a simple value has in memory. It differs only for `bool`, which is a byte there.
fn memory_type(session: &Session, kind: Scalar) -> llvm::Type {
    match kind {
        Scalar::Bool => session.int_type(8),
        _ => scalar_type(session, kind),
    }
}

/// Reserves memory for a value until the function returns.
pub fn allocate(session: &Session, layout: &Layout) -> Value {
    let ty = match layout.value {
        ValueKind::Scalar(kind) => memory_type(session, kind),
        // Even something without content needs an address.
        ValueKind::Nothing => session.int_type(8),
        ValueKind::Pair(..) | ValueKind::Memory => session.bytes_type(layout.size),
    };
    session.allocate(ty, layout.align)
}

impl FunctionGenerator<'_, '_> {
    pub fn place_layout(&self, place: Place) -> &Layout {
        self.layout(self.body.place_type(place, self.module.input.types))
    }

    /// The address of a place, or `None` for a slot without content whose address nobody needs.
    ///
    /// `is_used` says whether the code reads or writes there. If not, a pointer on the way may lead to memory
    /// that doesn't exist: `&p.x` is allowed for any `p`.
    pub fn address(&self, place: Place, is_used: bool) -> Option<Value> {
        let types = self.module.input.types;
        let (mut address, mut ty) = (self.slots[place.slot]?, self.body.slots[place.slot].ty);
        // How far the place is from `address`, and whether that surely leads to memory.
        let (mut offset, mut exists) = (0, true);
        for step in self.body.steps(place) {
            match step {
                Projection::Deref => {
                    let pointer = self.session.part(address, offset, true);
                    address = self.session.load(self.session.pointer_type(), pointer);
                    (offset, exists) = (0, is_used);
                }
                Projection::Field(index) => offset += self.layout(ty).variants[0][*index as usize],
            }
            ty = step.leads_to(ty, types);
        }
        Some(self.session.part(address, offset, exists))
    }

    pub fn load(&self, place: Place) -> Loaded {
        let kind = self.place_layout(place).value;
        if kind == ValueKind::Nothing {
            return Loaded::Nothing;
        }
        let address = self.address(place, true).expect("a slot with content has an address");
        match kind {
            ValueKind::Nothing => Loaded::Nothing,
            ValueKind::Scalar(kind) => Loaded::One(self.load_scalar(kind, address)),
            ValueKind::Pair(first, second, offset) => {
                let second_address = self.session.part(address, offset, true);
                Loaded::Two(self.load_scalar(first, address), self.load_scalar(second, second_address))
            }
            ValueKind::Memory => Loaded::InMemory(address),
        }
    }

    pub fn store(&self, place: Place, value: Loaded) {
        if let Loaded::Nothing = value {
            return;
        }
        let layout = self.place_layout(place);
        let address = self.address(place, true).expect("a slot with content has an address");
        match (layout.value, value) {
            (ValueKind::Scalar(kind), Loaded::One(value)) => self.store_scalar(kind, value, address),
            (ValueKind::Pair(first, second, offset), Loaded::Two(first_value, second_value)) => {
                self.store_scalar(first, first_value, address);
                self.store_scalar(second, second_value, self.session.part(address, offset, true));
            }
            // Pointers can lead to overlapping values. Where LLVM sees that these don't, it copies faster.
            (ValueKind::Memory, Loaded::InMemory(from)) => {
                self.session.copy_overlapping(from, address, layout.size, layout.align);
            }
            (kind, _) => unreachable!("the value doesn't fit {kind:?}"),
        }
    }

    fn load_scalar(&self, kind: Scalar, address: Value) -> Value {
        let value = self.session.load(memory_type(self.session, kind), address);
        match kind {
            Scalar::Bool => self.session.cast(LLVMOpcode::LLVMTrunc, value, self.session.int_type(1)),
            _ => value,
        }
    }

    fn store_scalar(&self, kind: Scalar, value: Value, address: Value) {
        let value = match kind {
            Scalar::Bool => self.session.cast(LLVMOpcode::LLVMZExt, value, self.session.int_type(8)),
            _ => value,
        };
        self.session.store(value, address);
    }

    /// The size of what a pointer points to.
    fn pointed_size(&self, pointer: &Operand) -> u64 {
        match self.type_of(pointer) {
            Type::Pointer { to, .. } => self.layout(to).size,
            ty => unreachable!("{ty:?} isn't a pointer"),
        }
    }

    /// Moves a pointer by a number of values. Leaving the array it points into is undefined.
    pub fn offset(&self, pointer: &Operand, by: &Operand) -> Value {
        match self.pointed_size(pointer) {
            0 => self.scalar(pointer),
            size => self.session.offset(self.scalar(pointer), size, self.scalar(by)),
        }
    }

    /// The first pointer minus the second, as a number of values.
    pub fn distance(&self, left: &Operand, right: &Operand) -> Value {
        let size = self.pointed_size(left);
        let int = self.session.int_type(POINTER_BITS);
        let constant = |value: u64| self.session.int(int, i128::from(value), false);
        if size == 0 {
            return constant(0);
        }
        let address = |operand| self.session.cast(LLVMOpcode::LLVMPtrToInt, self.scalar(operand), int);
        let bytes = self.session.binary(LLVMOpcode::LLVMSub, address(left), address(right));
        // Nothing says that the pointers belong to the same array, so the division may have a remainder.
        match size {
            1 => bytes,
            _ if size.is_power_of_two() => {
                self.session.binary(LLVMOpcode::LLVMAShr, bytes, constant(size.trailing_zeros().into()))
            }
            _ => self.session.binary(LLVMOpcode::LLVMSDiv, bytes, constant(size)),
        }
    }
}
