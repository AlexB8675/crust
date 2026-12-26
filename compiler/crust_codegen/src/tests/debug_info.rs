//! What debuggers are told. `crust_driver/tests/debugging.rs` tries it with real ones.

use super::*;

const SHAPES: &str = "\
enum Kind { Small, Large }
enum Shape { Dot, Circle(f64), Rect { w: f64, h: f64 } }
enum Link { None, Some(*Node) }
struct Node { value: i32, next: Link, kinds: (Kind, char) }
static mut COUNT: i32 = 0;
impl Shape {
    fn area(*const self) -> f64 {
        match *self {
            Shape::Dot => 0.0,
            Shape::Circle(r) => r * r * 3.0,
            Shape::Rect { w, h } => w * h,
        }
    }
}
fn sum(list: *const [i32], name: str, node: Node) -> i32 {
    let mut i = 0;
    let mut sum = node.value;
    while i < list.len() {
        let value = list[i];
        sum += value;
        i += 1;
    }
    COUNT += 1;
    sum
}
fn main() -> i32 {
    let shape = Shape::Rect { w: 1.5, h: 2.0 };
    let x = shape.area();
    let x = x as i32;
    {
        let x = [1, 2, x];
        let node = Node { value: 1, next: Link::None, kinds: (Kind::Large, 'é') };
        sum(&x[..], \"text\", node)
    }
}
";

fn debug_ir(compiled: &Compiled, profile: Profile, debug_info: bool) -> String {
    emit_ir(&compiled.input(), &Options { debug_info, ..options(profile) }).unwrap()
}

/// The line of the text that defines this node.
fn node<'a>(ir: &'a str, id: &str) -> &'a str {
    let start = format!("{id} = ");
    ir.lines().find(|line| line.starts_with(&start)).unwrap_or_else(|| panic!("{id} is missing in:\n{ir}"))
}

/// What stands after `name: ` in the text of a node.
fn part<'a>(node: &'a str, name: &str) -> &'a str {
    let start = format!("{name}: ");
    let Some((_, rest)) = node.split_once(&start) else { panic!("no {name} in {node}") };
    let end = rest
        .strip_prefix('"')
        .map_or_else(|| rest.find([',', ')']), |text| text.find('"').map(|end| end + 1));
    rest[..end.unwrap()].trim_matches('"')
}

/// The node of the type with this name.
fn type_node<'a>(ir: &'a str, name: &str) -> &'a str {
    let name = format!("name: \"{name}\"");
    let is_type = |line: &&str| line.contains("DICompositeType(") && line.contains(&name);
    let mut found = ir.lines().filter(is_type);
    let first = found.next().unwrap_or_else(|| panic!("{name} is missing in:\n{ir}"));
    assert_eq!(found.next(), None, "{name} is there twice");
    first
}

/// A type as it would be written in C++.
fn type_name(ir: &str, id: &str) -> String {
    let found = node(ir, id);
    let base = || type_name(ir, part(found, "baseType"));
    match () {
        () if found.contains("DW_TAG_pointer_type") => base() + "*",
        () if found.contains("DW_TAG_const_type") => "const ".to_string() + &base(),
        () if found.contains("DW_TAG_array_type") => base() + "[]",
        () => part(found, "name").into(),
    }
}

/// The fields of a type, or the names of an enum without fields: `name type size offset`, both in bytes.
fn fields(ir: &str, name: &str) -> Vec<String> {
    let list = node(ir, part(type_node(ir, name), "elements"));
    let ids = list.split_once('{').unwrap().1.trim_end_matches('}').split(", ").filter(|id| !id.is_empty());
    let field = |id: &str| {
        let field = node(ir, id);
        let name = part(field, "name");
        if field.contains("DIEnumerator") {
            return format!("{name} {}", part(field, "value"));
        }
        let bytes = |name| field.contains(name).then(|| part(field, name).parse::<u64>().unwrap() / 8);
        let ty = type_name(ir, part(field, "baseType"));
        format!("{name} {ty} {} {}", bytes("size").unwrap_or(0), bytes("offset").unwrap_or(0))
    };
    ids.map(field).collect()
}

