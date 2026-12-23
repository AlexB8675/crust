# Milestone 2a: Data and Pointers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Crust programs can use pointers, structs with methods, tuples, arrays, slices, text, enums, `match`, constants and global variables, and the aliasing rule makes them fast.

**Architecture:** Each task takes one feature through every stage, from the parser to a running program, so each ends with something that works. Three foundations carry the rest: types that contain other types (Task 2), MIR places such as `(*_1).x` (Task 3), and one description of how each type lies in memory (Task 4). Part 2b, [modules, projects and debugging](2026-12-23-milestone-2b-modules-and-debugging.md), builds on this one.

**Tech Stack:** As in milestone 1: Rust 1.100.1, `llvm-sys` 231, LLVM 23.1.7. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-22-crust-design.md`, sections 3.1–3.5, 3.7, 4, 5 and 6.

## Global Constraints

- Everything runs on stable Rust. `unsafe` is denied, except in `compiler/crust_codegen/src/llvm.rs`. Only `crust_codegen` uses LLVM.
- Items, expressions, types and blocks are stored in arrays and referred to by 32-bit ids.
- Invalid source never crashes the compiler. One mistake gives one error; a value whose type is unknown because of an earlier error causes no further errors.
- The same source always gives the same output. Never iterate a hash map to produce output.
- Every error has a code, the source line, the cause, and a suggested fix when there is an obvious one. Every code has a page in `docs/errors/` with a wrong and a right example, and a case in `tests/ui`.
- Each stage's page in `docs/compiler/` is updated in the task that changes the stage.
- LLVM functions never get `mustprogress`. LLVM is told that memory is read-only only when the compiler has proved it, never because of `*const`.
- Anything undefined that is not in section 5 of the spec is a bug in the compiler.
- Before every commit: `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`. All three must pass.
- Every commit message ends with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
- Work happens on branch `milestone-2a`. Nothing is pushed or merged without the owner's word.

### Reviews

Gemini reviews in adversarial mode while the work goes on, and once more over the whole branch at the end. A step marked **Review** means:

1. Commit, then run the `second-opinion` skill with `-Adversarial -Range "<commit before the piece>..HEAD"`, leaving out snapshots and `.stderr` files.
2. Check every finding against the code. A real one gets a test that fails first, then the fix, committed as `fix: …`.
3. Start the next task only when all real findings are fixed. Dropped findings go into the ledger with the reason.

## The language after this part

- **Items:** `struct P { x: f64, y: f64 }`, `struct Meters(f64);`, `struct Marker;`, `alias struct`, `enum Value { Null, Number(f64), Range { from: i32, to: i32 } }`, `impl P { … }`, `const N: usize = 4;`, `static TABLE: [u8; 2] = [1, 2];`, `static mut COUNT: i32 = 0;`. `pub` is accepted on items, fields and methods; it gets its meaning in part 2b.
- **Types:** `*T`, `*const T`, `*[T]`, `*const [T]`, `[T; N]`, `(T, U)`, `char`, `str`, names of structs and enums, `Self` inside `impl`.
- **`alias`:** `*alias T`, `*const alias T`, the same with slices, `alias str`, `alias Maybe` for an enum that is a pointer or null, `*alias self`, `*const alias self`. Only in the type of a parameter.
- **Literals:** `'a'`, `"text"`, `c"text"` (`*const u8`, ends in a zero byte). Escapes: `\n \r \t \0 \\ \' \"`, `\x41` up to `\x7f`, `\u{1f600}`. Text ends on its line; a `\` at the end of a line continues it on the next, without that line's leading spaces.
- **Expressions:** `a.b`, `a.0`, `a.f()`, `a[i]`, `&x`, `*p`, `[a, b]`, `[v; N]`, `(a, b)`, `P { x: 1.0, y }`, `Meters(1.0)`, `Value::Number(1.0)`, `P::new()`, `&a[i..j]` with either end left out, `match`, `if let`, `while let`, `panic!("text")`.
- **Patterns:** `_`, `name`, `mut name`, numbers, `-1`, `'a'`, `true`, `"text"`, names of constants, `'0'..='9'`, `(a, b)`, `P { x, y: 0.0, .. }`, `Value::Number(n)`, `&n`, `a | b`, and `if` guards on `match` arms. `let` takes any pattern that always matches.

### Choices the spec leaves open

These are mine and open to change. Each is cheap to change before it is built.

| Question | Choice | Why |
|---|---|---|
| Variant names | `Value::Null`; the short form needs `use Value::Null`, which comes in 2b | As in Rust. A plain name in a pattern that equals a variant of the matched type is an error, since it would silently match everything |
| Index type | `usize` for arrays and slices, `usize` or `isize` for pointers; literals adapt | As in Rust. `p[-1]` works |
| `p[i]` when `p` points to an array | The element `i` of that array, with a bounds check. Stepping over whole arrays is `*(p + i)`. Later the same for pointers to a `List` | In C it steps over arrays. There, `items[1]` on a pointer to a list would silently read past the list. **Differs from "as in C" in spec 3.2** |
| `&s[1..3]` on a `str` | Gives a `str`. Cutting a character in half panics | A `str` that isn't UTF-8 is undefined behaviour |
| `==` on `str` | Compares the text | Pointers compare addresses. Structs and enums get `==` with `derive(Eq)` |
| Methods on built-in types | Only `len()`, `as_ptr()`, `get_unchecked(i)`, and `as_bytes()` on `str`. `get_unchecked` gives a pointer to the element | The rest belongs to the standard library |
| A global `static` | Goes to read-only memory; writing to it through a cast is undefined behaviour 6 | Same rule as for constants |
| A `struct` literal in a condition | Needs parentheses, as in Rust | `if x == P { … }` can't be read otherwise |
| Overflow in a calculation with only constants | A compile-time error, as in Rust | It would panic or give a wrong value every time |

### Left out, and when it comes

`for`, `loop`, `break` with a value, labels, `size_of`, `==` on structs, `i128`, `u128` (3); `let … else`, slice patterns, `name @ pattern`, `..base` in struct literals (4); text with values in `panic!`, `assert!`, `fast_math` and with it fused multiply-add (5); function pointers (6). Milestone 3 also gives LLVM the hint that loop counters can't overflow, since `for` proves it. Optimizations on MIR beyond `simplify` wait until a measurement shows that LLVM misses something.

**No work needed:** the spec's faster calling convention. LLVM already uses `fastcc` for every Crust function in release builds (checked on 2026-12-23).

## Error codes

| Code | Meaning | Code | Meaning |
|---|---|---|---|
| E0002 | Now also `'` and `"` that aren't closed | E0314 | Struct literal or pattern without all fields, or with one twice |
| E0004 | Invalid character literal or escape | E0315 | Changed through a `*const` pointer |
| E0106 | `alias` where it has no meaning | E0316 | Address of a temporary value in a `let` |
| E0204 | Unknown macro | E0317 | Same variable passed to two pointers |
| E0310 | Not a constant value | E0318 | Type can't be passed to C |
| E0311 | No such field, method, function or variant | E0319 | Calculation that always fails |
| E0312 | Type contains itself, or is too large | E0320 | Name in a pattern looks like a variant |
| E0313 | Patterns don't cover every value | E0321 | Alternatives define different names |
| E0211 | `impl` for a type that isn't defined here | | |
| W0001 | `match` arm that is never reached | W0002 | Argument reached through another argument |

## Review Focus

