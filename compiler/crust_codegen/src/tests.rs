use crust_diagnostics::Diagnostics;
use crust_mir::BuildOptions;
use crust_resolve::FnId;
use crust_source::{Id, Interner, SourceMap};
use crust_syntax::PrimitiveType;
use crust_typeck::Types;

use crate::Profile::{Debug, Release};
use crate::*;

const SUM: &str = include_str!("../../../tests/run/sum.crust");

struct Compiled {
    program: crust_mir::Program,
    functions: Vec<FnId>,
    types: Types,
    names: Interner,
    sources: SourceMap,
}

impl Compiled {
    fn input(&self) -> Input<'_> {
        Input {
            program: &self.program,
            functions: &self.functions,
            types: &self.types,
            names: &self.names,
            sources: &self.sources,
        }
    }
}

/// Runs every stage before this one. The program must have no errors.
fn compile(source: &str, profile: Profile) -> Compiled {
    let (mut sources, mut names, mut out) =
        (SourceMap::default(), Interner::default(), Diagnostics::default());
    let id = sources.add("test.crust".into(), source.into());
    let tokens = crust_syntax::lex(id, &sources, &mut names, &mut out);
    let expanded = crust_expand::expand(crust_syntax::parse(&tokens, &names, &mut out), &mut out);
    let resolutions = crust_resolve::resolve(&expanded.file, &names, &mut out);
    let hir = crust_hir::lower(&expanded, &resolutions, &names, &mut out);
    let mut typed = crust_typeck::check(&hir, &names, &mut out);
    let errors = out.into_sorted();
    assert!(errors.is_empty(), "{source}: {errors:?}");
    let mut program = crust_mir::build(&hir, &mut typed, BuildOptions { overflow_checks: profile == Debug });
    for index in 0..program.fns.len() {
        program.fns[FnId::from_index(index)].body.as_mut().into_iter().for_each(crust_mir::simplify);
    }
    assert_eq!(crust_mir::verify(&program, &typed.types), Ok(()));
    let functions = crust_mono::reachable(&program, program.main.unwrap());
    Compiled { program, functions, types: typed.types, names, sources }
}

fn options(profile: Profile) -> Options {
    Options { profile, cpu: DEFAULT_CPU.into() }
}

fn ir(source: &str, profile: Profile) -> String {
    emit_ir(&compile(source, profile).input(), &options(profile)).unwrap()
}

fn assert_contains(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "`{part}` is missing in:\n{text}");
    }
}

#[test]
fn uses_llvm_23() {
    assert_eq!(llvm_version().0, 23);
}

#[test]
fn release_folds_the_sample_loop() {
    assert_contains(&ir(SUM, Release), &["ret i32 42"]);
}

#[test]
fn debug_keeps_checks() {
    assert_contains(&ir(SUM, Debug), &["llvm.sadd.with.overflow.i32"]);
}

#[test]
fn endless_loops_survive() {
    for profile in [Debug, Release] {
        let ir = ir("fn main() { while true { } }", profile);
        assert!(!ir.contains("mustprogress") && !ir.contains("unreachable"), "{ir}");
        assert_contains(&ir, &["br label"]);
    }
}

#[test]
fn float_to_int_clamps() {
    let source = "extern \"C\" { fn get() -> f64; } fn main() -> i32 { get() as i32 }";
    assert_contains(&ir(source, Release), &["llvm.fptosi.sat.i32.f64"]);
}