#[test]
fn types_look_like_those_of_cpp() {
    let ir = debug_ir(&compile(SHAPES, Debug), Debug, true);
    assert_contains(
        &ir,
        &["!\"CodeView\", i32 1}", "!\"Debug Info Version\", i32 3}", "DW_LANG_C_plus_plus"],
    );
    assert_eq!(fields(&ir, "str"), ["data const u8* 8 0", "len usize 8 8"]);
    assert_eq!(fields(&ir, "const_slice<i32>"), ["data const i32* 8 0", "len usize 8 8"]);
    assert_eq!(fields(&ir, "Kind"), ["Small 0", "Large 1"]);
    assert_eq!(fields(&ir, "tuple<Kind, char>"), ["_0 Kind 1 4", "_1 char 4 0"]);
    let node = ["value i32 4 8", "next Link 8 0", "kinds tuple<Kind, char> 8 12"];
    assert_eq!(fields(&ir, "Node"), node);
    // An enum is its number and one struct for each variant with fields, at the same place.
    assert_eq!(
        fields(&ir, "Shape"),
        ["tag Shape.tag 1 0", "Circle Shape::Circle 24 0", "Rect Shape::Rect 24 0"]
    );
    assert_eq!(fields(&ir, "Shape.tag"), ["Dot 0", "Circle 1", "Rect 2"]);
    assert_eq!(fields(&ir, "Shape::Circle"), ["_0 f64 8 8"]);
    assert_eq!(fields(&ir, "Shape::Rect"), ["w f64 8 8", "h f64 8 16"]);
    // If a pointer says which variant it is, there is no number.
    assert_eq!(fields(&ir, "Link"), ["Some Link::Some 8 0"]);
    assert_eq!(fields(&ir, "Link::Some"), ["_0 Node* 8 0"]);
}

/// Every type can be in debug information, whatever it contains.
#[test]
fn unusual_types() {
    let source = "
        struct Empty { }
        struct Marked { a: (), b: Empty, c: [i32; 0], d: [Empty; 3] }
        enum Never { }
        enum One { Only(i32) }
        enum Same { tag(i32), tag_, _0 { tag: i64 } }
        struct Tree { left: *Tree, all: *const [Tree], pairs: [(*Tree, str); 2] }
        fn see(a: *Marked, b: *Never, c: One, d: Same, e: *Tree, f: (), g: **const *u8) { }
        fn main() {
            let same = Same::tag_;
            let mut tree: *Tree = 8 as *Tree;
            let mut marked: *Marked = 8 as *Marked;
            let mut never: *Never = 8 as *Never;
            let empty = Empty { };
            see(marked, never, One::Only(1), same, tree, (), 8 as **const *u8);
        }";
    for profile in [Debug, Dev, Release] {
        let ir = debug_ir(&compile(source, profile), profile, true);
        if profile == Debug {
            assert_eq!(fields(&ir, "Same")[0], "tag__ Same.tag 1 0");
            assert_eq!(fields(&ir, "One"), ["Only One::Only 4 0"]);
            assert_eq!(fields(&ir, "Never"), [""; 0]);
            assert_eq!(
                fields(&ir, "Tree"),
                ["left Tree* 8 0", "all const_slice<Tree> 16 8", "pairs tuple<Tree*, str>[] 48 24"]
            );
        }
    }
    // The name of such a type would be longer than any computer can hold.
    let steps: String = (1..60).map(|i| format!("let x{i} = (x{}, x{});", i - 1, i - 1)).collect();
    let source = format!("fn main() {{ let x0 = (); {steps} let p = &x59; }}");
    let ir = debug_ir(&compile(&source, Debug), Debug, true);
    assert!(ir.len() < 1_000_000, "{}", ir.len());
}

/// The position of each instruction in a function: its line, and the variables that a debugger shows there.
fn positions(ir: &str, function: &str) -> Vec<(u32, Vec<String>)> {
    let body = super::function(ir, function);
    let mut variables: Vec<(&str, &str)> = Vec::new();
    for line in body.lines().filter(|line| line.contains("#dbg_declare")) {
        let variable = line.split(", ").nth(1).unwrap();
        variables.push((part(node(ir, variable), "scope"), part(node(ir, variable), "name")));
    }
    let position = |line: &str| {
        let position = node(ir, line.split_once("!dbg ")?.1.split(',').next().unwrap());
        let mut scope = part(position, "scope");
        let mut visible = Vec::new();
        loop {
            visible.extend(variables.iter().filter(|(at, _)| *at == scope).map(|(_, name)| name.to_string()));
            if node(ir, scope).contains("DISubprogram") {
                return Some((part(position, "line").parse().unwrap(), visible));
            }
            scope = part(node(ir, scope), "scope");
        }
    };
    let mut found: Vec<_> = body.lines().skip(1).filter_map(position).collect();
    found.dedup();
    found
}