1. **Overlap that the rules allow** (`x + change(&x)`, `p = P { x: p.y, y: p.x }`, `*p = *q` with `p == q`, `alias` parameters): release gives the same result as debug. Tests in Tasks 3, 4, 8 and 9.
2. **Types with odd sizes** (empty structs, `[T; 0]`, enums without variants, `()` in fields, arrays of several gigabytes): they work or give E0312, never a crash. Tests in Tasks 4, 5 and 6.
3. **Text beyond ASCII** (`'é'`, emoji, Windows line ends after a `\`, a slice through the middle of a character): right values, and a panic for the last one. Test in Task 5.
4. **Large and nested `match`** (1,000 arms, eight nested columns, the edges of `u64` and `i8`): checked quickly and correctly. Tests in Task 6.
5. **Things defined through themselves** (a struct in itself, constants in a circle, types nested 100,000 deep): one error each. Tests in Tasks 3, 4 and 7.

## File structure

```
compiler/
  crust_syntax/   src/lexer/{mod,numbers,text}.rs            split: text and characters get their own file
                  src/ast.rs   src/parser/{types,patterns}.rs  new
  crust_resolve/  src/lib.rs                                 structs, enums, constants, statics, macros
  crust_hir/      src/{hir,lower,print,verify}.rs  src/patterns.rs  new
  crust_typeck/   src/{types,infer,check}.rs
                  src/overlay.rs      new: types added while one function is checked
                  src/convert.rs      new: implicit conversions, automatic `*` and `&`
                  src/members.rs      new: fields, methods, built-in methods
                  src/layout.rs       new: size, alignment, field offsets, how values are passed
                  src/patterns.rs     new: types of patterns, coverage, unreachable arms
                  src/constants.rs    new: evaluates constants, finds calculations that always fail
                  src/overlap.rs      new: E0317 and W0002
  crust_mir/      src/mir.rs  src/build/{places,matches}.rs  new
                  src/origins.rs      new: which parameters a pointer can come from
  crust_codegen/  src/{function,calls,memory,aliasing,constants}.rs
docs/errors/  one page per new code       docs/undefined/  one page per entry in section 5 of the spec
tests/run/  tests/ui/  new programs, named in each task
```

---

### Task 1: Keywords and loose ends

**Files:**
- Modify: `crust_syntax/src/{token,lexer}.rs`, `crust_syntax/src/parser/{mod,items,statements,expressions,recovery}.rs`, `crust_resolve/src/lib.rs`, `crust_typeck/src/errors.rs`
- Test: the `tests` modules of these crates, `tests/ui/keywords.{crust,stderr}`

**Interfaces:**
- Produces: `TokenKind::{Alias, Const, Dyn, Enum, For, Impl, In, Loop, Match, Move, SelfValue, SelfType, Static, Struct, Super, Trait, Type, Use, Where, Underscore}`.

- [ ] **Step 1: Work on branch `milestone-2a`,** which already has this plan: `git switch milestone-2a`.
- [ ] **Step 2: Write the failing tests**

```rust
// crust_syntax
#[test] fn keywords_of_later_versions_are_reserved() {
    for word in ["alias","const","dyn","enum","for","impl","in","loop","match","move","self","Self","static","struct","super","trait","type","use","where"] {
        assert_eq!(codes(&format!("fn f() {{ let {word} = 1; }}")), [E0100], "{word}");
    }
    assert_eq!(help("fn f() { let match = 1; }"), "`match` is a keyword; use another name");
}
#[test] fn increment_is_one_error() {
    assert_eq!(codes("fn f() { let mut i = 0; i++; i--; }"), [E0100, E0100]);
    assert_eq!(help("fn f() { let mut i = 0; i++; }"), "write `i += 1`");
}
#[test] fn long_else_if_chains_give_one_error() { /* 3,000 links -> [E0105]; 1,500 -> [] */ }
// crust_resolve
#[test] fn underscore_is_not_a_name() {
    assert_eq!(codes("fn f(_: i32, _: i32) { let _ = 1; }"), []);
    assert_eq!(codes("fn f() { _; }"), [E0100]);
}
// crust_typeck
#[test] fn suggests_a_signed_type_for_negative_numbers() { assert_eq!(help("fn f() { -9223372036854775808; }"), "write `-9223372036854775808i64`"); }
```

- [ ] **Step 3: Run:** `cargo test -p crust_syntax -p crust_resolve -p crust_typeck`. Expected: the new tests fail.
- [ ] **Step 4: Implement.** `x - -1` and `- -1` stay valid: `++` and `--` are only reported after a value and before something that can't start one.
- [ ] **Step 5: Run again.** Expected: PASS.
- [ ] **Step 6: Commit:** `feat: reserve the remaining keywords and fix loose ends`. Remove the fixed entries from the known problems in `2026-12-23-milestone-1-decisions.md`.

---

### Task 2: Types that contain types

No new syntax yet. This prepares the type checker, and keeps function bodies independent of each other, so that part 2b can check them in parallel.

**Files:**
- Create: `crust_typeck/src/overlay.rs`
- Modify: `crust_typeck/src/{types,infer,check,errors}.rs` and every user of `Types::name`; `docs/compiler/typeck.md`

**Interfaces:**
- Produces:

```rust
pub enum Type { Int(IntType), Float(FloatType), Bool, Char, Str, Unit, Never, Error,
    Pointer { to: TypeId, mutable: bool }, Slice { of: TypeId, mutable: bool }, Array { of: TypeId, len: u64 },
    Tuple(ListId), Adt(AdtId), Variable(VariableId) }        // Copy; `Variable` only while a body is checked
impl Types { pub fn get(&self, id: TypeId) -> Type; pub fn intern(&mut self, ty: Type) -> TypeId;
    pub fn list(&self, id: ListId) -> &[TypeId]; pub fn intern_list(&mut self, items: &[TypeId]) -> ListId;
    pub fn name(&self, id: TypeId, names: &Interner) -> String;                    // `*const [u8]`
    pub fn absorb(&mut self, added: Added) -> Remap; }        // Remap: old id -> id in `Types`
/// Reads a shared `Types` and keeps new types to itself. Its ids start where the shared ones end.
pub struct Overlay<'a>;  impl Overlay<'_> { /* get, intern, list, intern_list, name */ pub fn finish(self) -> Added; }
pub(crate) struct Inference<'a> { pub types: Overlay<'a>, /* variables */ }
impl Inference<'_> { pub fn fresh(&mut self, kind: Kind) -> TypeId; pub fn look(&mut self, ty: TypeId) -> Look;
    pub fn unify(&mut self, a: TypeId, b: TypeId) -> bool; pub fn finish(&mut self, ty: TypeId) -> Option<TypeId>; }
