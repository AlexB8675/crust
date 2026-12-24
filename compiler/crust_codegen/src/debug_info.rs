//! Tells debuggers where the steps of a program are in the source, and what its variables are.
//!
//! See the section about debugging in `docs/compiler/codegen.md`.

use crust_hir::AdtKind;
use crust_mir::{Body, Function, GlobalId, ScopeId, Slot, SlotDecl};
use crust_resolve::FnId;
use crust_source::{FileId, Id, IdVec, Span};
use crust_typeck::{FloatType, Tag, Type, TypeId, ValueKind};
use rustc_hash::FxHashMap;

use crate::llvm::{self, Encoding, Info, InfoBuilder, Session, Value, VariableKind};
use crate::type_names::{field_name, is_plain, part_name, tag_name, type_name, variant_name};
use crate::{Input, Profile};

/// How deep scopes are nested. Every `let` opens one, and LLVM goes through all that are around an instruction. Deeper
/// ones count as a part of the last, so debuggers show their variables a little early.
const MAX_DEPTH: usize = 500;

/// What debuggers are told about a program.
pub struct DebugInfo<'a> {
    input: &'a Input<'a>,
    session: &'a Session,
    builder: InfoBuilder<'a>,
    profile: Profile,
    files: FxHashMap<FileId, Info>,
    types: FxHashMap<TypeId, Info>,
    /// The types whose fields still have to be described, with what stands for them until then.
    open: Vec<(TypeId, Info)>,
}

/// What a function needs while its body is generated.
pub struct FunctionInfo {
    /// For each scope of the MIR.
    scopes: IdVec<ScopeId, Info>,
}

impl<'a> DebugInfo<'a> {
    pub fn new(session: &'a Session, input: &'a Input<'a>, profile: Profile) -> Self {
        let main = input.program.fns[input.main()].span.file;
        // Visual Studio looks for the first two words. Without them, it takes the program for one of Microsoft's compiler
        // and reads parameters in another way.
        let compiler = concat!("clang LLVM (crust ", env!("CARGO_PKG_VERSION"), ")");
        let path = path(input, main);
        let builder = InfoBuilder::new(session, &path, compiler, profile == Profile::Release);
        let (files, types) = (FxHashMap::default(), FxHashMap::default());
        Self { input, session, builder, profile, files, types, open: Vec::new() }
    }

    /// Completes the description of the program.
    pub fn finish(mut self) {
        while let Some((ty, placeholder)) = self.open.pop() {
            let info = self.composite(ty);
            self.types.insert(ty, info);
            self.builder.replace(placeholder, info);
        }
        self.builder.finish();
    }

    fn file(&mut self, file: FileId) -> Info {
        *self.files.entry(file).or_insert_with(|| self.builder.file(&path(self.input, file)))
    }

    /// The file and the line where something starts.
    fn place(&mut self, span: Span) -> (Info, u32) {
        (self.file(span.file), self.input.sources.line(span.file, span.start))
    }

    /// The name of a function or a global variable. It says nothing about the program, since everything else is in a
    /// library, whose name it has.
    fn item_name(&self, path: &'a str) -> &'a str {
        let main = &self.input.program.fns[self.input.main()].path;
        let program = main.split_once("::").map(|(program, _)| program);
        let inside = program.and_then(|program| path.strip_prefix(program)?.strip_prefix("::"));
        inside.unwrap_or(path)
    }

    pub fn global(&mut self, id: GlobalId, address: Value) {
        let global = self.input.program.global(id);
        let (place, ty) = (self.place(global.name.span), self.ty(global.ty));
        self.builder.global(address, self.item_name(&global.path), place, ty);
    }

    /// Describes a function and its scopes.
    pub fn function(&mut self, id: FnId, declared: llvm::Function, body: &Body) -> FunctionInfo {
        let Function { path, name, signature, .. } = &self.input.program.fns[id];
        let result = (signature.ret != TypeId::UNIT).then(|| self.ty(signature.ret));
        let params = signature.params.iter().map(|ty| Some(self.ty(*ty)));
        let types: Vec<_> = std::iter::once(result).chain(params).collect();
        let (place, is_optimized) = (self.place(name.span), self.profile == Profile::Release);
        let whole = self.builder.function(declared, self.item_name(path), place, &types, is_optimized);
        let mut scopes = IdVec::<ScopeId, (Info, usize)>::new();
        for scope in body.scopes.iter() {
            let (file, line) = self.place(scope.span);
            scopes.push(match scope.parent.map(|parent| scopes[parent]) {
                None => (whole, 0),
                Some((parent, depth)) if depth < MAX_DEPTH => {
                    (self.builder.scope(parent, file, line), depth + 1)
                }
                Some(last) => last,
            });
        }
        FunctionInfo { scopes: scopes.into_iter().map(|(scope, _)| scope).collect() }
    }

    /// Everything that is generated from here on belongs to this place in the source.
    pub fn start_step(&self, function: &FunctionInfo, span: Span, scope: ScopeId) {
        let line = self.input.sources.line(span.file, span.start);
        self.session.set_position(Some(self.builder.position(line, function.scopes[scope])));
    }

    /// Describes a variable whose memory is at this address. This has to be in the first block of the function.
    pub fn variable(
        &mut self,
        function: &FunctionInfo,
        (slot, decl): (Slot, &SlotDecl),
        param_count: u32,
        address: Value,
    ) {
        let Some(name) = decl.name else { return };
        let is_param = slot.index() <= param_count as usize;
        // The program never gets to this one.
        if !is_param && decl.scope == ScopeId::FUNCTION {
            return;
        }
        let kind = if is_param { VariableKind::Parameter(slot.index() as u32) } else { VariableKind::Local };
        let ty = self.ty(decl.ty);
        let (file, line) = self.place(name.span);
        let mut at = (address, false);
        let is_copy = is_param && self.input.layouts.of(decl.ty).value == ValueKind::Memory;
        if is_copy && self.profile == Profile::Debug {
            // The address is only in a register, which something else needs later. So it gets a place in memory.
            let pointer = self.session.allocate(self.session.pointer_type(), 8);
            self.session.store(address, pointer);
            at = (pointer, true);
        }
        let name = self.input.names.get(name.name);
        self.builder.variable(kind, name, (function.scopes[decl.scope], file, line), ty, at);
    }

    fn ty(&mut self, id: TypeId) -> Info {
        if let Some(known) = self.types.get(&id) {
            return *known;
        }
        let (types, layout) = (self.input.types, self.input.layouts.of(id));
        let number = |encoding| self.builder.number_type(&type_name(self.input, id), layout.size, encoding);
        let info = match types.get(id) {
            Type::Int(ty) if ty.signed() => number(Encoding::Signed),
            Type::Int(_) => number(Encoding::Unsigned),
            Type::Float(FloatType::F32 | FloatType::F64) => number(Encoding::Float),
            Type::Bool => number(Encoding::Bool),
            Type::Char => number(Encoding::Character),
            Type::Pointer { to, mutable } => {
                let to = self.ty(to);
                self.builder.pointer_type(if mutable { to } else { self.builder.const_type(to) })
            }
            Type::Array { of, len } => {
                let of = self.ty(of);
                self.builder.array_type(of, len, layout.size)
            }
            Type::Adt(adt) if types.adt(adt).kind == AdtKind::Enum && is_plain(types.adt(adt)) => {
                let names: Vec<_> = self.variant_names(adt);
                self.builder.enum_type(&type_name(self.input, id), layout.size, &names)
            }
            _ => {
                let placeholder = self.builder.placeholder(&type_name(self.input, id));
                self.open.push((id, placeholder));
                placeholder
            }
        };
        self.types.insert(id, info);
        info
    }

    fn variant_names(&self, adt: crust_resolve::AdtId) -> Vec<&'a str> {
        let variants = &self.input.types.adt(adt).variants;
        variants.iter().map(|variant| self.input.names.get(variant.name.name)).collect()
    }

