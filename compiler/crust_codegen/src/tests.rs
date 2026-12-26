use crust_diagnostics::Diagnostics;
use crust_mir::BuildOptions;
use crust_mono::Reachable;
use crust_source::{Interner, SourceMap};
use crust_syntax::PrimitiveType;
use crust_typeck::{Layouts, Types};

use crate::Profile::{Debug, Dev, Release};
use crate::*;

mod debug_info;
mod merging;
mod restrict;

const SUM: &str = include_str!("../../../tests/run/sum.crust");

struct Compiled {
    program: crust_mir::Program,
    reachable: Reachable,
    types: Types,
    layouts: Layouts,
    names: Interner,
    sources: SourceMap,
}

impl Compiled {
    fn input(&self) -> Input<'_> {
        Input {
            program: &self.program,
            functions: &self.reachable.functions,
            globals: &self.reachable.globals,
            types: &self.types,
            layouts: &self.layouts,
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
    let files = crust_source::IdVec::from_iter([Some(crust_syntax::parse(&tokens, &names, &mut out))]);
    let tree = crust_resolve::ModuleTree::single_file(id);
    let resolutions = crust_resolve::resolve(&tree, &files, &names, &mut out);
    let hir = crust_hir::lower(&tree, &files, &resolutions, &names, &mut out);
    let typed = crust_typeck::check(&hir, &names, &mut out);
    let errors = out.into_sorted();
    assert!(errors.is_empty(), "{source}: {errors:?}");
    let mut program = crust_mir::build(&hir, &typed, &names, BuildOptions { checks: profile.has_checks() });
    crust_mir::simplify(&mut program);
    assert_eq!(crust_mir::verify(&program, &typed.types), Ok(()));
    let reachable = crust_mono::reachable(&program, program.main.unwrap());
    Compiled { program, reachable, types: typed.types, layouts: typed.layouts, names, sources }
}

fn options(profile: Profile) -> Options {
    Options { profile, cpu: DEFAULT_CPU.into(), ignore_restrict: false, debug_info: false }
}

fn ir(source: &str, profile: Profile) -> String {
    emit_ir(&compile(source, profile).input(), &options(profile)).unwrap()
}

/// The IR of a program before LLVM optimizes it.
fn before_llvm(compiled: &Compiled, options: &Options) -> String {
    let session = Session::new(options).unwrap();
    write_program(&session, &compiled.input(), options);
    session.verify().unwrap();
    session.ir()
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
    let object = |name: &str, source: &str, profile: Profile| {
        let path = std::env::temp_dir().join(format!("crust-{}-{name}.obj", std::process::id()));
        emit_object(&compile(source, profile).input(), &options(profile), &path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        bytes
    };
    let copies = include_str!("../../../tests/run/copies.crust");
    for (source, profile) in [(SUM, Debug), (copies, Release)] {
        let first = object("first", source, profile);
        assert!(first.len() > 100);
        assert!(first == object("second", source, profile), "the objects differ");
    }
}

#[test]
fn an_object_that_cannot_be_written_is_an_error() {
    let path = std::env::temp_dir().join("crust-no-such-folder").join("a.obj");
    let result = emit_object(&compile(SUM, Debug).input(), &options(Debug), &path);
    assert!(matches!(result, Err(CodegenError::Io(_))));
}

#[test]
fn an_unknown_cpu_is_an_error() {
    let given = Options { cpu: "pentagon".into(), ..options(Release) };
    let error = emit_ir(&compile(SUM, Release).input(), &given).unwrap_err();
    assert_contains(&error.to_string(), &["pentagon", "x86-64-v3", "native"]);
    let given = Options { cpu: "native".into(), ..options(Release) };
    assert!(emit_ir(&compile(SUM, Release).input(), &given).is_ok());
}

#[test]
fn panics_say_where_and_stay_out_of_the_way() {
    let source = "fn main() -> i32 {\n    let zero = 0;\n    1 / zero\n}";
    let debug = ir(source, Debug);
    assert_contains(
        &debug,
        &["panic at test.crust:3:5: division by zero\\0A", "@crust_rt.panic(", "@_write(", "@exit("],
    );
    for attribute in ["cold", "noinline", "noreturn"] {
        assert_contains(&debug, &[attribute]);
    }
    assert!(!ir("fn main() { }", Debug).contains("crust_rt.panic"));
}

#[test]
fn own_functions_do_not_clash_with_c() {
    let own = ir("fn exit() -> i32 { 3 } fn main() -> i32 { 1 / exit() }", Debug);
    assert_contains(&own, &["define internal noundef i32 @crust.exit()", "declare void @exit(i32)"]);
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
    assert_contains(&ir(source, Debug), &["define internal noundef i32 @crust.f(i32"]);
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

#[test]
fn counters_never_overflow() {
    let source = "fn g(n: i32) { }
        fn signed(n: i32) { for i in 0..n { g(i + 1); } }
        fn unsigned(n: u8) { for i in 0..=n { g(i as i32); } }
        fn main() { signed(3); unsigned(3); let mut i = 0; while i < 5 { i += 1; } }";
    for profile in [Debug, Release] {
        let text = before_llvm(&compile(source, profile), &options(profile));
        assert_contains(&text, &["add nsw i32", "add nuw i8"]);
        // Only the counters have a mark.
        assert_eq!(text.matches("add nsw").count() + text.matches("add nuw").count(), 2, "{text}");
    }
}

#[test]
fn ranges_vectorize() {
    let get = "extern \"C\" { fn numbers() -> *i32; fn count() -> usize; fn get() -> i32; }";
    for range in ["0..n", "0..=n", "0..n as i64 as i32"] {
        let source = format!(
            "{get} fn fill(p: *i32, n: i32) {{ for i in {range} {{ p[i as usize] = i; }} }}
            fn main() {{ fill(numbers(), get()); }}"
        );
        for profile in [Dev, Release] {
            let text = ir(&source, profile);
            assert!(text.contains("store <8 x i32>"), "{range}, {profile:?}:\n{text}");
        }
    }
    let slice = format!(
        "{get} fn fill(s: *[i32], n: i32) {{ for i in 0..n {{ s[i as usize] = i; }} }}
        fn main() {{ let p = numbers(); fill(&p[0..count()], get()); }}"
    );
    assert_contains(&ir(&slice, Release), &["store <8 x i32>"]);
}

#[test]
fn local_arrays_are_not_copied() {
    let source = "extern \"C\" { fn get(n: i32) -> i32; }
        fn main() -> i32 {
            let mut a = [0; 1000];
            let mut i = 0usize;
            while i < 1000 { a[i] = get(i as i32); i += 1; }
            let mut sum = 0;
            for x in a { sum += x; }
            sum
        }";
    let text = ir(source, Release);
    assert!(!text.contains("llvm.memcpy"), "{text}");
    assert_eq!(text.matches("alloca").count(), 1, "{text}");
}

#[test]
fn slices_vectorize() {
    let get = "extern \"C\" { fn numbers() -> *f64; fn whole() -> *i32; fn count() -> usize; }";
    let source = format!(
        "{get}
        fn scale(s: *[f64], by: f64) {{ for x in s {{ *x = *x * by + 1.0; }} }}
        fn main() {{ let p = numbers(); scale(&p[0..count()], 0.5); }}"
    );
    let sum = format!(
        "{get}
        fn sum(s: *const [i32]) -> i32 {{ let mut sum = 0; for &x in s {{ sum ^= x; }} sum }}
        fn main() -> i32 {{ let p = whole(); sum(&p[0..count()]) }}"
    );
    for profile in [Dev, Release] {
        assert_contains(&ir(&source, profile), &["fmul <4 x double>"]);
        assert_contains(&ir(&sum, profile), &["xor <8 x i32>"]);
    }
    // Two slices need a test whether they overlap, unless one is `restrict`. Calling itself twice keeps LLVM from
    // inlining the function, which would lose the promise.
    let add = |mark: &str| {
        let source = format!(
            "{get}
            fn add({mark}to: *[f64], from: *const [f64], again: i32) {{
                let mut i = 0usize;
                for x in to {{ *x += from[i]; i += 1; }}
                if again > 0 {{ add(to, from, again - 1); add(to, from, again - 2); }}
            }}
            fn main() {{ let p = numbers(); let q = numbers(); add(&p[0..count()], &q[0..count()], 5); }}"
        );
        ir(&source, Release)
    };
    let (with, without) = (add("restrict "), add(""));
    assert_contains(&with, &["fadd <4 x double>"]);
    assert_contains(&without, &["fadd <4 x double>", "%found.conflict"]);
    assert!(!with.contains("%found.conflict"), "{with}");
}

const GET: &str = "extern \"C\" { fn get() -> *i32; fn count() -> usize; fn put(n: i32); }";

#[test]
fn pointer_loops_vectorize() {
    let sum = "fn sum(p: *const i32, n: usize) -> i32 {
        let mut t = 0; let mut i = 0usize;
        while i < n { t += p[i]; i += 1; }
        t
    }";
    assert_contains(
        &ir(&format!("{GET} {sum} fn main() -> i32 {{ sum(get(), count()) }}"), Release),
        &["<8 x i32>"],
    );
    let walk = "fn sum(start: *const i32, n: usize) -> i32 {
        let mut t = 0; let mut p = start; let end = start + n;
        while p != end { t += *p; p += 1; }
        t
    }";
    assert_contains(
        &ir(&format!("{GET} {walk} fn main() -> i32 {{ sum(get(), count()) }}"), Release),
        &["<8 x i32>"],
    );
}

#[test]
fn pointer_operations() {
    let source = format!(
        "{GET}
        fn f(p: *i32, q: *const i32, n: usize) -> isize {{
            *p = p[n]; *(p - 1) = 2; if p < q {{ return q - p; }}
            (p as usize as *i64) - (q as *i64)
        }}
        fn main() {{ f(get(), get(), count()); }}"
    );
    let ir = ir(&source, Debug);
    assert_contains(&ir, &["getelementptr inbounds [4 x i8], ptr", "i64 -1", "icmp ult ptr"]);
    assert_contains(&ir, &["ptrtoint ptr", "inttoptr i64", "ashr i64 %", ", 2\n", ", 3\n"]);
}

/// A pointer that is written through could also change the memory of a `*const T`, and may point to nothing if
/// it isn't used.
#[test]
fn attributes_promise_only_what_the_language_does() {
    let source = format!(
        "{GET}
        fn f(p: *i32, q: *const bool, n: usize, x: f32, u: ()) -> *const i32 {{ p }}
        fn main() {{ let b = true; let u = {{ }}; f(get(), &b, count(), 1.5, u); }}"
    );
    let text = ir(&source, Debug);
    assert_contains(
        &text,
        &[
            "define internal noundef nonnull ptr @crust.f(ptr noundef nonnull %0, ptr noundef nonnull %1, i64 noundef %2, float noundef %3)",
            "declare ptr @get()",
        ],
    );
    for source in [source.as_str(), SUM] {
        for word in ["dereferenceable", "readonly", "invariant"] {
            assert!(!ir(source, Debug).contains(word), "{word}");
        }
    }
}

#[test]
fn a_const_pointer_does_not_keep_memory_from_changing() {
    // `*p` is read again after the write through `q`, which can be the same pointer.
    let source = format!(
        "{GET} fn f(p: *const i32, q: *i32) -> i32 {{ let a = *p; *q = 5; a + *p }}
        fn main() -> i32 {{ let p = get(); f(p, get()) }}"
    );
    let ir = ir(&source, Release);
    assert_eq!(ir.matches("= load i32").count(), 2, "{ir}");
}

#[test]
fn pointers_to_nothing() {
    let source = "fn f(p: *(), q: *()) -> isize { *p = { }; *p; let u = *p; q - (p + 3) }
        fn main() -> i32 { let mut u = { }; f(&u, &u) as i32 }";
    assert_contains(&ir(source, Release), &["ret i32 0"]);
    // Moving a pointer by nothing is fine wherever it points to.
    let moved = ir("fn f(p: *()) -> *() { p + 5 } fn main() { f(1 as *()); }", Debug);
    assert!(!moved.contains("getelementptr"), "{moved}");
}

/// LLVM's own checks run on the result, so this finds operators that generate wrong types.
#[test]
fn every_operator_works_on_every_type() {
    let mut source = String::new();
    let mut calls = String::new();
    let has_operators = |ty: &&PrimitiveType| !matches!(ty, PrimitiveType::Char | PrimitiveType::Str);
    for from in PrimitiveType::ALL.iter().filter(has_operators) {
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
        for to in PrimitiveType::ALL.iter().filter(has_operators) {
            let is_bool = |ty: &PrimitiveType| *ty == PrimitiveType::Bool;
            if from == to || (!is_bool(to) && !(is_bool(from) && to.is_float())) {
                source += &format!("    put_{0}(a as {0});\n", to.name());
            }
        }
        source += "}\n";
    }
    source += "fn test_char(a: char, b: char, n: u8) {
            put_i32(n as char as i32); put_u8(a as u8); put_i16(a as i16); put_u32(a as u32); put_i64(a as i64);
            put_bool(a == b); put_bool(a != b); put_bool(a < b); put_bool(a >= b);
        }
        fn test_str(a: str, b: str) { put_bool(a == b); put_bool(a != b); }\n";
    calls += "test_char(get_u8() as char, get_u8() as char, get_u8()); test_str(\"a\", \"b\");\n";
    source += &format!("fn main() {{\n{calls}}}\n");
    ir(&source, Release);
    let ir = ir(&source, Debug);
    assert_contains(
        &ir,
        &["frem float", "ashr i64", "lshr i64", "sdiv i8", "udiv i8", "srem i16", "urem i16"],
    );
    assert_contains(
        &ir,
        &["fcmp une double", "icmp slt i32", "icmp ult i32", "icmp uge i32", "fptrunc double", "uitofp i64"],
    );
    assert_contains(&ir, &["llvm.fptoui.sat.i8.f32", "zext i32", "sext i32", "fneg float"]);
}