```

`AdtId` (a struct or an enum) is defined in `crust_resolve` next to `FnId`.

- [ ] **Step 1: Write the failing tests** in `infer.rs` and `overlay.rs`, building types by hand

```rust
#[test] fn unify_goes_through_compound_types() { /* (?a, *?b) with (i32, *u8): a is i32, b is u8 */ }
#[test] fn pointers_of_different_kinds_are_different() { /* *i32 with *const i32 -> false */ }
#[test] fn a_type_never_contains_itself() { /* ?a with *?a -> false, and `finish` ends */ }
#[test] fn a_failed_unify_leaves_no_trace() { /* (?a, i32) with (u8, bool) -> false, ?a still open */ }
#[test] fn added_types_get_the_same_ids_whatever_the_order_of_work() { /* two overlays, absorbed in function order */ }
```

- [ ] **Step 2: Run:** `cargo test -p crust_typeck`. Expected: FAIL.
- [ ] **Step 3: Implement.** `Ty` disappears; everything is a `TypeId`. Type variables are interned like other types. `unify` records what it binds, so that a failure can undo it. Recursion is bounded by `MAX_DEPTH`, which the parser guarantees for written types.
- [ ] **Step 4: Run the whole workspace.** Expected: PASS, with no change to any snapshot or `.stderr` file.
- [ ] **Step 5: Measure:** `cargo test --release -p crust_driver --test speed -- --ignored --nocapture`. Expected: 100,000 lines stay under 0.4 s (0.25–0.32 s before).
- [ ] **Step 6: Update `typeck.md` and commit:** `refactor: let types contain other types`
- [ ] **Step 7: Review** Tasks 1 and 2 together.

---

### Task 3: Pointers

**Files:**
- Create: `crust_syntax/src/parser/types.rs`, `crust_typeck/src/convert.rs`, `crust_mir/src/build/places.rs`, `crust_codegen/src/memory.rs`, `tests/run/{pointers,pointer_order}.crust`, `tests/ui/{pointers,addresses}.crust`
- Modify: every stage from the parser to code generation, `crust_mir/src/init_check.rs`; pages for E0315, E0316; `docs/compiler/{hir,typeck,mir,codegen}.md`

**Interfaces:**
- Produces:

```rust
// ast and hir: TypeExpr::Pointer { mutable, to }, ExprKind::{AddressOf(e), Deref(e), Index { base, index }}
// crust_typeck
pub struct Adjustment { pub derefs: u32, pub address: Option<bool /* mutable */>, pub convert: Option<Convert> }
pub enum Convert { ToConst, ArrayToSlice }
pub struct BodyTypes { pub exprs, pub locals, pub adjustments: FxHashMap<ExprId, Adjustment> }   // only looked up, never iterated
// crust_mir
pub struct Place { pub slot: Slot, pub path: Path }          // Copy; `Path` is a range in `Body::projections`
pub enum Projection { Deref, Field(u32), Index(Slot), Variant(u32) }          // Copy; the last three arrive with Tasks 4 to 6
pub enum Operand { Copy(Place), Int(i128, TypeId), Float(f64, TypeId), Bool(bool), Unit }
pub enum Rvalue { /* as before */ AddressOf(Place), Offset { pointer: Operand, by: Operand }, Distance(Operand, Operand) }
impl Body { pub fn place_type(&self, place: Place, types: &Types) -> TypeId; }
// StatementKind::Assign and TerminatorKind::Call have a `Place` as target. A place prints as `(*_1).x`, `(*_1)[_2]`.
```

- [ ] **Step 1: Write the failing tests for types**

```rust
#[test] fn pointer_types() {
    for (src, name, want) in [
        ("fn f() { let mut a = 1; let p = &a; }", "p", "*i32"),
        ("fn f() { let a = 1u8; let p = &a; }", "p", "*const u8"),
        ("fn f(p: **const i32) { let q = &**p; }", "q", "*const i32"),
        ("fn f(p: *i32, c: bool) { let a = 1; let q = if c { p } else { &a }; }", "q", "*const i32"),
        ("fn f(p: *i32, q: *const i32) { let d = p - q; }", "d", "isize"),
        ("fn f(p: *u8) { let mut n = 0; n = p[1]; }", "n", "u8"),
    ] { assert_eq!(type_of(src, name), want, "{src}"); }
}
#[test] fn pointer_errors() {
    for (src, want) in [
        ("fn f(p: *const i32) { *p = 1; }", vec![E0315]),
        ("fn g(p: *i32) { } fn f() { let a = 1; g(&a); }", vec![E0300]),            // help: write `let mut a`
        ("fn f(p: *const i32) -> *i32 { p }", vec![E0300]),                          // help: convert it with `p as *i32`
        ("fn f(p: *i32) -> *const i32 { p }", vec![]),
        ("fn f(p: *i32) -> *i64 { p }", vec![E0300]), ("fn f(p: *i32) -> *i64 { p as *i64 }", vec![]),
        ("fn f(n: usize) -> *u8 { n as *u8 }", vec![]), ("fn f(n: i32) -> *u8 { n as *u8 }", vec![E0306]),
        ("fn f(a: i32) { *a; }", vec![E0305]), ("fn f(p: *i32) { p * 2; }", vec![E0305]),
        ("fn f(p: *i32, i: i32) { p[i]; }", vec![E0300]),                            // help: convert it with `i as isize`
        ("fn f() { let p = &(1 + 2); }", vec![E0316]), ("fn f() { let p = { &(1 + 2) }; }", vec![E0316]),
        ("fn g(p: *const i32) { } fn f() { g(&(1 + 2)); }", vec![]),
        ("fn f() { let x: i32; let p = &x; }", vec![E0303]),
        ("extern \"C\" { fn g(p: *i32) -> *const u8; }", vec![]),
    ] { assert_eq!(codes(src), want, "{src}"); }
}
#[test] fn deeply_nested_types() { /* 100,000 `*` before `i32` -> [E0105] */ }
```

- [ ] **Step 2: Write the failing tests for MIR and code**

```rust
#[test] fn writes_through_a_pointer() { assert!(mir("fn f(p: *i32) { *p = 1; }", RELEASE).contains("(*_1) = 1_i32;")); }
#[test] fn a_call_can_change_an_earlier_operand() {
    // `x + change(&x)` and `*p + change(p)` copy the left side before the call
    // Task 5 adds `a[i] + { i = 100; 0 }` with an `a` that can't change: checked and read with the old `i`
}
#[test] fn pointer_loops_vectorize() {
    let src = "fn sum(p: *const i32, n: usize) -> i32 { let mut t = 0; let mut i = 0usize; while i < n { t += p[i]; i += 1; } t } …";
    assert!(ir(src, Release).contains("<8 x i32>"));
}
#[test] fn checks_need_little_memory() { /* 30,000 variables without a value in one function: checked in under 2 s; peak of the bit sets under 50 MB, by counting words */ }
```

`tests/run/pointers.crust` checks: swapping through pointers, walking memory from C's `malloc`, pointers to pointers, `p += 1`, `p[-1]`, comparing, `p - q`, a pointer to `usize` and back. `pointer_order.crust` checks that the right side of an assignment runs before the place, and operands left to right when a call changes them.

- [ ] **Step 3: Run:** `cargo test --workspace`. Expected: the new tests fail.
- [ ] **Step 4: Implement parsing and types.**
  - `&` and `*` bind like `-x`. `&&x` before a value is two `&`.
  - Mutability of `&place`: that of the last pointer on the way, or of the variable if there is none.
  - Implicit conversions happen where a type is expected: `let` with a type, arguments, results, assigned values, later also fields and elements. If two branches differ only in `const`, the result is `*const`.
  - E0316 covers the value of a `let` and what flows into it: the last expression of a block, branches of `if` and `match`, parts of struct, tuple and array literals.
- [ ] **Step 5: Implement MIR.**
  - `contains_assignment` becomes `may_write`: an assignment or a call. An operand is copied before the ones after it run if they may write and it is a variable that can change or whose address is taken, or goes through a pointer. A place never holds an index that can still change: a variable used as an index is copied first, and the bounds check uses the same copy. The verifier checks this.
  - `p[i]` is `Offset`, then `Deref`; when `p` points to an array, it is `Deref`, then `Index` (Task 5). Writes to parts of a variable without a value are E0303.
  - `check_initialized` works on 1,024 variables at a time, which bounds its memory.
- [ ] **Step 6: Implement code generation.** `Offset` is an `inbounds` address calculation (undefined behaviour 2). Parameters and results of Crust functions get `noundef` if they are numbers, `bool`, `char`, `*T`, slices or `str`, and pointers among these also get `nonnull` (3 and 4). This goes by the type as written, never by how a struct or enum is passed, because an enum that uses null can be null, or have parts without a value. They never get `dereferenceable`, because pointers may dangle, nor `readonly`.
- [ ] **Step 7: Run again.** Expected: PASS.
- [ ] **Step 8: Write the pages and commit:** `feat: add pointers`
- [ ] **Step 9: Review.**

---

### Task 4: Structs, tuples and methods

**Files:**
- Create: `crust_typeck/src/{members,layout}.rs`, `crust_codegen/src/calls.rs`, `tests/run/{structs,methods,large_values}.crust`, `tests/ui/{fields,methods,sizes,c_types}.crust`
- Modify: every stage; pages for E0211, E0311, E0312, E0314, E0318

**Interfaces:**
- Produces:

```rust
// ast: Item::{Struct(StructItem), Impl(ImplItem)}, FnItem::receiver: Option<Receiver>, ExprKind::{Field { base, name }, MethodCall { base, name, args },
//      Path(Path), StructLiteral { path, fields }, Tuple(Vec<Expr>)}; Path { segments: Vec<Ident> } replaces ExprKind::Name
// crust_resolve: Resolution::{Local, Fn, Adt(AdtId), Error}, Resolutions::adts
// hir: ExprKind::{Field, MethodCall, TypeMember { ty: TypeRef, name: Ident }, Construct { adt, variant: u32, fields: Vec<(u32, ExprId)> }, Tuple}
//      hir::Function::owner: Option<AdtId>    // printed and compiled as `Point::length`
// crust_typeck
pub struct Adt { pub name: Ident, pub kind: AdtKind, pub is_alias: bool, pub variants: Vec<Variant> }   // a struct has one variant
pub enum AdtKind { Struct, Enum }
pub struct Variant { pub name: Ident, pub shape: Shape, pub fields: Vec<Field> }  pub enum Shape { Unit, Tuple, Named }
pub struct Field { pub name: Symbol, pub ty: TypeId, pub span: Span }             // `0`, `1`, … in tuples
impl Types { pub fn adt(&self, id: AdtId) -> &Adt; }
// crust_typeck::layout
pub struct Layout { pub size: u64, pub align: u64, pub value: ValueKind, pub variants: Vec<Vec<u64>>, pub tag: Tag, pub never_null: Option<u64> }
pub enum ValueKind { Nothing, Scalar(Scalar), Pair(Scalar, Scalar, u64 /* offset of the second */), Memory }
pub enum Scalar { Int(u32), Float(u32), Bool, Pointer }
pub enum Tag { None, Number { offset: u64, bits: u32 }, NullPointer { offset: u64, empty: u32 } }
impl Layouts { pub fn compute(types: &Types) -> Layouts; pub fn of(&self, ty: TypeId) -> &Layout; }
```

- [ ] **Step 1: Write the failing tests for types**

```rust
#[test] fn struct_errors() {
    let p = "struct P { x: f64, y: f64 } impl P { fn sum(*const self) -> f64 { self.x + self.y } fn grow(*self) { self.x += 1.0; } fn new() -> Self { P { x: 0.0, y: 0.0 } } }";
    for (body, want) in [
        ("let p = P { x: 1.0, y: 2.0 }; p.sum(); (&&p).sum(); P::new().sum();", vec![]),
        ("let mut p = P::new(); p.grow(); p.x = 3.0; (&p).y = 1.0;", vec![]),
        ("let p = P::new(); p.grow();", vec![E0307]), ("let p = P::new(); p.x = 1.0;", vec![E0307]),
        ("let p = P::new(); let q: *const P = &p; q.grow();", vec![E0315]),
        ("P { x: 1.0 };", vec![E0314]), ("P { x: 1.0, x: 2.0, y: 0.0 };", vec![E0314]), ("P { x: 1.0, y: 1.0, z: 1.0 };", vec![E0311]),
        ("P::new().z;", vec![E0311]), ("P::nothing();", vec![E0311]), ("P::new().sum;", vec![E0311]),          // help: call it with `sum()`
        ("P::sum(&P::new());", vec![]), ("let t = (1, 2.0, true); t.0 + 1; t.3;", vec![E0311]),
        ("if P::new() == P { x: 1.0, y: 1.0 } { }", vec![E0100]),                                                 // help: parentheses
    ] { assert_eq!(codes(&format!("{p} fn f() {{ {body} }}")), want, "{body}"); }
    assert_eq!(codes("struct A { b: B } struct B { a: A }"), [E0312]);
    assert_eq!(codes("struct A { next: *A }"), []);
    assert_eq!(codes("impl i32 { fn f(self) { } }"), [E0211]);
    assert_eq!(codes("struct A { x: i32 } extern \"C\" { fn g(a: A, p: *A) -> (i32, i32); }"), [E0318, E0318]);
}
```

- [ ] **Step 2: Write the failing tests for layout and calls**

```rust
#[test] fn fields_are_ordered_by_alignment() {
    // { a: u8, b: u64, c: u16 } -> size 16, align 8, offsets b 0, c 8, a 10. (u8, u32) -> size 8. Empty struct -> size 0, align 1, Nothing
}
#[test] fn how_values_are_passed() {
    // Meters(f64) -> Scalar(Float(64)); { x: f64, y: f64 } -> Pair; { p: Meters, e: () } -> Scalar; three numbers -> Memory
}
#[test] fn large_results_use_the_callers_memory() { /* IR of a function that returns three f64: `void` with `sret`, and the argument by pointer to a copy */ }
```

`tests/run/structs.crust`: nested structs, copies are independent, fields through several pointers, tuples, `p = P { x: p.y, y: p.x }` in `let` and in assignments. `methods.crust`: all three receivers, chained calls, a method that calls another. `large_values.crust`: 64-byte structs as arguments and results, `x = f(x)`, a callee that changes its copy through a pointer, results used directly as arguments, recursion.

- [ ] **Step 3: Run:** `cargo test --workspace`. Expected: the new tests fail.
- [ ] **Step 4: Implement the front end.** Member lookup starts at the type itself, then follows pointers one at a time; at each step a field or method with that name ends the search. A method that takes a pointer gets the address of the value automatically. `Type::name` for functions is resolved in the type checker, because milestone 3 needs types there. After a `.`, the lexer reads whole numbers only, so `t.0.1` works. To and from C go only numbers, `bool`, pointers to one value, and `()`; everything else is E0318, slices, `str` and `char` included once Task 5 adds them.
- [ ] **Step 5: Implement `layout.rs`.**
  - Fields in order of falling alignment, ties in source order.
  - Kind of a struct or tuple: `Nothing` if no field has content; that field's kind if one has; `Pair` if two have and both are `Scalar`; otherwise `Memory`.
  - `never_null` is the place of a pointer that is always there and never null: a pointer itself, a slice, `str`, a struct or tuple with such a field, an array of them with at least one element. Nothing else has one.
  - A type larger than 2,147,483,647 bytes is E0312.
- [ ] **Step 6: Implement MIR and code generation.**
  - Structs, tuples, arrays and enums of every kind, `Pair` included, are built field by field only in a new variable, a temporary or the function's result. For any other target they are built in a temporary and copied, which keeps `p = P { x: p.y, … }` right.
  - `Memory` arguments are passed as `noalias` pointers to a copy. `Memory` results go through an `sret` pointer: directly into the target if it is a variable whose address is never taken, otherwise into a temporary.
  - LLVM sees memory as bytes: `[N x i8]` with an alignment, and offsets from the layout. Copies use `memcpy`, or `memmove` when source and target can be the same (`*p = *q`).
- [ ] **Step 7: Run again.** Expected: PASS.
- [ ] **Step 8: Write the pages and commit:** `feat: add structs, tuples and methods`
- [ ] **Step 9: Review.**

---

### Task 5: Arrays, slices, characters, text and `panic!`

**Files:**
- Create: `crust_syntax/src/lexer/text.rs` (and split the lexer), `tests/run/{arrays,slices,text,panic,index_out_of_range,slice_out_of_range,inside_a_character}.crust`, `tests/ui/{characters_and_text,arrays,macros}.crust`
- Modify: every stage, `crust_codegen/src/runtime.rs`; pages for E0002, E0004, E0204

**Interfaces:**
- Produces:

```rust
// tokens: Char(char), Str(Symbol), CStr(Symbol), DotDot, DotDotEqual
// hir: ExprKind::{Char(char), Str(Symbol), CStr(Symbol), Array(Vec<ExprId>), Repeat { value, len }, Slice { base, from: Option<_>, to: Option<_> }, Panic(Symbol)}
//      `Slice` is `&base[from..to]`. A range anywhere else is E0100 with the help "write `&a[1..3]`"
pub enum Builtin { Len, AsPtr, AsBytes, GetUnchecked }                          // crust_typeck::members
// mir: Projection::Index(Slot); Operand::{Char, Str, CStr}; Rvalue::{Slice { pointer, len }, Len(Operand), TextEqual(Operand, Operand), Repeat(Operand, u64)}
//      TerminatorKind::Panic(Symbol)
pub enum PanicKind { /* as before */ Index { index: Operand, len: Operand }, SliceEnd { end: Operand, len: Operand },
    SliceOrder { from: Operand, to: Operand }, InsideCharacter { at: Operand, len: Operand } }
