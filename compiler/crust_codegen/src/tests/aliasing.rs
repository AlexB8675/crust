//! What LLVM is told about the aliasing rule.

use super::*;

const CANVAS: &str = "
    extern \"C\" { fn canvas() -> *Canvas; }
    struct Circle { x: f64, y: f64, r: f64, id: i64 }
    struct Canvas { items: *[Circle], selected: *Circle }
    impl Circle { fn radius(*const self) -> f64 { self.r } }
    impl Canvas { fn len(*const self) -> usize { self.items.len() } }";

/// The IR of a function `f`, with these parameters and this body, that is called once.
fn code(items: &str, params: &str, body: &str, args: &str, profile: Profile) -> String {
    let source =
        format!("{CANVAS} {items} fn f({params}) {{ {body} }} fn main() {{ let c = canvas(); f({args}); }}");
    ir(&source, profile)
}

/// The parameters of `f`, as LLVM sees them.
fn head(items: &str, params: &str, args: &str) -> String {
    let ir = code(items, params, "", args, Debug);
    let line = function(&ir, "f").lines().next().unwrap().to_string();
    line[line.find("@crust.f(").unwrap() + 9..line.rfind(')').unwrap()].into()
}

#[test]
fn without_alias_parameters_are_noalias() {
    let text =
        code("", "a: *i64, b: *const [Circle]", "*a = b[0].id;", "&c.items[0].id, &c.items[1..]", Debug);
    let f = function(&text, "f");
    assert_contains(f, &["(ptr noalias noundef nonnull %0, ptr noalias noundef nonnull %1, i64 noundef %2)"]);
    assert!(!text.contains("scope"), "{text}");
}

#[test]
fn with_alias_there_are_scopes() {
    let text = code(
        "",
        "c: *Canvas, by: *alias Circle",
        "c.selected = &c.items[1]; by.r = 1.0; c.items[0].r = 2.0;",
        "c, c.selected",
        Debug,
    );
    let f = function(&text, "f");
    assert_contains(f, &["(ptr noundef nonnull %0, ptr noundef nonnull %1)"]);
    let line =
        |part: &str| f.lines().find(|line| line.contains(part)).unwrap_or_else(|| panic!("{part}: {text}"));
    // One scope, for `c`.
    assert_eq!(f.matches("llvm.experimental.noalias.scope.decl").count(), 1, "{f}");
    let list = line("scope.decl").split("metadata ").nth(1).unwrap().trim_end_matches(')');
    assert_contains(
        &text,
        &[&format!("{list} = !{{!"), "!\"crust.f: c\"}", "!\"crust.f\"}", "= distinct !{"],
    );
    // `by` can be in the canvas, so its accesses promise nothing.
    let by = line("store double 1.0");
    assert!(!by.contains("noalias") && !by.contains("alias.scope"), "{by}");
    // The circles aren't in the memory that `c` leads to.
    assert_contains(line("store double 2.0"), &[&format!("!noalias {list}")]);
    assert!(!line("store double 2.0").contains("alias.scope"));
    let through_c: Vec<_> = f.lines().filter(|line| line.contains(&format!("!alias.scope {list}"))).collect();
    // Writing `c.selected`, reading the two parts of `c.items`, and its length for the check.
    assert!(through_c.len() >= 3 && through_c.iter().all(|line| !line.contains("!noalias")), "{f}");
}

#[test]
fn alias_costs_little() {
    let lengths = [("self.items.len()", "by.r"), ("self.len()", "by.radius()"), ("self.limited()", "by.r")];
    for (len, radius) in lengths {
        let grow = format!(
            "impl Canvas {{ fn limited(*const self) -> usize {{ let n = self.items.len(); if n < 99 {{ n }} else {{ 99 }} }}
            fn grow_all(*self, by: *alias Circle) {{
                let mut i = 0;
                while i < {len} {{ self.items[i].r += {radius}; i += 1; }}
            }} }}"
        );
        let text = ir(
            &format!("{CANVAS} {grow} fn main() {{ let c = canvas(); c.grow_all(c.selected); }}"),
            Release,
        );
        assert_contains(&text, &["<4 x double>"]);
        assert!(!text.contains("crust_rt.panic"), "{text}");
        // The length lies after the pointer to the circles.
        let (length, loops) = (text.matches("load i64").count(), text.find("br i1").unwrap());
        assert!(length == 1 && text.find("load i64").unwrap() < loops, "{len}: {text}");
    }
}