#[test]
fn every_step_has_a_line_and_its_variables() {
    let ir = debug_ir(&compile(SHAPES, Debug), Debug, true);
    let own = |line, names: &[&str]| (line, names.iter().map(|name| name.to_string()).collect::<Vec<_>>());
    let params = ["list", "name", "node"];
    let outer = ["sum", "i", "list", "name", "node"];
    let inner = ["value", "sum", "i", "list", "name", "node"];
    let want = [
        own(16, &params),
        own(17, &["i", "list", "name", "node"]),
        own(18, &outer),
        own(19, &outer),
        own(20, &inner),
        own(21, &inner),
        own(23, &outer),
        own(24, &outer),
        // The closing brace.
        own(25, &outer),
    ];
    assert_eq!(positions(&ir, "sum"), want);
    // An inner variable hides an outer one with the same name.
    let xs = |line: u32| {
        let positions = positions(&ir, "main");
        let names = &positions.iter().find(|(at, _)| *at == line).unwrap().1;
        names.iter().filter(|name| *name == "x").count()
    };
    assert_eq!([27, 28, 29, 31, 32, 33].map(xs), [0, 0, 1, 2, 3, 3]);
    // What only gets things ready isn't a part of the source, so that debuggers stop behind it.
    let start = function(&ir, "sum").split("\n\n").next().unwrap();
    let start = start.split_once("start:\n").unwrap().1;
    assert!(!start.contains("!dbg") && start.contains("#dbg_declare"), "{start}");
    // The runtime has no source.
    assert!(!definition(&ir, "crust_rt.panic").contains("!dbg"));
}

#[test]
fn functions_and_globals_have_their_names() {
    let ir = debug_ir(&compile(SHAPES, Debug), Debug, true);
    let functions = ir.lines().filter(|line| line.contains("DISubprogram("));
    let mut functions: Vec<_> = functions.map(|line| (part(line, "name"), part(line, "line"))).collect();
    functions.sort();
    assert_eq!(functions, [("Shape::area", "7"), ("main", "26"), ("sum", "15")]);
    assert_contains(&ir, &["DIGlobalVariable(name: \"COUNT\""]);
    // The arguments in memory can still be found at the end of the function.
    assert_contains(&ir, &["!DIExpression(DW_OP_deref)"]);
}

/// Only the notes for debuggers may differ.
fn without_notes(ir: &str) -> String {
    let code = ir.split("\n!").next().unwrap();
    let lines = code.lines().filter(|line| !line.trim_start().starts_with("#dbg_"));
    let strip = |line: &str| {
        let mut text = line.to_string();
        while let Some(at) = text.find(", !dbg !").or(text.find(" !dbg !")) {
            let end = text[at + 8..].find([',', ' ']).map_or(text.len(), |end| at + 8 + end);
            text.replace_range(at..end, "");
        }
        text + "\n"
    };
    lines.map(strip).collect()
}

/// `%12` becomes `%`.
fn without_numbers(text: &str) -> String {
    let mut parts = text.split('%');
    let first = parts.next().unwrap_or_default().to_string();
    parts.fold(first, |out, part| out + "%" + part.trim_start_matches(|c: char| c.is_ascii_digit()))
}

#[test]
fn debug_information_changes_no_code() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/run");
    let mut files: Vec<_> = std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()).collect();
    files.retain(|path| path.extension().is_some_and(|end| end == "crust"));
    assert!(files.len() > 5);
    let compare = |path: &std::path::PathBuf, profile| {
        let compiled = compile(&std::fs::read_to_string(path).unwrap(), profile);
        let [with, without] = [true, false].map(|debug| debug_ir(&compiled, profile, debug));
        assert!(with.contains("!DICompileUnit(") && !without.contains("!DI"));
        let (with, without) = (without_notes(&with), without_notes(&without));
        // LLVM numbers its own notes together with those for debuggers.
        let same = |text: &str| {
            let words = text.split_inclusive([' ', ',', '\n']);
            words.map(|word| if word.starts_with('!') { "!" } else { word }).collect::<String>()
        };
        let (with, without) = (same(&with), same(&without));
        if profile == Debug {
            // Only the addresses of parameters in memory are stored, which moves the numbers of all other values.
            let [with, without] = [&with, &without].map(|text| without_numbers(text));
            let mut rest = without.lines().peekable();
            for line in with.lines() {
                let is_new = matches!(line.trim(), "% = alloca ptr, align 8" | "store ptr %, ptr %, align 8");
                if rest.next_if_eq(&line).is_none() {
                    assert!(is_new, "{}: {line}, not {:?}", path.display(), rest.peek());
                }
            }
            assert_eq!(rest.next(), None);
            return;
        }
        let first = with.lines().zip(without.lines()).find(|(with, without)| with != without);
        assert_eq!((first, with.len()), (None, without.len()), "{}", path.display());
    };
    std::thread::scope(|scope| {
        for path in &files {
            for profile in [Debug, Dev, Release] {
                scope.spawn(move || compare(path, profile));
            }
        }
    });
}