// runtime: crust_rt.panic_numbers(text, len, number, text, len, number), crust_rt.text_equal, crust_rt.is_char_start
```

Messages: `index 5 is out of bounds for length 3`, `range end 9 is out of bounds for length 3`, `range start 5 is after its end 2`, `byte 1 is inside a character of a text with 6 bytes`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn characters_and_text() {
    assert_eq!(kinds(r#"'a' '\n' '\u{e9}' 'é' "a\"b" c"x""#).1, []);
    assert_eq!(codes(r#"'' 'ab' '\q' "\xff" "\u{d800}""#), [E0004; 5]);
    assert_eq!(codes("fn f() { let a = \"abc; }\nfn g() { }"), [E0002]);       // the next line is read normally
    // "ab\<CR><LF>   cd" -> "abcd"; "ab\<LF>cd" -> "abcd"
}
#[test] fn array_and_text_errors() {
    for (src, want) in [
        ("fn g(s: *const [i32]) { } fn f() { let a = [1, 2, 3]; g(&a); g(&a[1..]); g(&[4, 5]); }", vec![]),
        ("fn g(s: *[i32]) { } fn f() { let a = [1, 2]; g(&a); }", vec![E0300]),
        ("fn f() { let a = [1, true]; }", vec![E0300]), ("fn f() { let a = []; }", vec![E0304]),
        ("fn f() { let a: [i32; 3] = [1, 2]; }", vec![E0300]), ("fn f() { let s = &[1, 2][0..1]; }", vec![E0316]),
        ("fn f(s: str) { s.len(); s.as_bytes()[0]; s == \"a\"; &s[1..]; }", vec![]), ("fn f(s: str) { s[0]; }", vec![E0305]),   // help: s.as_bytes()[0]
        ("fn f() { 'a' as u32; 97u8 as char; }", vec![]), ("fn f() { 97u32 as char; }", vec![E0306]),
        ("fn f() -> i32 { panic!(\"no\") }", vec![]), ("fn f() { print!(\"a\"); }", vec![E0204]), ("fn f() { panic!(\"{}\", 1); }", vec![E0100]),
        ("fn f() { let a: [u8; 3000000000]; }", vec![E0312]),
    ] { assert_eq!(codes(src), want, "{src}"); }
}
#[test] fn slices_are_two_values() { /* IR: `fn f(s: *const [i32])` takes `ptr` and `i64`, and a loop to `s.len()` contains `<8 x i32>` */ }
#[test] fn a_loop_to_the_length_has_no_bounds_check() { /* `while i < s.len() { t += s[i]; … }` in release: no call to crust_rt.panic_numbers */ }
#[test] fn huge_variables_do_not_crash() { /* three `[u8; 1500000000]` in one function compile */ }
```