#[test]
fn the_example_in_the_documentation_is_right() {
    let page = include_str!("../../../docs/compiler/codegen.md");
    let example = page.split_once("## Example").unwrap().1;
    let blocks: Vec<&str> = example.split("```").collect();
    let ir = ir(blocks[1].strip_prefix("crust\n").unwrap(), Debug);
    let start = ir.find("define internal noundef i32 @crust.add").unwrap();
    let end = start + ir[start..].find("}\n").unwrap() + 2;
    assert_eq!(blocks[3].strip_prefix("llvm\n").unwrap(), &ir[start..end], "{ir}");
}

const C: &str = "extern \"C\" { fn get() -> f64; fn put(a: f64); fn seen(p: *const f64); }";
const V: &str = "struct V { x: f64, y: f64, z: f64 }
    impl V {
        fn all(a: f64) -> V { V { x: a, y: a, z: a } }
        fn double(self) -> V { V { x: self.x * 2.0, y: self.y * 2.0, z: self.z * 2.0 } }
    }";

#[test]
fn large_results_use_the_callers_memory() {
    let source = format!("{C} {V} fn main() {{ let v = V::all(get()).double(); put(v.y); }}");
    let own = "noalias noundef writable";
    let debug = ir(&source, Debug);
    assert_contains(
        &debug,
        &[
            &format!(
                "void @\"crust.V::all\"(ptr {own} sret([24 x i8]) align 8 dereferenceable(24) %0, double"
            ),
            &format!("dereferenceable(24) %0, ptr {own} align 8 dereferenceable(24) %1)"),
            "alloca [24 x i8], align 8",
        ],
    );
    assert!(!debug.contains("llvm.mem"), "every value is already where it belongs:\n{debug}");
    let release = ir(&source, Release);
    assert!(!release.contains("alloca"), "{release}");
}