#[test]
fn calls_say_which_memory_they_use() {
    let items = "
        static mut COUNT: i64 = 0;
        fn read(c: *const Circle) -> i64 { c.id }
        fn count(c: *const Circle) -> i64 { COUNT += 1; c.id }
        fn moved(c: Circle) -> Circle { c }";
    let text = code(
        items,
        "a: *Circle, b: *Circle, other: *alias Circle",
        "read(a); read(b); count(a); read(other); *a = moved(*a); read(&a.y as *Circle); moved(*other);",
        "c.selected, c.selected + 1, c.selected",
        Debug,
    );
    let f = function(&text, "f");
    let calls = |name: &str| -> Vec<(bool, bool)> {
        let calls =
            f.lines().filter(|line| line.contains(&format!("@crust.{name}(")) && line.contains("call"));
        calls.map(|line| (line.contains("!alias.scope"), line.contains("!noalias"))).collect()
    };
    assert_eq!(calls("read"), [(true, true), (true, true), (false, false), (true, true)], "{f}");
    // It also uses a global variable, but not `b`.
    assert_eq!(calls("count"), [(false, true)], "{f}");
    // The argument is a copy, and the result goes to a new place first.
    assert_eq!(calls("moved"), [(false, true), (false, true)], "{f}");
}

/// A pointer that is made from a number could be based on either parameter for LLVM, whichever the source says. What gets
/// to memory can be read as a number there.
#[test]
fn pointers_that_can_become_numbers_have_scopes() {
    let items = "fn number(p: *i64) -> usize { p as usize }
        static mut NUMBER: i64 = 0; static mut HOLD: *i64 = &NUMBER;";
    for (body, is_number) in [
        ("*a = *b;", false),
        ("if a == b { *a = 1; }", false),
        ("*a = a as usize as i64;", true),
        ("*a = (b - a) as i64;", true),
        ("*a = number(b) as i64;", true),
        ("HOLD = a;", true),
        ("let mut at = a; **(&at) = 1;", true),
        ("let at = [a, b]; *at[0] = 1;", false),
    ] {
        let text = code(items, "a: *i64, b: *i64", body, "&c.items[0].id, &c.items[1].id", Debug);
        let f = function(&text, "f");
        assert_eq!(f.matches("ptr noalias").count(), if is_number { 0 } else { 2 }, "{body}: {f}");
        assert_eq!(f.contains("scope.decl"), is_number, "{body}: {f}");
    }
}

/// Scopes are only right for one call, so they are gone before functions are copied into others.
#[test]
fn scopes_end_before_functions_are_copied() {
    let items = "extern \"C\" { fn number() -> i64; }";
    let body = "let mut i = 0; while i < number() { a.id += b.id; i += number(); }";
    let args = "c.selected, c.selected + 1";
    let debug = code(items, "a: *Circle, b: *alias Circle", body, args, Debug);
    assert_contains(&debug, &["scope.decl", "!alias.scope", "noinline", "\"disable-tail-calls\"=\"true\""]);
    let release = code(items, "a: *Circle, b: *alias Circle", body, args, Release);
    for gone in ["scope", "!noalias", "noinline", "disable-tail-calls", "@crust.f("] {
        assert!(!release.contains(gone), "{gone}: {release}");
    }
}

#[test]
fn assume_alias_removes_everything() {
    let source = format!(
        "{CANVAS} fn f(a: *i64, b: *i64) {{ *a = *b; }} fn g(a: *i64, b: *alias i64) {{ *a = *b; }}
        fn main() {{ let c = canvas(); f(&c.items[0].id, &c.items[1].id); g(&c.items[0].id, &c.items[1].id); }}"
    );
    let ir = |assume_alias| {
        let options = Options { assume_alias, ..options(Debug) };
        emit_ir(&compile(&source, Debug).input(), &options).unwrap()
    };
    assert_contains(&ir(false), &["ptr noalias", "!alias.scope", "!noalias", "scope.decl"]);
    assert!(!ir(true).contains("alias"), "{}", ir(true));
}

