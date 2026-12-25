//! Writes constants and global variables into the program.
//!
//! The compiler works out every byte of them. Only addresses are left to the linker.

use crust_mir::GlobalId;
use crust_source::Symbol;
use crust_typeck::{Address, ConstValue, Layout, Layouts, Scalar, Step, Tag, Type, TypeId, ValueKind};
use rustc_hash::FxHashMap;

use crate::Input;
use crate::llvm::{self, GlobalKind, Session, Value};
use crate::memory::memory_type;

/// The size of a pointer and a `usize` in bytes.
const POINTER: u64 = 8;

/// Where the constants and global variables of a program are in memory.
pub type Globals = FxHashMap<GlobalId, Value>;

/// Writes all globals that a program needs.
pub fn define(session: &Session, input: &Input) -> Globals {
    let mut globals = Globals::default();
    // They can contain the addresses of each other, so all of them are declared first.
    let mut contents = Vec::with_capacity(input.globals.len());
    for id in input.globals {
        let global = input.program.global(*id);
        let layout = input.layouts.of(global.ty);
        let content = Content::new(input, &global.value, global.ty);
        let kind = match id {
            GlobalId::Const(_) => GlobalKind::Constant,
            GlobalId::Static(_) if global.mutable => GlobalKind::Variable,
            GlobalId::Static(_) => GlobalKind::ReadOnly,
        };
        let name = format!("crust.{}", global.path);
        let mut ty = content.llvm_type(session, layout);
        // A byte that nobody uses, so that no variable stands right behind this one. If a pointer to it was equal to the
        // end of this one, LLVM would use that in its place, and lose changes.
        let has_gap = kind == GlobalKind::Variable;
        if has_gap {
            ty = session.packed_type(&[ty, session.bytes_type(1)]);
        }
        let address = session.new_global(&name, ty, layout.align, kind);
        globals.insert(*id, address);
        contents.push((address, layout, content, has_gap));
    }
    for (address, layout, content, has_gap) in contents {
        let mut value = content.value(session, input, layout, &globals);
        if has_gap {
            value = session.packed(&[value, session.zeros(1)]);
        }
        session.set_global(address, value);
    }
    globals
}

/// Text for C, which ends with a zero byte.
pub fn c_text(session: &Session, text: &str) -> Value {
    session.text(&format!("{text}\0"))
}

/// What is in the memory of a value.
struct Content {
    /// All of it, with zeros where addresses belong.
    bytes: Vec<u8>,
    /// Whether all bytes are zero.
    is_zero: bool,
    /// Where addresses belong. No two of these places overlap.
    pointers: Vec<(u64, Pointer)>,
}

#[derive(Clone, Copy)]
enum Pointer {
    /// This many bytes after the start of a global variable.
    Global(GlobalId, u64),
    Text(Symbol),
    /// With a zero byte at the end.
    CText(Symbol),
}

/// A piece of a [`Content`], all of whose bytes are known, or none.
enum Piece<'a> {
    Bytes(&'a [u8]),
    Pointer(Pointer),
}

/// Something left to do for a [`Content`].
enum Task<'a> {
    /// Writes a value with this type to a place.
    Write(&'a ConstValue, TypeId, u64),
    /// Repeats what is by now at the start of an array, until there are `len` values of `size` bytes. Its first
    /// value has the pointers from `first_pointer` on.
    Repeat { start: u64, size: u64, len: u64, first_pointer: usize },
}

impl Content {
    fn new(input: &Input, value: &ConstValue, ty: TypeId) -> Self {
        // Even something without content needs an address.
        let size = input.layouts.of(ty).size.max(1);
        let mut content = Self { bytes: vec![0; size as usize], is_zero: true, pointers: Vec::new() };
        // Values can be nested too deeply for a recursive function.
        let mut tasks = vec![Task::Write(value, ty, 0)];
        while let Some(task) = tasks.pop() {
            match task {
                Task::Write(value, ty, at) => content.write(input, value, ty, at, &mut tasks),
                Task::Repeat { start, size, len, first_pointer } => {
                    content.repeat(start, size, len, first_pointer);
                }
            }
        }
        content.pointers.sort_unstable_by_key(|(at, _)| *at);
        content
    }