    /// Describes a type with fields.
    fn composite(&mut self, id: TypeId) -> Info {
        let (input, layout) = (self.input, self.input.layouts.of(id));
        let types = input.types;
        let name = type_name(input, id);
        let fields: Vec<Info> = match types.get(id) {
            Type::Str | Type::Slice { .. } => {
                let ValueKind::Pair(_, _, offset) = layout.value else { unreachable!("it has two parts") };
                let parts = [("data", types.pointer_in(id), 0), ("len", TypeId::USIZE, offset)];
                parts.map(|(name, ty, offset)| self.field(name, ty, offset)).into()
            }
            Type::Tuple(parts) => {
                let parts = types.list(parts).iter().zip(&layout.variants[0]).enumerate();
                parts.map(|(index, (ty, offset))| self.field(&part_name(index), *ty, *offset)).collect()
            }
            Type::Adt(adt) if types.adt(adt).kind == AdtKind::Struct => self.variant_fields(id, adt, 0),
            Type::Adt(adt) => {
                let mut fields = Vec::new();
                if let Some(Tag::Number(bits)) = layout.tag {
                    let size = u64::from(bits / 8);
                    let ty = self.builder.enum_type(&format!("{name}.tag"), size, &self.variant_names(adt));
                    fields.push(self.builder.field(&tag_name(input, types.adt(adt)), ty, size, 0));
                }
                for (index, variant) in types.adt(adt).variants.iter().enumerate() {
                    if !variant.fields.is_empty() {
                        let own = &variant_name(input, variant);
                        let inside = self.variant_fields(id, adt, index);
                        let (name, unique) = (format!("{name}::{own}"), format!("{}.{index}", id.index()));
                        let ty = self.builder.struct_type(&name, &unique, layout.size, &inside);
                        fields.push(self.builder.field(own, ty, layout.size, 0));
                    }
                }
                fields
            }
            // They have no content.
            _ => Vec::new(),
        };
        self.builder.struct_type(&name, &id.index().to_string(), layout.size, &fields)
    }

    /// The fields of one variant, or of a struct.
    fn variant_fields(&mut self, ty: TypeId, adt: crust_resolve::AdtId, variant: usize) -> Vec<Info> {
        let (input, offsets) = (self.input, &self.input.layouts.of(ty).variants[variant]);
        let variant = &input.types.adt(adt).variants[variant];
        let fields = variant.fields.iter().zip(offsets).enumerate();
        let field = |(index, (field, offset)): (usize, (&crust_typeck::Field, &u64))| {
            self.field(&field_name(input, variant, index), field.ty, *offset)
        };
        fields.map(field).collect()
    }

    fn field(&mut self, name: &str, ty: TypeId, offset: u64) -> Info {
        let info = self.ty(ty);
        self.builder.field(name, info, self.input.layouts.of(ty).size, offset)
    }
}

/// The whole path of a source file, as Windows writes it.
fn path(input: &Input, file: FileId) -> String {
    let path = input.sources.real_path(file);
    std::path::absolute(path).unwrap_or(path.into()).display().to_string()
}