#[test]
fn large_arguments_are_copied_unless_nothing_else_uses_them() {
    let source = format!("{C} {V} fn main() {{ let v = V::all(get()); v.double(); put(v.y); }}");
    let debug = ir(&source, Debug);
    assert_eq!(debug.matches("call void @llvm.memcpy").count(), 1, "{debug}");
    assert_contains(&debug, &["call void @llvm.lifetime.start", "call void @llvm.lifetime.end"]);
    assert!(!ir(&source, Release).contains("alloca"));
}

#[test]
fn small_structs_travel_in_registers() {
    let source = format!(
        "{C} struct P {{ x: f64, y: f64 }} struct Meters(f64); struct Marker;
        fn swap(p: P) -> P {{ P {{ x: p.y, y: p.x }} }}
        fn longer(m: Meters, by: Marker, t: (Marker, (f64,))) -> Meters {{ Meters(m.0 + t.1.0) }}
        fn flags(a: (bool, *P)) -> (*P, bool) {{ (a.1, a.0) }}
        fn main() {{
            let mut p = swap(P {{ x: get(), y: 1.0 }});
            put(longer(Meters(p.x), Marker, (Marker, (p.y,))).0);
            flags((true, &p));
        }}"
    );
    assert_contains(
        &ir(&source, Debug),
        &[
            "define internal noundef { double, double } @crust.swap(double noundef %0, double noundef %1)",
            "define internal noundef double @crust.longer(double noundef %0, double noundef %1)",
            "define internal noundef { ptr, i1 } @crust.flags(ptr noundef nonnull %0, i1 noundef %1)",
        ],
    );
    assert!(!ir(&source, Release).contains("alloca double"));
}