    /// Writes a value, or leaves its parts for later.
    fn write<'a>(
        &mut self,
        input: &Input,
        value: &'a ConstValue,
        ty: TypeId,
        at: u64,
        tasks: &mut Vec<Task<'a>>,
    ) {
        let (types, layout) = (input.types, input.layouts.of(ty));
        if layout.value == ValueKind::Nothing {
            return;
        }
        match value {
            ConstValue::Int(value) => self.put(at, &value.to_le_bytes()[..layout.size as usize]),
            ConstValue::Float(value) if layout.size == 4 => self.put(at, &(*value as f32).to_le_bytes()),
            ConstValue::Float(value) => self.put(at, &value.to_le_bytes()),
            ConstValue::Bool(value) => self.put(at, &[u8::from(*value)]),
            ConstValue::Char(value) => self.put(at, &u32::from(*value).to_le_bytes()),
            ConstValue::Str(text) => {
                self.pointers.push((at, Pointer::Text(*text)));
                self.put(at + POINTER, &(input.names.get(*text).len() as u64).to_le_bytes());
            }
            ConstValue::CStr(text) => self.pointers.push((at, Pointer::CText(*text))),
            ConstValue::Unit => {}
            ConstValue::Address(address) => self.pointers.push((at, pointer(address, input.layouts))),
            ConstValue::Slice { start, len } => {
                match &**start {
                    ConstValue::Address(address) => {
                        self.pointers.push((at, pointer(address, input.layouts)));
                    }
                    ConstValue::CStr(text) => self.pointers.push((at, Pointer::CText(*text))),
                    ConstValue::Int(address) => self.put(at, &(*address as u64).to_le_bytes()),
                    start => unreachable!("a slice doesn't start at {start:?}"),
                }
                self.put(at + POINTER, &len.to_le_bytes());
            }
            ConstValue::Repeat { value, len } => {
                let Type::Array { of, .. } = types.get(ty) else {
                    unreachable!("only arrays repeat a value")
                };
                let (size, first_pointer) = (input.layouts.of(of).size, self.pointers.len());
                // The last task is the next one.
                tasks.push(Task::Repeat { start: at, size, len: *len, first_pointer });
                tasks.push(Task::Write(value, of, at));
            }
            ConstValue::Aggregate { variant, fields } => match types.get(ty) {
                Type::Array { of, .. } => {
                    let size = input.layouts.of(of).size;
                    let places = (0..).map(|index| at + index * size);
                    tasks.extend(fields.iter().zip(places).map(|(field, at)| Task::Write(field, of, at)));
                }
                Type::Tuple(parts) => {
                    let places = types.list(parts).iter().zip(&layout.variants[0]);
                    let fields = fields.iter().zip(places);
                    tasks.extend(fields.map(|(field, (ty, offset))| Task::Write(field, *ty, at + offset)));
                }
                Type::Adt(adt) => {
                    // The other kind of tag is a pointer in the content, or zeros.
                    if let Some(Tag::Number(bits)) = layout.tag {
                        self.put(at, &variant.to_le_bytes()[..bits as usize / 8]);
                    }
                    let known = &types.adt(adt).variants[*variant as usize].fields;
                    let places = known.iter().zip(&layout.variants[*variant as usize]);
                    let fields = fields.iter().zip(places);
                    tasks.extend(
                        fields.map(|(field, (known, offset))| Task::Write(field, known.ty, at + offset)),
                    );
                }
                ty => unreachable!("{ty:?} has no parts"),
            },
        }
    }

    fn put(&mut self, at: u64, bytes: &[u8]) {
        // Memory that nobody writes to costs nothing, even for a very large array.
        if bytes.iter().any(|byte| *byte != 0) {
            self.is_zero = false;
            self.bytes[at as usize..][..bytes.len()].copy_from_slice(bytes);
        }
    }

    fn repeat(&mut self, start: u64, size: u64, len: u64, first_pointer: usize) {
        let in_first = self.pointers[first_pointer..].to_vec();
        if !in_first.is_empty() {
            let copies = (1..len)
                .flat_map(|index| in_first.iter().map(move |&(at, pointer)| (at + index * size, pointer)));
            self.pointers.extend(copies);
        }
        let (start, size) = (start as usize, size as usize);
        let whole = &mut self.bytes[start..][..size * len as usize];
        if whole[..size].iter().any(|byte| *byte != 0) {
            let mut done = size;
            while done < whole.len() {
                let next = done.min(whole.len() - done);
                whole.copy_within(..next, done);
                done += next;
            }
        }
    }

    /// The simple value that is all of this, if it has no address in it.
    fn number(&self, layout: &Layout) -> Option<Scalar> {
        match layout.value {
            ValueKind::Scalar(kind) if kind.size() == layout.size && self.pointers.is_empty() => {
                matches!(kind, Scalar::Int(_) | Scalar::Float(_) | Scalar::Bool).then_some(kind)
            }
            _ => None,
        }
    }

    fn pieces(&self) -> Vec<Piece<'_>> {
        let mut pieces = Vec::with_capacity(2 * self.pointers.len() + 1);
        let mut start = 0;
        for &(at, pointer) in &self.pointers {
            if start < at {
                pieces.push(Piece::Bytes(&self.bytes[start as usize..at as usize]));
            }
            pieces.push(Piece::Pointer(pointer));
            start = at + POINTER;
        }
        if start < self.bytes.len() as u64 {
            pieces.push(Piece::Bytes(&self.bytes[start as usize..]));
        }
        pieces
    }

    /// The type of [`value`](Self::value).
    fn llvm_type(&self, session: &Session, layout: &Layout) -> llvm::Type {
        if let Some(kind) = self.number(layout) {
            return memory_type(session, kind);
        }
        let pieces = self.pieces();
        let types = pieces.iter().map(|piece| match piece {
            Piece::Bytes(bytes) => session.bytes_type(bytes.len() as u64),
            Piece::Pointer(_) => session.pointer_type(),
        });
        match &types.collect::<Vec<_>>()[..] {
            [only] => *only,
            types => session.packed_type(types),
        }
    }

    /// The LLVM constant with this content.
    fn value(&self, session: &Session, input: &Input, layout: &Layout, globals: &Globals) -> Value {
        if let Some(kind) = self.number(layout) {
            return self.number_value(session, kind);
        }
        let pieces = self.pieces();
        let values = pieces.iter().map(|piece| match piece {
            Piece::Bytes(bytes) if self.is_zero => session.zeros(bytes.len() as u64),
            Piece::Bytes(bytes) => session.bytes(bytes),
            Piece::Pointer(Pointer::Global(id, offset)) => session.part(globals[id], *offset, false),
            Piece::Pointer(Pointer::Text(text)) => session.text(input.names.get(*text)),
            Piece::Pointer(Pointer::CText(text)) => c_text(session, input.names.get(*text)),
        });
        match &values.collect::<Vec<_>>()[..] {
            [only] => *only,
            values => session.packed(values),
        }
    }

    fn number_value(&self, session: &Session, kind: Scalar) -> Value {
        let mut bits = [0; 8];
        bits[..self.bytes.len()].copy_from_slice(&self.bytes);
        let bits = u64::from_le_bytes(bits);
        let ty = memory_type(session, kind);
        match kind {
            Scalar::Float(32) => session.float(ty, f32::from_bits(bits as u32).into()),
            Scalar::Float(_) => session.float(ty, f64::from_bits(bits)),
            _ => session.int(ty, bits.into(), false),
        }
    }
}

fn pointer(address: &Address, layouts: &Layouts) -> Pointer {
    let step = |step: &Step| match *step {
        Step::Field(ty, field) => layouts.of(ty).variants[0][field as usize],
        Step::Values(ty, count) => layouts.of(ty).size.wrapping_mul(count),
    };
    // It can lead out of the variable, however far. Only using it would be a mistake.
    let offset = address.path.iter().map(step).fold(0, u64::wrapping_add);
    Pointer::Global(GlobalId::Static(address.of), offset)
}