#[test]
fn alias_structs() {
    let items = "alias struct Node { next: *Node } struct Tree { root: Node } struct Holder { first: *Node }
        enum Maybe { None, Some(*Node) }
        static mut NODE: Node = Node { next: 0 as *Node };";
    for (ty, arg) in [
        ("*Node", "&NODE"),
        ("*Tree", "0 as *Tree"),
        ("*(i32, Node)", "0 as *(i32, Node)"),
        ("*[Node; 2]", "0 as *[Node; 2]"),
        ("Maybe", "Maybe::None"),
    ] {
        let head = head(items, &format!("n: {ty}"), arg);
        assert!(!head.contains("noalias"), "{ty}: {head}");
    }
    for (ty, arg) in [("*Holder", "0 as *Holder"), ("**Node", "0 as **Node")] {
        assert_contains(&head(items, &format!("n: {ty}"), arg), &["noalias"]);
    }
}

#[test]
fn what_counts_as_a_pointer_parameter() {
    let items = "enum Maybe { None, Some(*i64) } enum Text { None, Some(str) } struct W(*i64); struct Two(*i64, i64);";
    for (ty, arg, want) in [
        ("*i64", "0 as *i64", "ptr noalias noundef nonnull %0"),
        ("str", "\"a\"", "ptr noalias noundef nonnull %0, i64 noundef %1"),
        ("*[i64]", "&c.items[0].id as *[i64; 1] as *[i64]", "ptr noalias noundef nonnull %0, i64 noundef %1"),
        ("Maybe", "Maybe::None", "ptr noalias noundef %0"),
        ("Text", "Text::None", "ptr noalias noundef %0, i64 %1"),
        ("W", "W(0 as *i64)", "ptr noundef nonnull %0"),
        ("Two", "Two(0 as *i64, 1)", "ptr noundef nonnull %0, i64 noundef %1"),
        ("(str, ())", "(\"a\", ())", "ptr noundef nonnull %0, i64 noundef %1"),
    ] {
        assert_eq!(head(items, &format!("p: {ty}"), arg), want, "{ty}");
    }
}

#[test]
fn a_nullable_pointer_can_have_an_alias() {
    let text = code(
        "enum Maybe { None, Some(*i64) }",
        "p: *i64, m: alias Maybe",
        "match m { Maybe::Some(q) => *q = 1, Maybe::None => { } } *p = 2;",
        "&c.selected.id, Maybe::None",
        Debug,
    );
    let f = function(&text, "f");
    let line = |part: &str| f.lines().find(|line| line.contains(part)).unwrap();
    assert!(!line("store i64 1").contains('!'), "{f}");
    assert_contains(line("store i64 2"), &["!alias.scope"]);
}

#[test]
fn copies_say_only_what_is_true_for_both_places() {
    let text = code(
        "static mut G: Circle = Circle { x: 0.0, y: 0.0, r: 0.0, id: 0 };",
        "p: *Circle, q: *Circle, r: *Circle, other: *alias Circle",
        "*p = G; *p = *q; *p = *other; let v = *p; *q = v; *r = Circle { x: 1.0, y: 2.0, r: 3.0, id: 4 };",
        "c.selected, c.selected + 1, c.selected + 2, c.selected",
        Debug,
    );
    let f = function(&text, "f");
    let copies = f.lines().filter(|line| line.contains("llvm.memmove"));
    let copies: Vec<_> =
        copies.map(|line| (line.contains("!alias.scope"), line.contains("!noalias"))).collect();
    // `G` is in no scope, `p` and `q` share `r` as what they aren't, and `other` can be anything.
    assert_eq!(copies[..4], [(false, true), (true, true), (false, false), (false, true)], "{f}");
}