#[test]
fn only_memory_that_is_used_must_exist() {
    let source = format!(
        "{C} fn address(p: *(f64, f64)) -> *const f64 {{ &p.1 }}
        fn read(p: *(f64, f64)) -> f64 {{ p.1 }}
        fn main() {{ let mut t = (get(), get()); seen(address(&t)); put(read(&t)); }}"
    );
    let debug = ir(&source, Debug);
    let body = |name: &str| {
        let start = debug.find(&format!("@crust.{name}(ptr noundef nonnull %0)")).unwrap();
        debug[start..].split('}').next().unwrap()
    };
    assert_contains(body("address"), &["getelementptr i8, ptr %3, i64 8"]);
    assert_contains(body("read"), &["getelementptr inbounds nuw i8, ptr %3, i64 8"]);
}

#[test]
fn copies_through_pointers_may_overlap() {
    let source =
        format!("{V} fn f(p: *V, q: *V) {{ *p = *q; }} fn main() {{ let mut v = V::all(1.0); f(&v, &v); }}");
    assert_contains(&ir(&source, Debug), &["call void @llvm.memmove.p0.p0.i64(ptr align 8"]);
}

#[test]
fn structs_cost_nothing_when_optimized() {
    let source = "struct P { x: i32, y: i32, z: i32 } struct Line { from: P, to: P }
        impl P { fn sum(*const self) -> i32 { self.x + self.y + self.z } fn moved(self, by: i32) -> Self {
            P { x: self.x + by, y: self.y + by, z: self.z + by } } }
        fn main() -> i32 {
            let mut line = Line { from: P { x: 1, y: 2, z: 3 }, to: P { x: 4, y: 5, z: 6 } };
            line.to = line.from.moved(5);
            line.from.x += line.to.z;
            line.from.sum() + line.to.sum() + 6
        }";
    assert_contains(&ir(source, Release), &["ret i32 41"]);
}

/// The code of one function of the program, up to its closing brace.
fn function<'a>(ir: &'a str, name: &str) -> &'a str {
    let is_main = name == "main";
    definition(ir, &if is_main { name.into() } else { format!("crust.{name}") })
}

/// The same for any function, by its name in LLVM.
fn definition<'a>(ir: &'a str, name: &str) -> &'a str {
    let mut functions = ir.split("\ndefine ").filter_map(|text| text.split("\n}").next());
    let head = format!("@{name}(");
    let is_wanted = |text: &&str| text.lines().next().unwrap().contains(&head);
    functions.find(is_wanted).unwrap_or_else(|| panic!("no `{name}` in:\n{ir}"))
}

#[test]
fn slices_are_two_values() {
    let source = format!(
        "{C} extern \"C\" {{ fn random() -> i32; }}
        fn total(s: *const [i32]) -> i32 {{
            let mut t = 0; let mut i = 0;
            while i < s.len() {{ t += s[i]; i += 1; }}
            t
        }}
        fn half(s: *[i32]) -> *[i32] {{ &s[..s.len() / 2] }}
        fn main() -> i32 {{
            let mut a = [0; 1000]; let mut i = 0;
            while i < a.len() {{ a[i] = random(); i += 1; }}
            total(half(&a))
        }}"
    );
    assert_contains(
        &ir(&source, Debug),
        &[
            "define internal noundef i32 @crust.total(ptr noundef nonnull %0, i64 noundef %1)",
            "define internal noundef { ptr, i64 } @crust.half(ptr noundef nonnull %0, i64 noundef %1)",
            "alloca [4000 x i8], align 4",
        ],
    );
    assert_contains(&ir(&source, Release), &["<8 x i32>"]);
}