#[test]
fn output_is_repeatable() {
    let object = |name: &str| {
        let path = std::env::temp_dir().join(format!("crust-{}-{name}.obj", std::process::id()));
        emit_object(&compile(SUM, Debug).input(), &options(Debug), &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        bytes
    };
    let first = object("first");
    assert!(first.len() > 100);
    assert!(first == object("second"), "the objects differ");
}

#[test]
fn an_object_that_cannot_be_written_is_an_error() {
    let path = std::env::temp_dir().join("crust-no-such-folder").join("a.obj");
    let result = emit_object(&compile(SUM, Debug).input(), &options(Debug), &path);
    assert!(matches!(result, Err(CodegenError::Io(_))));
}

#[test]
fn an_unknown_cpu_is_an_error() {
    let options = Options { profile: Release, cpu: "pentagon".into() };
    let error = emit_ir(&compile(SUM, Release).input(), &options).unwrap_err();
    assert_contains(&error.to_string(), &["pentagon", "x86-64-v3", "native"]);
    let options = Options { profile: Release, cpu: "native".into() };
    assert!(emit_ir(&compile(SUM, Release).input(), &options).is_ok());
}

#[test]
fn panics_say_where_and_stay_out_of_the_way() {
    let source = "fn main() -> i32 {\n    let zero = 0;\n    1 / zero\n}";
    let debug = ir(source, Debug);
    assert_contains(
        &debug,
        &["panic at test.crust:3:5: division by zero\\0A", "@crust.panic(", "@_write(", "@exit("],
    );
    for attribute in ["cold", "noinline", "noreturn"] {
        assert_contains(&debug, &[attribute]);
    }
    assert!(!ir("fn main() { }", Debug).contains("crust.panic"));
}

#[test]
fn own_functions_do_not_clash_with_c() {
    let own = ir("fn exit() -> i32 { 3 } fn main() -> i32 { 1 / exit() }", Debug);
    assert_contains(&own, &["define internal i32 @crust.exit()", "declare void @exit(i32)"]);
    // The program may declare the functions that a panic uses, even with other types.
    let source = "extern \"C\" { fn exit(code: i64); fn _write(a: bool) -> bool; }
        fn main() -> i32 { let zero = 0; _write(true); exit(5); 1 / zero }";
    for profile in [Debug, Release] {
        ir(source, profile);
    }
}

#[test]
fn bool_follows_the_c_rules() {
    let source = "extern \"C\" { fn flip(a: bool) -> bool; } fn main() -> i32 { flip(true) as i32 }";
    assert_contains(&ir(source, Release), &["declare zeroext i1 @flip(i1 zeroext)"]);
}

#[test]
fn unit_takes_no_space() {
    let source = "extern \"C\" { fn get() -> i32; }
        fn f(a: (), b: i32, c: ()) -> i32 { let d = a; d; c; b }
        fn main() -> i32 { let u = { }; f(u, get(), { f(u, 1, { }); }) }";
    assert_contains(&ir(source, Debug), &["define internal i32 @crust.f(i32"]);
    ir(source, Release);
}

#[test]
fn release_vectorizes() {
    let get = "extern \"C\" { fn get() -> i32; }";
    let one_sum = "fn main() -> i32 {
        let n = get(); let mut i = 0; let mut sum = 0;
        while i < n { sum ^= i * i; i += 1; }
        sum
    }";
    assert_contains(&ir(&format!("{get} {one_sum}"), Release), &["<8 x i32>"]);

    // No loop iteration can run beside another here, but the four steps inside one can.
    let four_steps = "fn main() -> i32 {
        let n = get(); let mut i = 0;
        let mut a = get(); let mut b = get(); let mut c = get(); let mut d = get();
        while i < n {
            a = (a ^ i) * 3 + 1; b = (b ^ i) * 5 + 2; c = (c ^ i) * 7 + 3; d = (d ^ i) * 9 + 4;
            i += 1;
        }
        a ^ b ^ c ^ d
    }";
    assert_contains(&ir(&format!("{get} {four_steps}"), Release), &["mul <4 x i32>"]);
}

/// LLVM's own checks run on the result, so this finds operators that generate wrong types.
#[test]
fn every_operator_works_on_every_type() {
    let mut source = String::new();
    let mut calls = String::new();
    for from in PrimitiveType::ALL {
        let name = from.name();
        source += &format!("extern \"C\" {{ fn get_{name}() -> {name}; fn put_{name}(value: {name}); }}\n");
        source += &format!("fn test_{name}(a: {name}, b: {name}, n: u8) {{\n");
        calls += &format!("test_{name}(get_{name}(), get_{name}(), get_u8());\n");
        let mut put = |value: &str| source += &format!("    put_{name}({value});\n");
        if *from == PrimitiveType::Bool {
            ["a & b", "a | b", "a ^ b", "!a", "a == b", "a != b", "a && b", "a || b"]
                .iter()
                .for_each(|value| put(value));
        } else {
            ["a + b", "a - b", "a * b", "a / b", "a % b"].iter().for_each(|value| put(value));
            source += "    put_bool(a < b); put_bool(a <= b); put_bool(a > b); put_bool(a >= b);\n";
            source += "    put_bool(a == b); put_bool(a != b);\n";
        }
        if from.is_integer() {
            source +=
                &format!("    put_{name}(a & b); put_{name}(a | b); put_{name}(a ^ b); put_{name}(!a);\n");
            source += &format!(
                "    put_{name}(a << n); put_{name}(a >> n); put_{name}(a << 7); put_{name}(a >> 7);\n"
            );
        }
        if from.is_float() || name.starts_with('i') {
            source += &format!("    put_{name}(-a);\n");
        }
        for to in PrimitiveType::ALL {
            let is_bool = |ty: &PrimitiveType| *ty == PrimitiveType::Bool;
            if from == to || (!is_bool(to) && !(is_bool(from) && to.is_float())) {
                source += &format!("    put_{0}(a as {0});\n", to.name());
            }
        }
        source += "}\n";
    }
    source += &format!("fn main() {{\n{calls}}}\n");
    ir(&source, Release);
    let ir = ir(&source, Debug);
    assert_contains(
        &ir,
        &["frem float", "ashr i64", "lshr i64", "sdiv i8", "udiv i8", "srem i16", "urem i16"],
    );
    assert_contains(
        &ir,
        &["fcmp une double", "icmp slt i32", "icmp ult i32", "fptrunc double", "uitofp i64"],
    );
    assert_contains(&ir, &["llvm.fptoui.sat.i8.f32", "zext i32", "sext i32", "fneg float"]);
}

#[test]
fn the_example_in_the_documentation_is_right() {
    let page = include_str!("../../../docs/compiler/codegen.md");
    let example = page.split_once("## Example").unwrap().1;
    let blocks: Vec<&str> = example.split("```").collect();
    let ir = ir(blocks[1].strip_prefix("crust\n").unwrap(), Debug);
    let start = ir.find("define internal i32 @crust.add").unwrap();
    let end = start + ir[start..].find("}\n").unwrap() + 2;
    assert_eq!(blocks[3].strip_prefix("llvm\n").unwrap(), &ir[start..end], "{ir}");
}
