//! Prints MIR as a graph in the Graphviz language, for `--dump=mir-graph`.

use crust_source::{Id, Interner};
use crust_typeck::Types;

use crate::mir::*;
use crate::print::Printer;

/// Draws each function as a box, with its blocks and the jumps between them inside.
pub fn print_graph(program: &Program, types: &Types, names: &Interner) -> String {
    let printer = Printer { program, types, names };
    let mut out = String::from("digraph program {\n    node [shape=box, fontname=monospace];\n");
    for function in program.fns.iter() {
        let Some(body) = &function.body else { continue };
        let name = names.get(function.name.name);
        out += &format!("    subgraph \"cluster_{name}\" {{\n        label=\"{name}\";\n");
        for (id, block) in body.blocks.iter_enumerated() {
            let from = id.index();
            // `\l` ends a line and aligns it to the left.
            let lines: String = printer.lines(body, block).iter().map(|line| escape(line) + "\\l").collect();
            out += &format!("        \"{name}.bb{from}\" [label=\"bb{from}\\l{lines}\"];\n");
            let is_if = matches!(block.terminator.kind, TerminatorKind::If { .. });
            for (index, to) in block.terminator.kind.targets().enumerate() {
                let label = match (is_if, index) {
                    (true, 0) => " [label=yes]",
                    (true, _) => " [label=no]",
                    (false, _) => "",
                };
                out += &format!("        \"{name}.bb{from}\" -> \"{name}.bb{}\"{label};\n", to.index());
            }
        }
        out += "    }\n";
    }
    out + "}\n"
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"")
}
