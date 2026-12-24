//! Prints MIR as text, for tests and `--dump=mir`.

use crust_source::{Id, Interner};
use crust_typeck::{Type, TypeId, Types};

use crate::mir::*;

/// Prints every function, separated by empty lines.
pub fn print_mir(program: &Program, types: &Types, names: &Interner) -> String {
    let printer = Printer { program, types, names };
    program.fns.iter().map(|function| printer.function(function)).collect::<Vec<_>>().join("\n")
}

/// Turns the parts of a program into text. The graph printer uses it too.
pub(crate) struct Printer<'a> {
    pub program: &'a Program,
    pub types: &'a Types,
    pub names: &'a Interner,
}

impl Printer<'_> {
    fn ty(&self, id: TypeId) -> String {
        self.types.name(id, self.names)
    }

    fn function(&self, function: &Function) -> String {
        let params = function.signature.params.iter().enumerate();
        let params: Vec<_> = params.map(|(index, ty)| format!("_{}: {}", index + 1, self.ty(*ty))).collect();
        let keyword = if function.is_extern { "extern fn" } else { "fn" };
        let (name, ret) = (function.full_name(self.names), self.ty(function.signature.ret));
        let head = format!("{keyword} {name}({}) -> {ret}", params.join(", "));
        match &function.body {
            Some(body) => format!("{head} {{\n{}{}}}\n", self.slots(body), self.blocks(body)),
            None => format!("{head};\n"),
        }
    }

    fn slots(&self, body: &Body) -> String {
        let declare = |(slot, decl): (Slot, &SlotDecl)| {
            let keyword = if decl.mutable { "let mut" } else { "let" };
            let note = match decl.name {
                Some(name) => self.names.get(name.name),
                None if slot == Slot::RETURN => "return value",
                None => "",
            };
            (format!("{keyword} _{}: {};", slot.index(), self.ty(decl.ty)), note)
        };
        let lines: Vec<_> = body.slots.iter_enumerated().map(declare).collect();
        let width =
            lines.iter().filter(|(_, note)| !note.is_empty()).map(|(line, _)| line.len()).max().unwrap_or(0);
        let line = |(line, note): (String, &str)| match note {
            "" => format!("    {line}\n"),
            note => format!("    {line:width$}  // {note}\n"),
        };
        lines.into_iter().map(line).collect()
    }

    fn blocks(&self, body: &Body) -> String {
        let mut out = String::new();
        for (id, block) in body.blocks.iter_enumerated() {
            out += &format!("\n    bb{}: {{\n", id.index());
            for line in self.lines(body, block) {
                out += &format!("        {line}\n");
            }
            out += "    }\n";
        }
        out
    }

    /// The statements of a block and its terminator, one line each.
    pub fn lines(&self, body: &Body, block: &Block) -> Vec<String> {
        let statements = block.statements.iter();
        let mut lines: Vec<_> = statements.map(|statement| self.statement(body, statement)).collect();
        lines.push(self.terminator(body, &block.terminator.kind));
        lines
    }

    fn place(&self, body: &Body, place: Place) -> String {
        let mut ty = body.slots[place.slot].ty;
        body.steps(place).iter().fold(format!("_{}", place.slot.index()), |text, step| {
            let from = ty;
            ty = step.leads_to(from, self.types);
            match step {
                Projection::Deref => format!("(*{text})"),
                Projection::Field(index) => format!("{text}.{index}"),
                Projection::VariantField { variant, field } => {
                    format!("({text} as {}).{field}", self.variant(from, *variant))
                }
                Projection::Element(index) => format!("{text}[{index}]"),
                Projection::Index(slot) => format!("{text}[_{}]", slot.index()),
            }
        })
    }

    fn variant(&self, ty: TypeId, variant: u32) -> &str {
        match self.types.get(ty) {
            Type::Adt(adt) => self.names.get(self.types.adt(adt).variants[variant as usize].name.name),
            ty => unreachable!("{ty:?} has no variants"),
        }
    }

    fn statement(&self, body: &Body, statement: &Statement) -> String {
        match &statement.kind {
            StatementKind::Assign { target, value } => {
                format!("{} = {};", self.place(body, *target), self.rvalue(body, value))
            }
            StatementKind::SetVariant { target, variant } => {
                let name = self.variant(body.place_type(*target, self.types), *variant);
                format!("variant({}) = {name};", self.place(body, *target))
            }
            StatementKind::Declare(slot) => format!("declare _{};", slot.index()),
            StatementKind::Read(slot) => format!("read _{};", slot.index()),
            StatementKind::Change(slot) => format!("change _{};", slot.index()),
        }
    }

    fn rvalue(&self, body: &Body, value: &Rvalue) -> String {
        let operand = |operand| self.operand(body, operand);
        match value {
            Rvalue::Use(value) => operand(value),
            Rvalue::Unary(op, value) => format!("{}{}", op.symbol(), operand(value)),
            Rvalue::Binary(op, left, right) => {
                format!("{} {} {}", operand(left), op.symbol(), operand(right))
            }
            Rvalue::Overflows(op, left, right) => {
                format!("overflows({} {} {})", operand(left), op.symbol(), operand(right))
            }
            Rvalue::Cast(value, ty) => format!("{} as {}", operand(value), self.ty(*ty)),
            Rvalue::AddressOf(place) => format!("&{}", self.place(body, *place)),
            Rvalue::VariantOf(place) => format!("variant({})", self.place(body, *place)),
            Rvalue::Offset { pointer, by } => format!("offset({}, {})", operand(pointer), operand(by)),
            Rvalue::Distance(left, right) => format!("distance({}, {})", operand(left), operand(right)),
            Rvalue::Slice { pointer, len } => format!("slice({}, {})", operand(pointer), operand(len)),
            Rvalue::Len(slice) => format!("len({})", operand(slice)),
            Rvalue::Pointer(slice) => format!("pointer({})", operand(slice)),
            Rvalue::Repeat(value, len) => format!("[{}; {len}]", operand(value)),
            Rvalue::TextEqual(left, right) => format!("text_equal({}, {})", operand(left), operand(right)),
            Rvalue::IsCharStart { text, at } => format!("is_char_start({}, {})", operand(text), operand(at)),
        }
    }

    fn operand(&self, body: &Body, operand: &Operand) -> String {
        match operand {
            Operand::Copy(place) => self.place(body, *place),
            Operand::Int(value, ty) => format!("{value}_{}", self.ty(*ty)),
            Operand::Float(value, ty) if *ty == TypeId::F32 => {
                format!("{:?}_f32", *value as f32)
            }
            Operand::Float(value, ty) => format!("{value:?}_{}", self.ty(*ty)),
            Operand::Bool(value) => value.to_string(),
            Operand::Char(value) => format!("{value:?}"),
            Operand::Str(text) => format!("{:?}", self.names.get(*text)),
            Operand::CStr(text, _) => format!("c{:?}", self.names.get(*text)),
            Operand::Unit => "()".into(),
        }
    }

    fn terminator(&self, body: &Body, kind: &TerminatorKind) -> String {
        let operand = |operand: &Operand| self.operand(body, operand);
        match kind {
            TerminatorKind::Goto(next) => format!("goto -> bb{};", next.index()),
            TerminatorKind::If { cond, then, otherwise } => {
                format!("if {} -> bb{} else bb{};", operand(cond), then.index(), otherwise.index())
            }
            TerminatorKind::Switch { value, cases, otherwise } => {
                let is_char = body.type_of(value, self.types) == TypeId::CHAR;
                let number = |value: i128| match u32::try_from(value).ok().and_then(char::from_u32) {
                    Some(value) if is_char => format!("{value:?}"),
                    _ => value.to_string(),
                };
                let mut text = format!("switch {} {{ ", operand(value));
                // Neighbours that lead to the same block are written as a range.
                for run in cases.chunk_by(|a, b| a.0 + 1 == b.0 && a.1 == b.1) {
                    let (first, last) = (run[0], run[run.len() - 1]);
                    text += &number(first.0);
                    if run.len() > 1 {
                        text += &format!("..={}", number(last.0));
                    }
                    text += &format!(" -> bb{}, ", first.1.index());
                }
                format!("{text}else bb{} }};", otherwise.index())
            }
            TerminatorKind::Call { callee, args, target, next } => {
                let args: Vec<_> = args.iter().map(operand).collect();
                let callee = self.program.fns[*callee].full_name(self.names);
                let target = self.place(body, *target);
                format!("{target} = {callee}({}) -> bb{};", args.join(", "), next.index())
            }
            TerminatorKind::Assert { cond, expected, panic, next } => {
                let not = if *expected { "" } else { "!" };
                let message = match panic.message() {
                    PanicMessage::Text(text) => text.into(),
                    PanicMessage::Numbers([start, middle, end], [first, second]) => {
                        format!("{start}{}{middle}{}{end}", operand(&first), operand(&second))
                    }
                };
                format!("assert {not}{}, \"{message}\" -> bb{};", operand(cond), next.index())
            }
            TerminatorKind::Panic(text) => format!("panic {:?};", self.names.get(*text)),
            TerminatorKind::Return => "return;".into(),
            TerminatorKind::Unreachable => "unreachable;".into(),
        }
    }
}