#[test]
fn release_builds_check_nothing() {
    let source = format!(
        "{C} extern \"C\" {{ fn values(n: *usize) -> *f64; }}
        fn value(s: *const [f64], a: [f64; 9], i: usize) -> f64 {{ s[i] + a[i] + (&s[i..2 * i])[0] }}
        fn main() {{ let mut n = 0; let p = values(&n); put(value(&p[0..n], [get(); 9], n)); }}"
    );
    assert_eq!(ir(&source, Debug).matches("call void @crust_rt.panic_numbers(").count(), 5);
    assert_contains(&ir(&source, Dev), &["call fastcc void @crust_rt.panic_numbers("]);
    assert!(!ir(&source, Release).contains("crust_rt.panic"));

    let calls = "extern \"C\" { fn a() -> i32; fn b() -> i32; }";
    for body in ["a() / b()", "a() % b()", "a() + b()", "-a()", "a() << b()"] {
        let source = format!("{calls} fn main() -> i32 {{ {body} }}");
        for (profile, has_checks) in [(Debug, true), (Dev, true), (Release, false)] {
            let ir = ir(&source, profile);
            assert_eq!(ir.contains("@crust_rt.panic("), has_checks, "{body}, {profile:?}:\n{ir}");
        }
    }
}

/// What a program says itself isn't a check.
#[test]
fn panics_are_in_every_build() {
    let source = "extern \"C\" { fn a() -> i32; } fn main() { if a() == 0 { panic!(\"no\"); } }";
    for profile in [Debug, Dev, Release] {
        assert_contains(&ir(source, profile), &["@crust_rt.panic("]);
    }
}

#[test]
fn dev_builds_have_no_check_where_it_is_not_needed() {
    let source = |body: &str| {
        format!(
            "{C} extern \"C\" {{ fn values(n: *usize) -> *f64; }}
            fn total(s: *const [f64], a: [f64; 9]) -> f64 {{ let mut t = 0.0; let mut i = 0; {body} t }}
            fn main() {{
                let mut n = 0; let p = values(&n);
                put(total(&p[0..n], [get(); 9]));
            }}"
        )
    };
    for body in [
        "while i < s.len() { t += s[i]; i += 1; }",
        "while i < a.len() { t += a[i]; i += 1; }",
        "while i < 9 { t += a[i]; i += 1; }",
        "let r = &s[..]; while i < r.len() { t += r[i]; i += 1; }",
    ] {
        let dev = ir(&source(body), Dev);
        assert!(!dev.contains("crust_rt.panic"), "{body}:\n{dev}");
    }
    let too_far = ir(&source("while i <= s.len() { t += s[i]; i += 1; }"), Dev);
    assert!(too_far.contains("void @crust_rt.panic_numbers("), "{too_far}");
}

/// A check for each value would keep LLVM from working on several at once.
#[test]
fn a_loop_through_a_part_of_a_buffer_vectorizes() {
    let source = "extern \"C\" { fn buffer() -> *Buffer; }
        struct Buffer { items: *[f64], used: usize }
        fn scale(restrict b: *Buffer, by: f64) { let mut i = 0; while i < b.used { b.items[i] *= by; i += 1; } }
        fn main() { scale(buffer(), 0.5); }";
    assert_contains(&ir(source, Release), &["fmul <4 x double>"]);
}

