//! Reads and writes memory, and calculates addresses.
//!
//! Values without content, like `()`, are `None` everywhere.

use crust_mir::{Operand, Place, Projection};
use crust_typeck::{Type, TypeId, Types};
use llvm_sys::LLVMOpcode;

use crate::function::FunctionGenerator;
use crate::llvm::{self, Session, Value};
use crate::value_type;

/// The size of a pointer and a `usize`.
const POINTER_BITS: u32 = 64;

/// The type that a value has in memory. It differs from `value_type` only for `bool`, which is a byte there.
pub fn memory_type(session: &Session, types: &Types, ty: TypeId) -> Option<llvm::Type> {
    match ty {
        TypeId::BOOL => Some(session.int_type(8)),
        _ => value_type(session, types, ty),
    }
}

/// How many bytes lie between the starts of two values of this type that follow each other.
fn size_of(types: &Types, ty: TypeId) -> u64 {
    match types.get(ty) {
        Type::Int(ty) => u64::from(ty.bits() / 8),
        Type::Float(ty) => u64::from(ty.bits() / 8),
        Type::Bool => 1,
        Type::Pointer { .. } => u64::from(POINTER_BITS / 8),
        Type::Unit | Type::Never => 0,
        ty => unreachable!("{ty:?} can't get here yet"),
    }
}

impl FunctionGenerator<'_, '_> {
    pub fn place_type(&self, place: Place) -> TypeId {
        self.body.place_type(place, self.module.input.types)
    }

    /// The address of a place, or `None` for a slot without content whose address nobody needs.
    pub fn address(&self, place: Place) -> Option<Value> {
        let (session, types) = (self.session, self.module.input.types);
        let start = (self.slots[place.slot], self.body.slots[place.slot].ty);
        let (address, _) = self.body.steps(place).iter().fold(start, |(address, ty), step| {
            let address = match step {
                Projection::Deref => address.map(|address| session.load(session.pointer_type(), address)),
            };
            (address, step.leads_to(ty, types))
        });
        address
    }

    pub fn load(&self, place: Place) -> Option<Value> {
        let ty = self.place_type(place);
        let value = memory_type(self.session, self.module.input.types, ty)?;
        let value = self.session.load(value, self.address(place)?);
        Some(match ty {
            TypeId::BOOL => self.session.cast(LLVMOpcode::LLVMTrunc, value, self.session.int_type(1)),
            _ => value,
        })
    }

    pub fn store(&self, place: Place, value: Option<Value>) {
        let Some(value) = value else { return };
        let ty = self.place_type(place);
        let (Some(memory), Some(address)) =
            (memory_type(self.session, self.module.input.types, ty), self.address(place))
        else {
            return;
        };
        let value = match ty {
            TypeId::BOOL => self.session.cast(LLVMOpcode::LLVMZExt, value, memory),
            _ => value,
        };
        self.session.store(value, address);
    }

    /// The size of what a pointer points to.
    fn pointed_size(&self, pointer: &Operand) -> u64 {
        match self.type_of(pointer) {
            Type::Pointer { to, .. } => size_of(self.module.input.types, to),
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
