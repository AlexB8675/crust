//! Prints MIR as text, for tests and `--dump=mir`.

use crust_source::{Id, Interner};
use crust_typeck::{FloatType, Type, TypeId, Types};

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
        self.types.name(id)
    }

    fn function(&self, function: &Function) -> String {
        let params = function.signature.params.iter().enumerate();
        let params: Vec<_> = params.map(|(index, ty)| format!("_{}: {}", index + 1, self.ty(*ty))).collect();
        let keyword = if function.is_extern { "extern fn" } else { "fn" };
        let (name, ret) = (self.names.get(function.name.name), self.ty(function.signature.ret));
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
            for line in self.lines(block) {
                out += &format!("        {line}\n");
            }
            out += "    }\n";
        }
        out
    }

    /// The statements of a block and its terminator, one line each.
    pub fn lines(&self, block: &Block) -> Vec<String> {
        let mut lines: Vec<_> = block.statements.iter().map(|statement| self.statement(statement)).collect();
        lines.push(self.terminator(&block.terminator.kind));
        lines
    }

    fn statement(&self, statement: &Statement) -> String {
        match &statement.kind {
            StatementKind::Assign { target, value } => {
                format!("_{} = {};", target.index(), self.rvalue(value))
            }
            StatementKind::Declare(slot) => format!("declare _{};", slot.index()),
            StatementKind::Read(slot) => format!("read _{};", slot.index()),
            StatementKind::Change(slot) => format!("change _{};", slot.index()),
        }
    }

    fn rvalue(&self, value: &Rvalue) -> String {
        let operand = |operand| self.operand(operand);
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
        }
    }

    fn operand(&self, operand: &Operand) -> String {
        match operand {
            Operand::Slot(slot) => format!("_{}", slot.index()),
            Operand::Int(value, ty) => format!("{value}_{}", self.ty(*ty)),
            Operand::Float(value, ty) if self.types.get(*ty) == Type::Float(FloatType::F32) => {
                format!("{:?}_f32", *value as f32)
            }
            Operand::Float(value, ty) => format!("{value:?}_{}", self.ty(*ty)),
            Operand::Bool(value) => value.to_string(),
            Operand::Unit => "()".into(),
        }
    }

    fn terminator(&self, kind: &TerminatorKind) -> String {
        match kind {
            TerminatorKind::Goto(next) => format!("goto -> bb{};", next.index()),
            TerminatorKind::If { cond, then, otherwise } => {
                format!("if {} -> bb{} else bb{};", self.operand(cond), then.index(), otherwise.index())
            }
            TerminatorKind::Call { callee, args, target, next } => {
                let args: Vec<_> = args.iter().map(|arg| self.operand(arg)).collect();
                let callee = self.names.get(self.program.fns[*callee].name.name);
                format!("_{} = {callee}({}) -> bb{};", target.index(), args.join(", "), next.index())
            }
            TerminatorKind::Assert { cond, expected, panic, next } => {
                let not = if *expected { "" } else { "!" };
                format!("assert {not}{}, \"{}\" -> bb{};", self.operand(cond), panic.message(), next.index())
            }
            TerminatorKind::Return => "return;".into(),
            TerminatorKind::Unreachable => "unreachable;".into(),
        }
    }
}
