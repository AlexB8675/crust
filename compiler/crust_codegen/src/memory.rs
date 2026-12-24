//! Reads and writes memory, and calculates addresses.

use crust_mir::{Operand, Place, Projection, Region, Slot};
use crust_typeck::{Layout, Scalar, Tag, Type, ValueKind};
use llvm_sys::{LLVMIntPredicate, LLVMOpcode};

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
    /// At this address, in this memory.
    InMemory(Value, Region),
}

/// The type of a simple value while code works with it.
pub fn scalar_type(session: &Session, kind: Scalar) -> llvm::Type {
    match kind {
        Scalar::Int(bits) => session.int_type(bits),
        Scalar::Float(bits) => session.float_type(bits),
        Scalar::Bool => session.int_type(1),
        Scalar::Pointer | Scalar::NullablePointer => session.pointer_type(),
    }
}

/// The type that a simple value has in memory. It differs only for `bool`, which is a byte there.
pub fn memory_type(session: &Session, kind: Scalar) -> llvm::Type {
    match kind {
        Scalar::Bool => session.int_type(8),
        _ => scalar_type(session, kind),
    }
}

/// Reserves memory for a value until the function returns.
pub fn allocate(session: &Session, layout: &Layout) -> Value {
    let ty = match layout.value {
        // In `([u64; 0], u8)`, the only value is smaller than the whole.
        ValueKind::Scalar(kind) if kind.size() == layout.size => memory_type(session, kind),
        // Even something without content needs an address.
        ValueKind::Nothing => session.int_type(8),
        _ => session.bytes_type(layout.size),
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
        let mut region = Region::Local;
        for step in self.body.steps(place) {
            match step {
                Projection::Deref => {
                    let pointer = self.session.part(address, offset, true);
                    address = self.load_scalar(Scalar::Pointer, pointer, region);
                    region = region.behind(place.slot);
                    (offset, exists) = (0, is_used);
                }
                Projection::Field(index) => offset += self.layout(ty).variants[0][*index as usize],
                Projection::VariantField { variant, field } => {
                    offset += self.layout(ty).variants[*variant as usize][*field as usize];
                }
                Projection::Element(index) => {
                    offset += u64::from(*index) * self.layout(step.leads_to(ty, types)).size;
                }
                Projection::Index(slot) => {
                    let array = self.session.part(address, offset, exists);
                    let size = self.layout(step.leads_to(ty, types)).size;
                    address = self.session.offset(array, size, self.load_index(*slot), exists);
                    offset = 0;
                }
            }
            ty = step.leads_to(ty, types);
        }
        Some(self.session.part(address, offset, exists))
    }

    fn load_index(&self, slot: Slot) -> Value {
        let address = self.slots[slot].expect("a slot with a number has an address");
        self.load_scalar(Scalar::Int(POINTER_BITS), address, Region::Local)
    }

    pub fn load(&self, place: Place) -> Loaded {
        let kind = self.place_layout(place).value;
        if kind == ValueKind::Nothing {
            return Loaded::Nothing;
        }
        let address = self.address(place, true).expect("a slot with content has an address");
        let region = self.body.region(place);
        match kind {
            ValueKind::Nothing => Loaded::Nothing,
            ValueKind::Scalar(kind) => Loaded::One(self.load_scalar(kind, address, region)),
            ValueKind::Pair(first, second, offset) => {
                let second_address = self.session.part(address, offset, true);
                let first = self.load_scalar(first, address, region);
                Loaded::Two(first, self.load_scalar(second, second_address, region))
            }
            ValueKind::Memory => Loaded::InMemory(address, region),
        }
    }

    pub fn store(&self, place: Place, value: Loaded) {
        if let Loaded::Nothing = value {
            return;
        }
        let address = self.address(place, true).expect("a slot with content has an address");
        self.store_at(address, self.body.region(place), self.place_layout(place), value);
    }

    fn store_at(&self, address: Value, region: Region, layout: &Layout, value: Loaded) {
        match (layout.value, value) {
            (ValueKind::Scalar(kind), Loaded::One(value)) => self.store_scalar(kind, value, address, region),
            (ValueKind::Pair(first, second, offset), Loaded::Two(first_value, second_value)) => {
                let second_address = self.session.part(address, offset, true);
                self.store_scalar(first, first_value, address, region);
                self.store_scalar(second, second_value, second_address, region);
            }
            // Pointers can lead to overlapping values. Where LLVM sees that these don't, it copies faster.
            (ValueKind::Memory, Loaded::InMemory(from, from_region)) => {
                let copy = self.session.copy_overlapping(from, address, layout.size, layout.align);
                self.tag_copy(copy, from_region, region);
            }
            (kind, _) => unreachable!("the value doesn't fit {kind:?}"),
        }
    }

    /// The number of the variant that an enum is.
    pub fn variant_of(&self, place: Place) -> Value {
        let number = self.session.int_type(32);
        let Some(tag) = self.place_layout(place).tag else { return self.session.int(number, 0, false) };
        let address = self.address(place, true).expect("a tag is content");
        let region = self.body.region(place);
        match tag {
            Tag::Number(bits) => {
                let tag = self.load_scalar(Scalar::Int(bits), address, region);
                if bits == 32 { tag } else { self.session.cast(LLVMOpcode::LLVMZExt, tag, number) }
            }
            Tag::NullPointer { offset, empty } => {
                let pointer = self.session.part(address, offset, true);
                let pointer = self.load_scalar(Scalar::NullablePointer, pointer, region);
                // Only true for variant 1.
                let is_second = match empty {
                    0 => LLVMIntPredicate::LLVMIntNE,
                    _ => LLVMIntPredicate::LLVMIntEQ,
                };
                let is_second = self.session.compare_ints(is_second, pointer, self.session.null());
                self.session.cast(LLVMOpcode::LLVMZExt, is_second, number)
            }
        }
    }

    pub fn set_variant(&self, place: Place, variant: u32) {
        let Some(tag) = self.place_layout(place).tag else { return };
        let address = || self.address(place, true).expect("a tag is content");
        let region = self.body.region(place);
        match tag {
            Tag::Number(bits) => {
                let tag = self.session.int(self.session.int_type(bits), variant.into(), false);
                self.store_scalar(Scalar::Int(bits), tag, address(), region);
            }
            Tag::NullPointer { offset, empty } if empty == variant => {
                let pointer = self.session.part(address(), offset, true);
                self.store_scalar(Scalar::NullablePointer, self.session.null(), pointer, region);
            }
            // The pointer in the content says it.
            Tag::NullPointer { .. } => {}
        }
    }

    /// Stores the same value in every place of an array.
    pub fn fill(&self, array: Place, value: &Operand, len: u64) {
        let array_layout = self.place_layout(array);
        if array_layout.value == ValueKind::Nothing {
            return;
        }
        let address = self.address(array, true).expect("a slot with content has an address");
        let region = self.body.region(array);
        let loaded = self.operand(value);
        if let Some(byte) = self.repeated_byte(value, loaded) {
            self.tag(self.session.fill(address, byte, array_layout.size, array_layout.align), region);
            return;
        }
        let layout = self.layout(self.operand_type(value));
        let int = self.session.int_type(POINTER_BITS);
        let constant = |value: u64| self.session.int(int, value.into(), false);
        let counter = self.session.allocate_at_start(self.start, int, POINTER_BITS as u64 / 8);
        let [filled, fill] = ["filled", "fill"].map(|name| self.session.block_here(self.function, name));
        self.session.store(constant(0), counter);
        self.session.jump(fill);

        self.session.continue_in(fill);
        let index = self.session.load(int, counter);
        self.store_at(self.session.offset(address, layout.size, index, true), region, layout, loaded);
        let next = self.session.binary(LLVMOpcode::LLVMAdd, index, constant(1));
        self.session.store(next, counter);
        let is_done = self.session.compare_ints(LLVMIntPredicate::LLVMIntEQ, next, constant(len));
        self.session.branch(is_done, filled, fill);
        self.session.continue_in(filled);
    }

    /// The byte that a simple value consists of, if all of its bytes are surely the same.
    fn repeated_byte(&self, operand: &Operand, loaded: Loaded) -> Option<Value> {
        let byte = self.session.int_type(8);
        let ValueKind::Scalar(kind) = self.layout(self.operand_type(operand)).value else { return None };
        let bits = match *operand {
            Operand::Int(value, _) => value as u64,
            Operand::Char(value) => value.into(),
            Operand::Float(value, _) if kind == Scalar::Float(32) => (value as f32).to_bits().into(),
            Operand::Float(value, _) => value.to_bits(),
            _ => {
                let Loaded::One(value) = loaded else { return None };
                return match kind {
                    Scalar::Int(8) => Some(value),
                    Scalar::Bool => Some(self.session.cast(LLVMOpcode::LLVMZExt, value, byte)),
                    _ => None,
                };
            }
        };
        let bytes = &bits.to_le_bytes()[..kind.size() as usize];
        let is_same = bytes.iter().all(|byte| *byte == bytes[0]);
        is_same.then(|| self.session.int(byte, bytes[0].into(), false))
    }

    fn load_scalar(&self, kind: Scalar, address: Value, region: Region) -> Value {
        let value = self.session.load(memory_type(self.session, kind), address);
        self.tag(value, region);
        match kind {
            Scalar::Bool => self.session.cast(LLVMOpcode::LLVMTrunc, value, self.session.int_type(1)),
            _ => value,
        }
    }

    fn store_scalar(&self, kind: Scalar, value: Value, address: Value, region: Region) {
        let value = match kind {
            Scalar::Bool => self.session.cast(LLVMOpcode::LLVMZExt, value, self.session.int_type(8)),
            _ => value,
        };
        self.tag(self.session.store(value, address), region);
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
            size => self.session.offset(self.scalar(pointer), size, self.scalar(by), true),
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