`tests/run/arrays.crust`: nested arrays, copies, `[0; 1000]`, `[T; 0]`, arrays in structs, `a[i] = a[j]`. `slices.crust`: from arrays, pointers (`&p[0..n]`) and slices, empty ones, writing through them, `get_unchecked`. `text.crust`: length in bytes of `"é😀"`, `==`, slices, `c""` passed to C's `puts`. `a[i]` through a pointer to an array. The four failing programs check exit code 101 and the messages above; their indexes come from a function, since a constant one is a compile-time error after Task 7.

- [ ] **Step 2: Run:** `cargo test --workspace`. Expected: the new tests fail.
- [ ] **Step 3: Implement.**
  - Bounds: `index < len` as unsigned numbers. A slice checks `from <= to`, then `to <= len`; on a pointer only the first, and the end must be given. On a `str` both ends must also be the start of a character or the end of the text.
  - `Repeat` uses `memset` when every byte is the same, otherwise a loop.
  - `*[T; N]` converts to `*[T]` and `*const [T]` where a slice is expected.
  - The runtime prints numbers with C's `_ui64toa`. All of it stays in `runtime.rs`, so Linux needs changes only there.
  - `panic!` takes one text without `{` or `}`; the help says that values come with formatted printing. An unknown macro is reported once and its brackets are skipped.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Write the pages and commit:** `feat: add arrays, slices, text and panic!`
- [ ] **Step 6: Review.**

---

### Task 6: Enums and `match`

**Files:**
- Create: `crust_syntax/src/parser/patterns.rs`, `crust_hir/src/patterns.rs`, `crust_typeck/src/patterns.rs`, `crust_mir/src/build/matches.rs`, `tests/run/{enums,matches,optional_pointer}.crust`, `tests/ui/{patterns,coverage,never_reached}.crust`
- Modify: every stage; `crust_diagnostics` and `crust_driver` for warnings; pages for E0313, E0320, E0321, W0001

**Interfaces:**
- Produces:

```rust
// crust_diagnostics
pub enum Severity { Error, Warning }  impl Code { pub fn severity(self) -> Severity; }      // codes with `W` are warnings
impl Diagnostic { pub fn warning(code: Code, span: Span, message: impl Into<String>) -> Self; }
// `Diagnostics::has_errors` ignores warnings. Output ends with `1 error, 2 warnings`. Warnings never change the exit code.
// hir
pub struct Pattern { pub kind: PatternKind, pub span: Span }
pub enum PatternKind { Any, Bind(LocalId), Literal(ExprId), Range(ExprId, ExprId), Pointer(Box<Pattern>), Tuple { fields: Vec<(u32, Pattern)>, .. },
    Adt { adt: AdtId, variant: u32, fields: Vec<(u32, Pattern)> }, Or(Vec<Pattern>), Error }
// ExprKind::{Match { value, arms: Vec<Arm> }, Let { pattern, init }}; Arm { pattern, guard: Option<ExprId>, body }
// `if let` and `while let` become `Match`
// crust_mir
// TerminatorKind::Switch { value: Operand, cases: Vec<(i128, BlockId)>, otherwise: BlockId }
// StatementKind::SetVariant { target: Place, variant: u32 }, Rvalue::VariantOf(Place), Projection::Variant(u32)
```