/// The rules for one type, without the lines around them.
fn rules(compiled: &Compiled, name: &str) -> Vec<String> {
    let text = visualizers(&compiled.input());
    let start = format!("<Type Name=\"{name}\">\n");
    let rules = text.split_once(&start).unwrap_or_else(|| panic!("{name} is missing in:\n{text}")).1;
    let lines = rules.split_once("  </Type>").unwrap().0.lines();
    lines.map(|line| line.trim().replace("&quot;", "\"").replace("&lt;", "<")).collect()
}

#[test]
fn visual_studio_shows_enums_as_in_the_source() {
    let compiled = compile(SHAPES, Debug);
    let shape = [
        r#"<DisplayString Condition="(int)tag == 0">Dot</DisplayString>"#,
        r#"<DisplayString Condition="(int)tag == 1">Circle({Circle._0})</DisplayString>"#,
        r#"<DisplayString Condition="(int)tag == 2">Rect {{ w: {Rect.w}, h: {Rect.h} }}</DisplayString>"#,
        "<Expand>",
        r#"<ExpandedItem Condition="(int)tag == 1">Circle</ExpandedItem>"#,
        r#"<ExpandedItem Condition="(int)tag == 2">Rect</ExpandedItem>"#,
        "</Expand>",
    ];
    assert_eq!(rules(&compiled, "Shape"), shape);
    let link = [
        r#"<DisplayString Condition="Some._0 == 0">None</DisplayString>"#,
        r#"<DisplayString Condition="Some._0 != 0">Some({Some._0})</DisplayString>"#,
        "<Expand>",
        r#"<ExpandedItem Condition="Some._0 != 0">Some</ExpandedItem>"#,
        "</Expand>",
    ];
    assert_eq!(rules(&compiled, "Link"), link);
    // Debuggers know an enum without fields.
    assert!(!visualizers(&compiled.input()).contains("Kind"));
}

/// The pointer that is null can be deep inside.
#[test]
fn rules_find_the_pointer() {
    let source = "
        struct Pair { first: i32, both: (i32, [Text; 2]) }
        struct Text { size: i64, text: str }
        enum Only { One { count: i32, pair: Pair } }
        enum Maybe { Nothing, Just(i32, Only) }
        enum Many { Fields(i32, i32, i32, i32, i32), tag }
        fn main() { let maybe = Maybe::Nothing; let many = Many::tag; }";
    let compiled = compile(source, Debug);
    let want =
        r#"<DisplayString Condition="Just._1.One.pair.both._1[0].text.data == 0">Nothing</DisplayString>"#;
    assert_eq!(rules(&compiled, "Maybe")[0], want);
    assert_eq!(
        rules(&compiled, "Only")[0],
        "<DisplayString>One {{ count: {One.count}, pair: {One.pair} }}</DisplayString>"
    );
    let many = r#"<DisplayString Condition="(int)tag_ == 0">Fields({Fields._0}, {Fields._1}, {Fields._2}, {Fields._3}, ...)</DisplayString>"#;
    assert_eq!(rules(&compiled, "Many")[0], many);
}