#[test]
fn huge_variables_do_not_crash() {
    let source = "fn f(i: usize) -> u8 {
            let mut a = [1u8; 1500000000]; let mut b = [2u8; 1500000000]; let mut c = [3u8; 1500000000];
            a[i] = 4; b[i] = 5; c[i] = 6;
            a[i / 2] + b[i / 2] + c[i / 2]
        }
        fn main() -> i32 { f(7) as i32 }";
    for profile in [Debug, Release] {
        let compiled = compile(source, profile);
        let path = std::env::temp_dir().join(format!("crust-huge-{}-{profile:?}.obj", std::process::id()));
        emit_object(&compiled.input(), &options(profile), &path).unwrap();
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn every_value_gets_enough_memory() {
    // The array is empty, but the tuple is aligned for it.
    let source = "fn f(t: ([u64; 0], u8)) -> u8 { let copy = t; let p = &copy; (*p).1 }
        fn main() -> i32 { f(([], 7)) as i32 }";
    let debug = ir(source, Debug);
    assert_contains(function(&debug, "f"), &["alloca [8 x i8], align 8"]);
    assert_contains(&ir(source, Release), &["ret i32 7"]);
}

#[test]
fn arrays_without_content() {
    for body in [
        "let a: [i32; 0] = []; a[i];",
        "let a = [(); 5]; a[i];",
        "let a: [(i32, i32); 0] = []; a[i].1;",
        "let mut t = ([0i64; 0], ()); t.0[i] = 1;",
        "let a = [(); 3]; let p = &a; p[i]; &p[i..];",
        "let a = [(); 3]; let s: *const [()] = &a; s[i]; &s[i..]; s.as_ptr();",
    ] {
        for profile in [Debug, Release] {
            ir(&format!("fn f(i: usize) {{ {body} }} fn main() {{ f(1); }}"), profile);
        }
    }
}

#[test]
fn arrays_of_equal_bytes_are_filled_at_once() {
    let count = |value: &str| {
        let source =
            format!("{C} fn f(b: u8, n: i32) {{ let a = [{value}; 100]; &a; }} fn main() {{ f(1, 2); }}");
        ir(&source, Debug).matches("call void @llvm.memset").count()
    };
    for value in ["0", "0.0", "0.0f32", "-1", "7u8", "b", "true", "b == 3", "0x0101i16", "'\\0'"] {
        assert_eq!(count(value), 1, "{value}");
    }
    for value in ["1", "-0.0", "n", "'a'", "0.5", "1.0f32", "-0.0f32", "(1, 2)", "\"a\"", "&n"] {
        assert_eq!(count(value), 0, "{value}");
    }
}

#[test]
fn text_is_constant() {
    let source = "extern \"C\" { fn puts(text: *const u8) -> i32; }
        fn f() -> str { \"é\\n\" }
        fn main() -> i32 { puts(c\"hi\"); if f() == \"no\" { panic!(\"never {}\") } f().len() as i32 }";
    let source = source.replace(" {}", "");
    assert_contains(
        &ir(&source, Debug),
        &[
            // Each one has an unused byte behind it.
            "private unnamed_addr constant <{ [3 x i8], [1 x i8] }> <{ [3 x i8] c\"\\C3\\A9\\0A\", [1 x i8] zeroinitializer }>",
            "private unnamed_addr constant <{ [3 x i8], [1 x i8] }> <{ [3 x i8] c\"hi\\00\", [1 x i8] zeroinitializer }>",
            "c\"panic at test.crust:3:58: never\\0A\"",
            "call i1 @crust_rt.text_equal(ptr",
        ],
    );
    let release = ir(&source, Release);
    assert_contains(&release, &["ret i32 3"]);
    assert!(!release.contains("never"), "the two texts are known:\n{release}");
}

#[test]
fn an_address_in_an_array_that_may_not_exist() {
    let source = format!(
        "{C} fn address(p: *[f64; 9], i: usize) -> *f64 {{ &p[i] }}
        fn read(p: *[f64; 9], i: usize) -> f64 {{ p[i] }}
        fn main() {{ let mut a = [get(); 9]; seen(address(&a, 2)); put(read(&a, 3)); }}"
    );
    let debug = ir(&source, Debug);
    assert_contains(function(&debug, "address"), &["getelementptr [8 x i8], ptr"]);
    assert_contains(function(&debug, "read"), &["getelementptr inbounds [8 x i8], ptr"]);
}

const ENUMS: &str = "enum V { Null, Number(f64), Pair { a: i32, b: i32 } }
    enum Maybe { None, Some(*i32) } enum Text { None, Some(str) } enum Both { None, Some(*i32, *i32) }";

#[test]
fn a_match_is_a_switch() {
    let source = format!(
        "{ENUMS} fn f(v: V) -> f64 {{ match v {{ V::Null => 0.5, V::Number(n) => n, V::Pair {{ a, .. }} => a as f64 }} }}
        fn main() {{ f(V::Null); f(V::Number(1.0)); f(V::Pair {{ b: 2, a: 1 }}); }}"
    );
    let ir = ir(&source, Debug);
    let f = function(&ir, "f");
    assert_contains(
        f,
        &["load i8, ptr", "zext i8 ", "switch i32 ", "i32 0, label", "i32 1, label", "i32 2, label"],
    );
    assert_eq!(f.matches("switch").count(), 1);
    // The default leads to a block that is never reached.
    assert_contains(f, &["unreachable"]);
    assert_contains(function(&ir, "main"), &["store i8 0, ptr", "store i8 1, ptr", "store i8 2, ptr"]);
}

#[test]
fn numbers_and_ranges_are_tested_directly() {
    let source = "fn f(a: i8, b: char, c: bool, d: u64) -> i32 {
            let n = match (a, b, c) { (-128, _, _) => 1, (_, 'é', _) => 2, (_, _, true) => 3, _ => 4 };
            n + match d { 18446744073709551615 => 1, 100..=1000 => 2, _ => 3 }
        }
        fn main() { f(1, 'a', true, 2); }";
    let ir = ir(source, Debug);
    let f = function(&ir, "f");
    assert_contains(f, &["i8 -128, label", "i32 233, label", "i1 true, label", "i64 -1, label"]);
    assert_contains(f, &["icmp uge i64", "icmp ule i64"]);
}

#[test]
fn null_is_the_empty_variant() {
    let source = format!(
        "{ENUMS} fn some(p: *i32) -> Maybe {{ Maybe::Some(p) }} fn none() -> Maybe {{ Maybe::None }}
        fn get(m: Maybe) -> i32 {{ match m {{ Maybe::Some(p) => *p, Maybe::None => 0 }} }}
        fn main() {{ let mut x = 1; get(some(&x)); get(none()); }}"
    );
    let ir = ir(&source, Debug);
    let none = function(&ir, "none");
    assert_contains(none, &["store ptr null, ptr", "internal noundef ptr"]);
    assert_contains(function(&ir, "some"), &["internal noundef ptr", "(ptr noundef nonnull"]);
    assert!(!function(&ir, "some").contains("null,"));
    assert_contains(function(&ir, "get"), &["(ptr noundef %", "icmp "]);
}

#[test]
fn a_value_that_may_be_missing_is_not_promised() {
    let source = format!(
        "{ENUMS} struct S {{ p: *i32, m: Maybe }} struct Whole {{ p: *i32, n: i32 }}
        fn text(t: Text) -> Text {{ t }} fn both(b: Both) -> Both {{ b }} fn s(s: S) -> S {{ s }}
        fn whole(w: Whole) -> Whole {{ w }}
        fn main() {{
            let mut x = 1; text(Text::None); both(Both::None);
            s(S {{ p: &x, m: Maybe::None }}); whole(Whole {{ p: &x, n: 1 }});
        }}"
    );
    let ir = ir(&source, Debug);
    let first_line = |name: &str| function(&ir, name).lines().next().unwrap().to_string();
    assert_contains(&first_line("text"), &["internal { ptr, i64 } @", "(ptr noundef %0, i64 %1)"]);
    assert_contains(&first_line("both"), &["internal { ptr, ptr } @", "(ptr noundef %0, ptr %1)"]);
    assert_contains(&first_line("s"), &["internal { ptr, ptr } @", "(ptr %0, ptr noundef %1)"]);
    assert_contains(
        &first_line("whole"),
        &["internal noundef { ptr, i32 } @", "(ptr noundef nonnull %0, i32 noundef %1)"],
    );
}

#[test]
fn enums_cost_nothing_when_optimized() {
    let source = format!(
        "{ENUMS} fn number(v: V) -> f64 {{ match v {{ V::Number(n) => n, V::Pair {{ a, b }} => (a + b) as f64, _ => 0.0 }} }}
        fn get(m: Maybe) -> i32 {{ if let Maybe::Some(p) = m {{ *p }} else {{ 0 }} }}
        fn main() -> i32 {{
            let mut x = 7;
            let sum = number(V::Number(1.5)) + number(V::Pair {{ a: 1, b: 2 }}) + number(V::Null);
            get(Maybe::Some(&x)) + get(Maybe::None) + (sum * 2.0) as i32
        }}"
    );
    assert_contains(&ir(&source, Release), &["ret i32 16"]);
}

/// The lines of the module that declare globals of the program.
fn globals(source: &str) -> Vec<String> {
    let ir = ir(source, Debug);
    ir.lines().filter(|line| line.starts_with("@crust.")).map(String::from).collect()
}

#[test]
fn an_address_can_lead_anywhere() {
    // Using this pointer would be undefined, but the compiler has to survive it.
    let far = 1u64 << 62;
    let source = format!(
        "static Y: i32 = 1; const P: *const i32 = &Y; static X: *const [i32] = &P[{0}..{0}];
        fn main() -> i32 {{ let x = &X; x.len() as i32 }}",
        far + 1
    );
    assert_contains(&ir(&source, Debug), &["ptr getelementptr (i8, ptr @crust.Y, i64 4)"]);
}

#[test]
fn globals_have_the_right_content() {
    let given = "extern \"C\" { fn use_it(p: *const u8); } struct P { small: u8, large: u32 }
        enum E { No, Yes(u16) } enum Maybe { Empty, There(*const i32) }";
    let zeros = "zeroinitializer";
    for (global, kind, ty, value, align) in [
        ("static X: i32 = 7;", "internal constant", "i32", "7", 4),
        ("static mut X: i32 = -7;", "internal global", "i32", "-7", 4),
        ("static X: f32 = 0.5;", "internal constant", "float", "5.000000e-01", 4),
        ("static X: bool = true;", "internal constant", "i8", "1", 1),
        ("static mut X: [i32; 1000] = [0; 1000];", "internal global", "[4000 x i8]", zeros, 4),
        ("static X: [u16; 3] = [1, 2, 258];", "internal constant", "[6 x i8]", r#"c"\01\00\02\00\02\01""#, 2),
        ("static X: [u8; 7] = [65; 7];", "internal constant", "[7 x i8]", r#"c"AAAAAAA""#, 1),
        // The larger field comes first.
        (
            "static X: P = P { small: 1, large: 2 };",
            "internal constant",
            "[8 x i8]",
            r#"c"\02\00\00\00\01\00\00\00""#,
            4,
        ),
        (
            "static X: [E; 2] = [E::Yes(3), E::No];",
            "internal constant",
            "[8 x i8]",
            r#"c"\01\00\03\00\00\00\00\00""#,
            2,
        ),
        ("static X: (i64, ()) = (1, ());", "internal constant", "i64", "1", 8),
        ("static mut X: () = ();", "internal global", "[1 x i8]", zeros, 1),
        ("static X: *const i32 = &Y; static Y: i32 = 1;", "internal constant", "ptr", "@crust.Y", 8),
        (
            "static X: [*const i32; 2] = [&Y[1]; 2]; static Y: [i32; 2] = [1, 2];",
            "internal constant",
            "<{ ptr, ptr }>",
            "<{ ptr getelementptr (i8, ptr @crust.Y, i64 4), ptr getelementptr (i8, ptr @crust.Y, i64 4) }>",
            8,
        ),
        (
            "static X: *const [i32] = &Y[1..]; static Y: [i32; 3] = [1; 3];",
            "internal constant",
            "<{ ptr, [8 x i8] }>",
            r#"<{ ptr getelementptr (i8, ptr @crust.Y, i64 4), [8 x i8] c"\02\00\00\00\00\00\00\00" }>"#,
            8,
        ),
        ("static X: Maybe = Maybe::There(&Y); static Y: i32 = 1;", "internal constant", "ptr", "@crust.Y", 8),
        ("static X: Maybe = Maybe::Empty;", "internal constant", "[8 x i8]", zeros, 8),
        (
            "static X: *const X2 = &Y; struct X2(*const *const X2); static Y: X2 = X2(&X);",
            "internal constant",
            "ptr",
            "@crust.Y",
            8,
        ),
        ("const X: [u8; 3] = [1, 2, 3];", "private unnamed_addr constant", "[3 x i8]", r#"c"\01\02\03""#, 1),
    ] {
        let source =
            format!("{given} {global} fn main() {{ let i = 0; let p = &X as *const u8; use_it(p); }}");
        let source =
            if global.starts_with("const") { source.replace("&X as *const u8", "&X[i]") } else { source };
        let source = source.replace("let p = &X[i]; use_it(p);", "use_it(&X[i]);");
        let found = globals(&source);
        let line = found.iter().find(|line| line.starts_with("@crust.X = "));
        // Each one has an unused byte behind it.
        let content = if value == zeros {
            zeros.to_string()
        } else {
            format!("<{{ {ty} {value}, [1 x i8] zeroinitializer }}>")
        };
        let expected = format!("@crust.X = {kind} <{{ {ty}, [1 x i8] }}> {content}, align {align}");
        assert!(line.is_some_and(|line| line.starts_with(&expected)), "{expected}: {found:#?}");
    }
}

#[test]
fn texts_in_globals_are_constants() {
    let source = "static A: str = \"abc\"; static B: *const u8 = c\"de\";
        fn main() { let a = A.len(); let b = *B; }";
    let ir = ir(source, Debug);
    let text = |content: &str| {
        let line =
            ir.lines().find(|line| line.contains(content)).unwrap_or_else(|| panic!("{content} in {ir}"));
        line.split(' ').next().unwrap().to_string()
    };
    let (first, second) = (text("c\"abc\""), text("c\"de\\00\""));
    let parts = [
        format!(
            r#"<{{ ptr {first}, [8 x i8] c"\03\00\00\00\00\00\00\00" }}>, [1 x i8] zeroinitializer }}>, align 8"#
        ),
        format!("<{{ ptr {second}, [1 x i8] zeroinitializer }}>, align 8"),
    ];
    assert_contains(&ir, &parts.each_ref().map(String::as_str));
}

#[test]
fn unused_globals_are_left_out() {
    let source = "static A: i32 = 1; static mut B: i32 = 2; const C: [i32; 2] = [1, 2]; const N: i32 = 4;
        fn unused() -> i32 { B } fn main() -> i32 { A + N }";
    let found = globals(source);
    assert!(found.len() == 1 && found[0].starts_with("@crust.A = "), "{found:#?}");
}

/// Otherwise the end of one could be the address of another.
#[test]
fn the_byte_behind_a_global_survives_the_optimizer() {
    let source = "extern \"C\" { fn getchar() -> i32; } static A: [i32; 3] = [1, 2, 3]; static mut B: [i32; 3] = [4, 5, 6];
        static C: [u8; 3] = [7, 8, 9];
        fn read(p: *const u8, end: *const u8) -> i32 { if p == end { *p as i32 } else { 0 } }
        fn main() -> i32 {
            let n = getchar() as usize; let (a, b, c) = (&A[n] as *const u8, &B[n] as *const u8, &C[n]);
            let (d, e) = (\"uvw\".as_ptr() + n, \"xyz\".as_ptr() + n); B[n] = 1;
            read(a, b) + read(b, c) + read(c, d) + read(d, e) + read(e, a) + read(e, b)
        }";
    let ir = ir(source, Release);
    let globals: Vec<_> = ir.lines().filter(|line| line.starts_with('@') && line.contains("align")).collect();
    for content in ["01\\00", "04\\00", "07\\08", "uvw", "xyz"] {
        let line = globals.iter().find(|line| line.contains(content));
        assert!(line.is_some_and(|line| line.contains("x i8], [1 x i8] }>")), "{content}: {globals:#?}");
    }
}

#[test]
fn release_knows_what_is_in_constant_globals() {
    let source = "struct Node { value: i32, next: *const Node }
        static A: Node = Node { value: 1, next: &B }; static B: Node = Node { value: 2, next: &A };
        const LIST: [i32; 4] = [1, 2, 3, 4]; static mut NEVER_CHANGED: i32 = 5;
        fn main() -> i32 { let mut i = 0; let mut sum = 0; while i < LIST.len() { sum += LIST[i]; i += 1; }
            sum + A.next.next.next.value + NEVER_CHANGED }";
    let ir = ir(source, Release);
    assert_contains(&ir, &["ret i32 17"]);
    assert!(!ir.contains("@crust."), "{ir}");
}