- [ ] **Step 1: Write the failing tests for patterns.** `V` is `enum V { Null, Number(f64), Pair { a: i32, b: i32 } }`.

```rust
#[test] fn binding_follows_what_is_matched() {
    // `match v { V::Number(n) => … }`: v: V gives n: f64; v: *V gives *f64; v: *const V gives *const f64
    // `V::Number(&n)` on a *V gives f64; `V::Number(mut n)` on a *V is E0300 (help: `&n` copies)
}
#[test] fn coverage() {
    for (arms, want) in [
        ("V::Null => 1, V::Number(_) => 2, V::Pair { .. } => 3", vec![]),
        ("V::Null => 1, V::Number(_) => 2", vec![E0313]),                                  // "`V::Pair { .. }` is not covered"
        ("V::Null => 1, V::Pair { a: 0, .. } => 2, V::Number(_) => 3", vec![E0313]),       // "`V::Pair { a: -2147483648..=-1, .. }`"
        ("V::Null if true => 1, _ => 2", vec![]), ("V::Null if true => 1, V::Number(_) | V::Pair { .. } => 2", vec![E0313]),
        ("_ => 1, V::Null => 2", vec![W0001]), ("Null => 1", vec![E0320]), ("V::Number(a) | V::Null => 1, _ => 2", vec![E0321]),
        ("V::Nothing => 1, _ => 2", vec![E0311]), ("V::Number => 1, _ => 2", vec![E0314]), ("V::Number(a, b) => 1, _ => 2", vec![E0301]),
    ] { /* codes of `fn f(v: V) -> i32 { match v { … } }` */ }
    assert_eq!(codes("fn f(n: u8) -> i32 { match n { 0..=99 => 1, 100..=255 => 2 } }"), []);
    assert_eq!(codes("fn f(n: i8) -> i32 { match n { -128..=0 => 1, 2..=127 => 2 } }"), [E0313]);      // "`1` is not covered"
    assert_eq!(codes("fn f(n: u64) -> i32 { match n { 0 => 1, 1..=18446744073709551615 => 2 } }"), []);
    assert_eq!(codes("fn f(v: V) { let V::Number(n) = v; }"), [E0313]);
}
#[test] fn large_matches_stay_fast() { /* 1,000 arms on i32; 8 columns of enums with 6 variants: each checked in under 100 ms, MIR blocks at most 4 per pattern node */ }
```

- [ ] **Step 2: Write the failing tests for layout and code**

```rust
#[test] fn enum_layout() {
    // V -> size 16, align 8, tag 8 bits at 0. { A, B } -> size 1, Scalar(Int(8)). No variants -> Nothing. 300 variants -> tag 16 bits
    // enum Maybe { None, Some(*i32) } -> size 8, Tag::NullPointer { offset: 0, empty: 0 }. With `str` or a struct holding a pointer: size unchanged
    // { A, B([*i32; 0]) } and { A, B(Maybe) } -> a tag. { Only(i32) } -> size 4, no tag
}
#[test] fn a_match_on_an_enum_is_one_switch() { /* MIR of V: one `switch`, no `if` */ }
```

`tests/run/enums.crust`: all shapes, enums in structs and arrays, methods on enums, `*self` matched and changed in place, recursive types through pointers. `matches.crust`: every pattern in the language section, guards that fail and continue below, `match` as a value, `if let … else`, `while let`, text patterns, order of evaluation, and guards that change the matched value: `match v { V::Number(_) if clear(v) => 1, V::Number(n) => 2, _ => 3 }` with a `clear` that writes `V::Null` and returns `false` gives 3. Overlapping ranges: `match (7, 2) { (0..=10, 1) => 1, (5..=15, 2) => 2, _ => 3 }` gives 2. `optional_pointer.crust`: `Maybe` passed to and returned from Crust and C functions (`realloc`, checked against null).

- [ ] **Step 3: Run:** `cargo test --workspace`. Expected: the new tests fail.
- [ ] **Step 4: Implement patterns and coverage.**
  - Coverage uses Maranget's usefulness algorithm, with numbers split into the ranges that the patterns mention. An arm without a guard that matches everything settles coverage at once. Otherwise, after 1,000,000 steps, it stops with E0313 and the help to add `_`; arms not looked at by then get no W0001.
  - An arm is unreachable (W0001) if no value gets to it. Guards never count as covering.
- [ ] **Step 5: Implement MIR.** Take the rows from the top. Pick the first test of the first row: a `switch` over variants or single values, or a range, which is yes or no. Send every following row to the one branch it can match in, up to the first row that could match in more than one: it doesn't have this test, or its range overlaps the tested one or a value of the `switch` without being equal to it. Rows from there on are tried when a branch fails. So each row is placed once and the code stays linear in the size of the patterns. Each arm's body is built once. The matched value is evaluated once, and a variable or a place behind a pointer is matched where it lies.
  - Alternatives at the top of an arm become rows of their own. Inside a pattern, alternatives without names share one `switch` case list; others are tried in turn and meet in one block that goes on with the row.
  - If the arm has a guard, each combination of alternatives that defines names becomes a row, because, as in Rust, the guard is tried for each: `((x, _) | (_, x),) if x > 5` matches `((0, 9),)` with 9. More than 256 combinations in one arm are E0105, with the help to split the arm.
  - A guard that could change the matched value (`may_write`, with the rule for operands from Task 3) ends the group: nothing learned before it is used for the rows below, which are tested afresh. If the change leaves no row that fits, the program panics with `the matched value changed during the match`. This panic is only built behind such guards.
- [ ] **Step 6: Implement layout.** The tag comes first, in the smallest unsigned type that fits; fields follow by rising alignment. An enum with one variant has no tag and is laid out like a struct.
  - With exactly two variants, one without content and one with a `never_null` place, null there stands for the empty one. Such an enum has no `never_null` of its own, so `enum Outer { A, B(Maybe) }` gets a tag.
  - Kind: `Scalar` for a tag alone, the kind of the fields when null is used, `Memory` for all others. Milestone 3 measures whether `Option<i32>` as a result needs more.
  - A **nullable pointer** is an enum that uses null around exactly one `*T`, slice or `str`. It never gets `nonnull`. Around a `*T`, it may also be passed to C.
- [ ] **Step 7: Run again.** Expected: PASS.
- [ ] **Step 8: Write the pages and commit:** `feat: add enums and match`
- [ ] **Step 9: Review.**

---

### Task 7: Constants and global variables

**Files:**
- Create: `crust_typeck/src/constants.rs`, `crust_codegen/src/constants.rs`, `tests/run/{constants,globals}.crust`, `tests/ui/{constants,always_fails}.crust`
- Modify: every stage; pages for E0310, E0319

**Interfaces:**
- Produces:

```rust
// crust_resolve: ConstId, StaticId, Resolution::{Const(ConstId), Static(StaticId)}
// hir: Program::{consts, statics}: IdVec<_, Global { name: Ident, mutable: bool, ty: TypeRef, body: Body }>; array lengths are a Body too
pub enum ConstValue { Int(i128), Float(f64), Bool(bool), Char(char), Str(Symbol), CStr(Symbol), Unit,
    Aggregate { variant: u32, fields: Vec<ConstValue> }, Address { of: StaticId, path: Vec<u32> } }      // crust_typeck
pub struct Typed { /* as before */ pub consts: IdVec<ConstId, (TypeId, ConstValue)>, pub statics: IdVec<StaticId, (TypeId, ConstValue)> }
// mir: Operand::Const(ConstId), Rvalue::AddressOfStatic(StaticId)
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn constant_errors() {
    for (src, want) in [
        ("const N: usize = 2 + 2; const A: [i32; N] = [7; N]; fn f(a: *[u8; N * 2]) { }", vec![]),
        ("const A: usize = B; const B: usize = A;", vec![E0310]), ("const A: [u8; A.len()] = [0];", vec![E0310]),
        ("fn g() -> i32 { 1 } const A: i32 = g();", vec![E0310]), ("static mut X: i32 = 1; const A: i32 = X;", vec![E0310]),
        ("static mut X: i32 = 1; static P: *i32 = &X;", vec![]), ("static X: i32 = 1; fn f() { X = 2; }", vec![E0307]),
        ("const A: u8 = 255 + 1;", vec![E0319]), ("const A: i32 = 1;  fn f() { A = 2; }", vec![E0100]),
        ("fn f() { 1 << 40; }", vec![E0319]), ("fn f() { 1u64 << 40; }", vec![]), ("fn f() { 200u8 + 100; }", vec![E0319]),
        ("fn f() { 1 / 0; }", vec![E0319]), ("fn f() { let a = [1, 2]; a[2]; }", vec![E0319]), ("fn f() { (1 << 40) as u64; }", vec![E0319]),
        ("const MAX: i32 = 9; fn f(n: i32) -> bool { match n { MAX => true, _ => false } }", vec![]),
    ] { assert_eq!(codes(src), want, "{src}"); }
    assert_eq!(help("fn f() { (1 << 40) as u64; }"), "write `1u64 << 40`");
}
#[test] fn constants_calculate_like_programs() { /* 2,000 random constant expressions: the evaluator and the compiled debug program agree, or both fail */ }
```

`tests/run/globals.crust`: counters, a table in a `static`, a list of static nodes that point to each other, changes through pointers. `constants.crust`: every kind of value, in arrays, patterns and lengths.

- [ ] **Step 2: Run:** `cargo test --workspace`. Expected: the new tests fail.
- [ ] **Step 3: Implement.** Constants are checked and evaluated when first needed; one that is needed while it is being evaluated is E0310 and shows the circle. The arithmetic is the one in spec 3.7 with overflow checks, in one place, also used to find calculations that always fail inside functions. The evaluator only looks at each expression once. Statics become internal LLVM globals, `constant` unless `mut`; those nobody uses are left out.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Write the pages and commit:** `feat: add constants and global variables`
- [ ] **Step 6: Review.**

---

### Task 8: The aliasing rule

A mistake here shows up only as a wrong result in some release build. So it gets a second review by an Opus agent, besides Gemini's.

**Files:**
- Create: `crust_mir/src/origins.rs`, `crust_codegen/src/aliasing.rs`, `crust_typeck/src/overlap.rs`, `tests/run/aliasing.crust`, `tests/ui/{aliasing,alias_misplaced}.crust`
- Modify: parser, HIR and types for `alias`, `crust_codegen/src/lib.rs`, `crust_driver/src/cli.rs`; pages for E0106, E0317, W0002; `docs/compiler/{mir,codegen}.md`

**Interfaces:**
- Produces:

```rust
pub struct Signature { pub params: Vec<TypeId>, pub alias: Vec<bool>, pub ret: TypeId }      // `alias` is no part of the type
// crust_mir::origins
pub struct Origin { pub params: BitSet, pub elsewhere: bool }          // where a pointer can come from
pub struct Summary { pub escapes: BitSet, pub returns: BitSet }         // parameters that the function lets escape, or can return
pub fn summaries(program: &Program, types: &Types) -> IdVec<FnId, Summary>;
impl Origins { pub fn compute(body: &Body, summaries: &IdVec<FnId, Summary>, types: &Types) -> Origins; pub fn of_access(&self, place: Place) -> Option<Origin>; }  // None: a local variable
// crust_codegen: Options::assume_alias: bool (command line: --assume-alias)
```

- [ ] **Step 1: Write the failing tests for origins.** Bodies come from source text; `origins(src)` lists the origin of each access in order. `p`, `q` are parameters.

```rust
#[test] fn origins_of_pointers() {
    // *p -> {p}.  let r = p + 1; *r -> {p}.  let r = if c { p } else { q }; *r -> {p, q}.  p.next.value -> {elsewhere}
    // HOLD = p; *HOLD -> {p, elsewhere}.  c(p); p.next.value -> {p, elsewhere} with `c` from C
    // let r = same(q); *r -> {q, elsewhere} with `fn same(q: *N) -> *N { q }`.  p.count(); p.next.value -> {elsewhere} with a `count` that only reads
    // `fn get(s: S) -> *i32 { s.a }`: let r = get(S { a: q }); *r -> {q, elsewhere}
    // two functions that call each other and store nothing: nothing escapes. If one of them stores its parameter: it escapes through both
    // let r = *(&q); *r -> {q, elsewhere}
    // let n = p as usize; *(n as *i32) -> {p, elsewhere}.  let mut r = q; let rr = &r; *rr = p; *r -> {p, q, elsewhere}
    // struct S { a: *i32 }: let s = S { a: p }; *s.a -> {p}.  a parameter s: S -> *s.a is {s}, which counts as {elsewhere} for the metadata
    // match maybe { Maybe::Some(r) => *r } with maybe a parameter -> {maybe}
}
```

- [ ] **Step 2: Write the failing tests for generated code**

```rust
#[test] fn without_alias_parameters_are_noalias() { /* debug IR of `fn add(a: *i32, b: *const [i32])`: both pointers `noalias`, no scopes */ }
#[test] fn with_alias_there_are_scopes() { /* `fn grow_all(self: *Canvas, by: *alias Circle)`: no `noalias` on either; one scope declaration for self; accesses through `by` have no metadata */ }
#[test] fn alias_costs_little() { /* release IR of grow_all from spec 6.6: the length is loaded once and the loop contains `<4 x double>`; the same when it reads `by.radius()` and `self.len()` through methods */ }
#[test] fn assume_alias_removes_everything() { /* neither `noalias` on pointers nor scopes */ }
#[test] fn alias_structs() { /* `alias struct Node`: `*Node`, `*[Node]` and pointers to a struct, tuple, array or enum containing a Node by value count as `alias`; pointers to a struct holding `*Node` don't. A nullable pointer to a Node does too */ }
#[test] fn nullable_pointers_follow_the_rule_too() { /* `m: Maybe` and an enum around `str` get `noalias` without `nonnull`; `m: alias Maybe` gets a scopeless access like any `alias` parameter */ }
```

`tests/run/aliasing.crust` holds every row of the table in spec 4.2 with `alias` where the table says, plus a function that is inlined into a loop, where one round's written parameter is the next round's read one. Callbacks are stood in for by a function that changes the object through a `static mut` pointer.

- [ ] **Step 3: Write the failing tests for the safeguards**