/// Visual Studio ignores all rules of a type if one has a name that it can't read.
#[test]
fn names_that_are_words_of_cpp() {
    let source = "
        enum Step { Do { operator: i32, operator_: i32, class: bool }, new(i32), new_(i32) }
        enum union { None, delete(*const union) }
        fn main() { let step = Step::new(1); let other = union::None; }";
    let compiled = compile(source, Debug);
    let step = rules(&compiled, "Step");
    let want =
        "Do {{ operator: {Do.operator_}, operator_: {Do.operator__}, class: {Do.class_} }}</DisplayString>";
    assert!(step[0].ends_with(want), "{}", step[0]);
    assert!(step[1].ends_with(">new({new_._0})</DisplayString>"), "{}", step[1]);
    assert!(step[2].ends_with(">new_({new__._0})</DisplayString>"), "{}", step[2]);
    let other = rules(&compiled, "union_");
    assert_eq!(other[0], r#"<DisplayString Condition="delete_._0 == 0">None</DisplayString>"#);
    let ir = debug_ir(&compiled, Debug, true);
    for name in ["operator__", "operator_", "class_", "new__", "new_", "delete_"] {
        assert!(ir.contains(&format!("DW_TAG_member, name: \"{name}\"")), "{name}");
    }
}

#[test]
fn scopes_are_nested_up_to_a_limit() {
    // LLVM goes through all the scopes around each instruction, so the time would grow with the square of the length.
    let lets: String = (1..=2000).map(|index| format!("let x{index} = x{} ^ 1;\n", index - 1)).collect();
    let ir =
        debug_ir(&compile(&format!("fn main() -> i32 {{ let x0 = 1;\n{lets} x2000 }}"), Debug), Debug, true);
    assert_eq!(ir.matches("!DILexicalBlock(").count(), 500);
    assert_eq!(ir.matches("!DILocalVariable(").count(), 2001);
}

#[test]
fn loop_variables_have_debug_information() {
    let source = "fn g(n: i32) { }
        fn main() {
            for i in 0..3 {
                g(i);
            }
            for i in 0..=3 {
                g(i);
            }
            g(5);
        }";
    let ir = debug_ir(&compile(source, Debug), Debug, true);
    let found = positions(&ir, "main");
    let i = || vec!["i".to_string()];
    // A debugger stops at the head in every round.
    let want =
        [(3, vec![]), (4, i()), (3, vec![]), (6, vec![]), (7, i()), (6, vec![]), (9, vec![]), (10, vec![])];
    assert_eq!(found, want);
}

#[test]
fn the_end_of_a_function_has_all_variables() {
    let source = "fn twice(n: i32) -> i32 { n * 2 }
        fn main() {
            let a = twice(1);
            { let c = 5; }
            let b = twice(a);
        }";
    let ir = debug_ir(&compile(source, Debug), Debug, true);
    assert_eq!(positions(&ir, "main").last(), Some(&(6, vec!["b".to_string(), "a".to_string()])));
    let head = function(&ir, "main").lines().next().unwrap();
    assert!(head.contains(" #0 ") && ir.contains("attributes #0 = { nounwind uwtable }"), "{head}");
}

/// LLVM keeps equal descriptions only once. If two types become equal later, it frees one that is still needed.
#[test]
fn no_type_is_taken_for_another_one() {
    let source = "struct unit { }
        struct Holder { p: *const unit, q: *const (), wide: (unit, ()) }
        fn f(holder: Holder, a: *const unit, b: *const ()) { }
        fn main() { let both: ((), unit); f(Holder { p: 0 as *const unit, q: 0 as *const (), wide: (unit { }, ()) }, 0 as *const unit, 0 as *const ()); }";
    debug_ir(&compile(source, Release), Release, true);
    let ir = debug_ir(&compile(source, Debug), Debug, true);
    for name in ["unit", "tuple<>", "tuple<unit, tuple<>>", "tuple<tuple<>, unit>"] {
        let start = format!("!DICompositeType(tag: DW_TAG_structure_type, name: \"{name}\"");
        assert_eq!(ir.matches(&start).count(), 1, "{name}:\n{ir}");
    }
}

/// Neither the time nor the text may grow with the square of the source.
#[test]
fn rules_for_large_enums() {
    let variants: String = (0..20_000).map(|index| format!("V{index}(i32), ")).collect();
    let compiled = compile(&format!("enum E {{ {variants} }} fn main() {{ let e = E::V1(3); }}"), Debug);
    let start = std::time::Instant::now();
    assert_eq!(rules(&compiled, "E").len(), 40_002);
    let time = start.elapsed();
    assert!(time.as_secs() < 3, "{time:?}");

    // Each one has the pointer deeper inside.
    let chain: String = (1..600)
        .map(|index| format!("struct S{index} {{ x: S{} }} enum O{index} {{ N, Y(S{index}) }}\n", index - 1))
        .collect();
    let source = format!("struct S0 {{ p: *const i32 }}\n{chain} fn main() {{ let o = O1::N; }}");
    let compiled = compile(&source, Debug);
    assert_eq!(
        rules(&compiled, "O3")[0],
        r#"<DisplayString Condition="Y._0.x.x.x.p == 0">N</DisplayString>"#
    );
    let length = visualizers(&compiled.input()).len();
    assert!(length < 100_000, "{length}");
}

#[test]
fn long_names_are_cut_off() {
    let long = "Long".repeat(120);
    let source = format!("enum {long} {{ A(i32), B }} fn main() {{ let e = {long}::B; let t = (e, e); }}");
    let compiled = compile(&source, Debug);
    let ir = debug_ir(&compiled, Debug, true);
    // Visual Studio can read a name such as `LongLong<19>`.
    let start = &long[..100];
    let number = ir.split(&format!("name: \"{start}<")).nth(1).unwrap().split('>').next().unwrap();
    assert!(number.parse::<u32>().is_ok(), "{number}");
    assert_eq!(rules(&compiled, &format!("{start}&lt;{number}&gt;")).len(), 5);
    assert!(!ir.contains(&long));
}