```rust
#[test] fn overlapping_arguments() {
    // fn swap(a: *i32, b: *i32), fn dot(a: *const V, b: *const V), fn add(a: *V, b: *const V), and `free`, the same as `swap` with `*alias`
    for (call, want) in [
        ("swap(&x, &x)", vec![E0317]), ("swap(p, p)", vec![E0317]), ("swap(&v.x, &v.y)", vec![]), ("swap(&a[0], &a[1])", vec![]), ("swap(&a[0], &a[0])", vec![E0317]),
        ("swap(&a[i], &a[j])", vec![]), ("dot(&v, &v)", vec![]), ("add(&v, &v)", vec![E0317]), ("free(&x, &x)", vec![]), ("v.absorb(&v)", vec![E0317]),
        ("canvas.grow_all(canvas.selected)", vec![W0002]), ("canvas.grow_all_alias(canvas.selected)", vec![]),
    ] { /* … */ }
    for src in ["fn f(p: *i32) -> *alias i32 { p }", "struct S { a: *alias i32 }", "fn f(q: *i32) { let p: *alias i32 = q; }", "fn f(a: alias i32) { }"] { assert_eq!(codes(src), [E0106]); }
}
```

- [ ] **Step 4: Run:** `cargo test --workspace`. Expected: the new tests fail.
- [ ] **Step 5: Implement `origins.rs`.** One set per slot, for the whole function, whatever the order of statements; repeat until nothing changes, which takes at most one round per copy in a chain.
  - Every parameter starts with itself, whatever its type, so that summaries see `fn get(w: W) -> *i32 { w.p }` return its argument. For the metadata in Step 6, a parameter that isn't a pointer parameter counts as `elsewhere`. Copies, `Offset`, conversions and the address of a part of `*p` keep the origin. A struct, array, tuple or enum in a slot has one origin for all pointers in it.
  - A parameter has **escaped** if a value with its origin was written to memory, converted to a number, held at any time by a variable whose address is taken (the parameter's own variable included), or passed to a call that lets it escape: every C function, and Crust functions according to their `Summary`.
  - Summaries start with nothing and are recomputed for the callers of every function whose summary grew, until none does. This also settles functions that call each other.
  - Loaded pointers, numbers turned into pointers and variables whose address is taken: `elsewhere` plus every escaped parameter, plus their own origin in the last case. Call results: the same, plus the arguments that the callee can return.
  - The address of a variable or a `static`: `elsewhere`.
- [ ] **Step 6: Implement `aliasing.rs`.**
  - Pointer parameters are `*T`, slices, `str` and nullable pointers. `alias` directly before a type is for the last two; before any other type it is E0106, and the type counts as written without it.
  - No parameter with `alias`: every pointer parameter gets `noalias`.
  - Otherwise no pointer parameter gets `noalias`. Each one without `alias` has a scope, named by text (`crust.NAME`, `crust.NAME: 2`), declared with `llvm.experimental.noalias.scope.decl` at the start of the function.
  - A load or store with origin `o` gets `!alias.scope` with the scopes of `o` if `o` consists only of parameters without `alias`, and `!noalias` with the scopes of all parameters not in `o`, unless `o` contains an `alias` parameter: then it gets neither.
  - A copy from memory to memory combines both sides. `!noalias`: only the scopes that both sides would have. `!alias.scope`: the scopes of both sides together, but only if both sides have some; if one side has none, the copy has none. A local variable or a `static` counts as `elsewhere`, so it has none. Test: `*p = G; G.a = 99;` keeps its order.
  - Calls get no metadata. `sret` pointers and pointers to copies are always `noalias`, since they are memory that nobody else knows.
- [ ] **Step 7: Implement `overlap.rs`.** Compare the pointer arguments of a call, the receiver included, in pairs where neither is `alias` and at least one is not `const`. Write each as a variable followed by fields, `*` and constant indexes. Equal, or one the beginning of the other: E0317. If one argument is a pointer loaded through the other: W0002. An index that isn't constant: no message. Both helps name the parameter to mark with `alias`.
- [ ] **Step 8: Run again.** Expected: PASS.
- [ ] **Step 9: Write the pages and commit:** `feat: add the aliasing rule`
- [ ] **Step 10: Review** by Gemini. Then an Opus agent reviews `origins.rs` and `aliasing.rs` alone, with sections 4 and 6.6 of the spec and Steps 5 and 6, and the task to find a program that follows the rule and is compiled wrongly.

---

### Task 9: Generated programs, speed and documentation

**Files:**
- Create: `crust_driver/tests/aliasing.rs`, `docs/undefined/*.md`
- Modify: `crust_driver/tests/{results,robustness,speed}.rs`, `docs/compiler/overview.md`, `README.md`

- [ ] **Step 1: Extend `results.rs`.** The random functions also use structs, tuples, arrays, slices, enums, `match`, constants and pointers. Where the two languages differ, the writer uses marks that are replaced for each: `*T` / `*mut T`, `&x` / `&raw mut x`, `p[i]` / `*p.add(i)`, and `unsafe` around Rust's bodies.
- [ ] **Step 2: Write `aliasing.rs`.** Random functions with two to four pointer parameters, `alias` on some, reading and writing through all of them, through copies, loaded pointers and a global, in loops, through nullable pointers, and calling each other, also recursively. Calls follow the rule: parameters without `alias` get objects that nothing else reaches; the others get anything, overlaps included. Rust's raw pointers have no such rule, so `rustc`'s result is the right one.
- [ ] **Step 3: Run both** for 3,000 functions each, in debug and release. Expected: all results agree. Then make sure that the test can fail: give `noalias` to all parameters in a scratch build; the aliasing test must report wrong results. Undo the change.
- [ ] **Step 4: Extend `robustness.rs`** with random edits of `tests/run/{structs,matches,aliasing}.crust` and random programs with the new syntax. Expected: no panic, and `mir::verify` accepts every program.
- [ ] **Step 5: Extend `speed.rs`:** the generated lines include structs, methods, `match` and arrays. Expected: 100,000 lines in under one second, and less than 2.3 times the time for 50,000.
- [ ] **Step 6: Write `docs/undefined/`,** one page for each of the nine entries in section 5: an example, the symptom, how to avoid it. The aliasing page has the table of spec 4.2. Update the overview and the README. The overview's example gets a struct and a `match`.
- [ ] **Step 7: Run everything and commit:** `test: compare data and aliasing with Rust`
- [ ] **Step 8: Final review.** Gemini, adversarial, over `main..milestone-2a`, in several runs if the diff is over 500,000 characters, with the Review Focus above as the question. Fix real findings test first. Then write `2026-12-23-milestone-2a-decisions.md` in the form of milestone 1's, and ask the owner about merging.

---

## Spec coverage

| Spec | Where |
|---|---|
| 3.1 Evaluation order; address of a temporary | Task 3 (moves and destructors: milestone 4) |
| 3.2 Pointers | Tasks 3, 4 (`.` through pointers), 6 (null as the empty variant) |
| 3.3 Types | Tasks 4, 5, 7 (`String`: 4; `repr`: 5; 128-bit numbers: 3) |
| 3.4 Structs with methods, enums | Tasks 4, 6 |
| 3.5 Patterns | Task 6 (loops: milestone 3) |
| 3.7 Panics, bounds checks | Tasks 5, 7 |
| 3.9 `panic!` | Task 5, without values |
| 4 Aliasing | Task 8; `dyn`, `Drop` and closures come with those features |
| 5 Undefined behaviour | Task 9 |
| 6.3 Printers, verifiers, pages, snapshots | Every task |
| 6.6 Slices as two values, metadata, cold panics | Tasks 5, 8 |
| 7 Aliasing tests, run tests, error tests | Tasks 3–9 |
| 9 Modules, debug information | [Part 2b](2026-12-23-milestone-2b-modules-and-debugging.md) |
