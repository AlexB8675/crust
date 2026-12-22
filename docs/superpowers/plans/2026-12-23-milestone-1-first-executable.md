# Milestone 1: First Executable Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `crust run sum.crust` compiles a small Crust program through every compiler stage and runs the resulting `.exe`, in debug and release.

**Architecture:** A Cargo workspace with one crate per stage. Each stage is a function from the previous stage's data to its own, reporting problems into a shared `Diagnostics` and never stopping at the first one. AST, HIR and MIR each have a printer, a verifier where they have invariants, and snapshot tests. Only `crust_codegen` touches LLVM.

**Tech Stack:** Rust 1.100.1 (edition 2024), `llvm-sys` 231, LLVM 23.1.7 (`LLVM-C.dll`), `find-msvc-tools` 0.1.18, `clap` 4.6, `rustc-hash` 2.1, `insta` 1.49 (tests), `tempfile` 3.27 (tests).

**Spec:** `docs/superpowers/specs/2026-12-22-crust-design.md`

## Global Constraints

- Everything runs on stable Rust 1.100.1, pinned in `rust-toolchain.toml`.
- `unsafe` is denied across the workspace, except in `compiler/crust_codegen/src/llvm.rs`.
- `crust_codegen` is the only crate that uses LLVM.
- Names are interned; items, expressions, types and blocks are stored in arrays and referred to by 32-bit ids.
- Every name and span carries an `ExpansionId` from the start, even though expansion does nothing yet.
- Invalid source never crashes the compiler. A value whose type is unknown because of an earlier error causes no further errors.
- The same source always gives the same output. Never iterate a hash map to produce output.
- Every error has a code, the source line, the cause, and a suggested fix when there is an obvious one.
- Each stage gets a page in `docs/compiler/`: purpose, data structures, invariants, algorithms with their cost, and a worked example.
- LLVM functions never get the `mustprogress` attribute, because loops that never end are allowed.
- Before every commit: `cargo fmt --all`, then `cargo clippy --workspace --all-targets -- -D warnings`, then `cargo test --workspace`. All three must pass.
- Every commit message ends with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

## Language subset

The spec fixes the full language. This milestone accepts exactly this part; anything else is a syntax error (E0100).

- **Items:** `fn`, optionally `pub`; `extern "C" { fn name(p: T) -> T; }`.
- **Types:** `i8 i16 i32 i64 isize u8 u16 u32 u64 usize f32 f64 bool ()`.
- **Statements:** `let`, `let mut`, with optional type and optional value; expression statements. `if`, `while` and blocks need no `;` after them.
- **Expressions:** integer literals (`42`, `1_000`, `0xff`, `0b101`, `0o17`, suffix `42u8`), float literals (`1.5`, `2e10`, suffix `1.5f32`), `true`, `false`, names, calls, parentheses, blocks with a tail value, `if`/`else`, `while`, `break`, `continue`, `return`, `-x`, `!x`, `x as T`, `=`, and `+= -= *= /= %= &= |= ^= <<= >>=`.
- **Precedence, tightest first:** calls; unary; `as`; `* / %`; `+ -`; `<< >>`; `&`; `^`; `|`; `== != < <= > >=` (cannot be chained); `&&`; `||`; assignment (right to left).
- **Comments:** `//` and nested `/* */`.
- **Entry point:** `fn main()` or `fn main() -> i32`. The returned value is the exit code; `()` gives 0.

**Arithmetic** (spec 3.7): `+ - *` and unary `-` panic on overflow in debug and wrap in release. Shifting by the type's width or more panics in debug and uses the low bits in release; the right side may be any integer type. `/` and `%` panic in every build on a zero divisor and on the smallest integer divided by -1. Float to integer clamps, and NaN becomes 0. Literals default to `i32` and `f64`.

**Panics** print `panic at <path>:<line>:<column>: <message>` to stderr and exit with code 101.

## Error codes

| Code | Meaning | Code | Meaning |
|---|---|---|---|
| E0001 | Unknown character | E0203 | `break` or `continue` outside a loop |
| E0002 | Unterminated comment | E0205 | No `main` function |
| E0003 | Invalid number | E0206 | Wrong signature for `main` |
| E0100 | Unexpected token | E0300 | Types don't match |
| E0101 | Missing `;` | E0301 | Wrong number of arguments |
| E0102 | Unclosed bracket | E0303 | Variable used before it has a value |
| E0103 | Chained comparison | E0304 | Type can't be worked out |
| E0105 | Nested too deeply | E0305 | Operator doesn't work on this type |
| E0200 | Unknown name | E0306 | Conversion not allowed |
| E0201 | Name defined twice | E0307 | Variable can't be changed |
| E0202 | Unknown type | E0308 | Number doesn't fit its type |
| | | E0309 | Not a function |

E0302 stays reserved for "used after move" (milestone 4).

## Sample program

`tests/run/sum.crust`, used by several tasks:

```
extern "C" {
    fn putchar(c: i32) -> i32;
}

fn sum_to(n: i32) -> i32 {
    let mut total = 0;
    let mut i = 1;
    while i <= n {
        total += i;
        i += 1;
    }
    total
}

fn main() -> i32 {
    putchar(79);
    sum_to(8) + 6
}
```

It prints `O` and exits with 42.

## Review Focus

1. **Files from Windows editors** (CRLF, a byte-order mark, tabs, non-ASCII text in comments): no false errors, and the error marker sits under the right character. Tests in Tasks 1 and 2.
2. **Extremely nested or long expressions** (generated code, `((((…`, 5,000 terms joined by `+`): an E0105 error, never a crash. Tests in Tasks 3 and 11.
3. **The edges of number types** (`-2147483648`, `-128i8`, `18446744073709551615u64`, `300u8`): the smallest and largest values are accepted, anything beyond is E0308. Test in Task 6.
4. **Empty files, or files without `main`:** `check` accepts them, `build` and `run` give E0205. Test in Task 10.
5. **Paths with spaces or accents, and an output `.exe` that is still running:** the first works, the second gives a clear message naming the file. Tests in Task 10.

## File structure

```
Cargo.toml  rust-toolchain.toml  .gitignore
compiler/
  crust_source/       src/{lib,span,source_map,interner,id_vec}.rs
  crust_diagnostics/  src/{lib,diagnostic,render,codes}.rs
  crust_syntax/       src/{lib,token,lexer,ast,parser/{mod,items,statements,expressions,recovery},print}.rs
  crust_expand/       src/lib.rs
  crust_resolve/      src/{lib,scopes,suggest}.rs
  crust_hir/          src/{lib,hir,lower,print,verify}.rs
  crust_typeck/       src/{lib,types,infer,check}.rs
  crust_mir/          src/{lib,mir,print,graph,verify,simplify,init_check,build/{mod,expressions,arithmetic}}.rs
  crust_mono/         src/lib.rs
  crust_codegen/      build.rs  src/{lib,llvm,function,runtime}.rs
  crust_driver/       src/{main,lib,cli,pipeline,link}.rs  tests/{ui,run,robustness}.rs
docs/compiler/  one page per stage, plus overview.md
docs/errors/    one page per error code
tests/ui/       *.crust with the expected *.stderr
tests/run/      *.crust with the expected result in header comments
```

---

### Task 1: Workspace, sources and diagnostics

**Files:**
- Create: root files, `compiler/crust_source/`, `compiler/crust_diagnostics/`, `docs/compiler/{source,diagnostics}.md`, `docs/errors/*.md`

**Interfaces:**
- Produces, in `crust_source`:

```rust
pub struct FileId(u32);  pub struct Symbol(u32);  pub struct ExpansionId(u32); // ROOT = 0
pub struct Span { pub file: FileId, pub start: u32, pub end: u32, pub expansion: ExpansionId } // byte offsets
impl Span { pub fn to(self, end: Span) -> Span; }
pub struct Ident { pub name: Symbol, pub span: Span }
pub struct Location { pub line: u32, pub column: u32 }                 // from 1; columns count characters
impl SourceMap {
    pub fn add(&mut self, path: PathBuf, text: String) -> FileId;      // drops a leading byte-order mark
    pub fn text(&self, file: FileId) -> &str;
    pub fn path(&self, file: FileId) -> &Path;
    pub fn location(&self, file: FileId, offset: u32) -> Location;     // binary search over line starts
    pub fn line_text(&self, file: FileId, line: u32) -> &str;          // without \r or \n
}
impl Interner { pub fn intern(&mut self, text: &str) -> Symbol; pub fn get(&self, symbol: Symbol) -> &str; }
pub struct IdVec<I, T>;   // Vec indexed by an id type: push -> I, Index<I>, iter_enumerated, len
define_id!(pub struct ExampleId);   // u32 newtype: Copy, Eq, Ord, Hash, Debug
```

- Produces, in `crust_diagnostics`:

```rust
pub struct Label { pub span: Span, pub text: String }
pub struct Diagnostic { pub code: Code, pub message: String, pub primary: Label, pub secondary: Vec<Label>, pub help: Option<String> }
impl Diagnostic {
    pub fn error(code: Code, span: Span, message: impl Into<String>) -> Self;
    pub fn label(self, text: impl Into<String>) -> Self;               // text under the primary marker
    pub fn also(self, span: Span, text: impl Into<String>) -> Self;
    pub fn help(self, text: impl Into<String>) -> Self;
}
impl Diagnostics { pub fn push(&mut self, d: Diagnostic); pub fn has_errors(&self) -> bool; pub fn into_sorted(self) -> Vec<Diagnostic>; } // by file, offset, code
pub enum Code { E0001, /* every code in the table */ }
impl Code { pub const ALL: &[Code]; pub fn as_str(self) -> &'static str; pub fn explanation(self) -> &'static str; } // include_str! of docs/errors
pub fn render(d: &Diagnostic, sources: &SourceMap) -> String;
```

- [ ] **Step 1: Create the repository and workspace**

`git init -b main`. `.gitignore` holds `/target` and `build/`. `rust-toolchain.toml` pins `channel = "1.100.1"` with `rustfmt` and `clippy`. The workspace sets `unsafe_code = "deny"` and `clippy::all = "warn"`, inherited by every crate. Commit the spec and this plan first: `git commit -m "docs: add Crust design and milestone 1 plan"`.

- [ ] **Step 2: Write the failing tests**

```rust
// crust_source
#[test] fn location_counts_characters_and_ignores_carriage_returns() {
    let mut m = SourceMap::default();
    let f = m.add("a.crust".into(), "\u{feff}ab\r\n\té x".into());
    assert_eq!(m.location(f, 0), Location { line: 1, column: 1 });
    let x = m.text(f).find('x').unwrap() as u32;
    assert_eq!(m.location(f, x), Location { line: 2, column: 4 });
    assert_eq!(m.line_text(f, 1), "ab");
}
#[test] fn interning_the_same_text_gives_the_same_symbol() { /* "a","b","a" -> s0 == s2, s0 != s1, get(s0) == "a" */ }

// crust_diagnostics
#[test] fn renders_primary_secondary_and_help() {
    // file src/main.crust: line 7 `    let copy = text;`, line 9 `    print(text);`
    assert_eq!(render(&d, &m), "\
error[E0307]: `text` can't be changed
 --> src/main.crust:9:11
  |
7 |     let copy = text;
  |                ---- defined here
9 |     print(text);
  |           ^^^^ changed here
  |
  = help: write `let mut text`
");
}
#[test] fn tabs_do_not_shift_the_marker() { /* the line `\tx = 1;` renders with the tab as 4 spaces and `^` under x */ }
#[test] fn every_code_has_an_explanation() { for c in Code::ALL { assert!(c.explanation().len() > 80, "{}", c.as_str()); } }
```

- [ ] **Step 3: Run them:** `cargo test -p crust_source -p crust_diagnostics`. Expected: they fail to compile.

- [ ] **Step 4: Implement both crates.** Line numbers are right-aligned to the widest one shown. Lines print in source order. Paths print with `/`. Each `docs/errors/EXXXX.md` has three parts: what it means, an example that causes it, and the corrected example.

- [ ] **Step 5: Run the tests again.** Expected: PASS.

- [ ] **Step 6: Write `docs/compiler/source.md` and `diagnostics.md`, then commit:** `feat: add source map and diagnostics`

---

### Task 2: Lexer

**Files:**
- Create: `compiler/crust_syntax/src/{lib,token,lexer}.rs`

**Interfaces:**
- Consumes: Task 1.
- Produces:

```rust
pub struct Token { pub kind: TokenKind, pub span: Span }
pub enum TokenKind { Ident(Symbol), Int { value: u128, suffix: Option<Symbol> }, Float { text: Symbol, suffix: Option<Symbol> },
    Str(Symbol), /* one variant per keyword, bracket and operator */ Error, Eof }
impl TokenKind { pub fn describe(&self, names: &Interner) -> String; }   // "`;`", "name `foo`", "end of file"
pub fn lex(file: FileId, sources: &SourceMap, names: &mut Interner, out: &mut Diagnostics) -> Vec<Token>; // always ends in Eof
```

- [ ] **Step 1: Write the failing tests.** Helper `kinds(src) -> (Vec<String>, Vec<Code>)` uses `describe`.

```rust
#[test] fn numbers() {
    // 1_000 -> Int 1000; 0xffu8 -> Int 255 suffix u8; 0b101 -> 5; 0o17 -> 15; 1.5f32 and 2e10 -> Float
    // `1.` followed by a name is Int, then `.`
}
#[test] fn invalid_numbers_report_once_and_continue() { assert_eq!(codes("0x; 0b12; 1abc; 1u99; 1.5i32; 5; 1f32"), [E0003; 5]); }
#[test] fn longest_operator_wins() { assert_eq!(text("a<<=b>>c<=d"), "a <<= b >> c <= d"); }
#[test] fn nested_comments() { assert_eq!(text("a /* x /* y */ z */ b // c"), "a b"); }
#[test] fn unterminated_comment_points_at_its_start() { /* "a /* b" -> E0002 at offset 2, tokens: a, Eof */ }
#[test] fn unknown_characters_report_once_per_run() { assert_eq!(codes("a §§§ b"), [E0001]); }
#[test] fn windows_files_lex_cleanly() { assert_eq!(codes("\u{feff}fn\r\n\tmain // é\r\n"), []); }
```

- [ ] **Step 2: Run:** `cargo test -p crust_syntax lexer`. Expected: FAIL.
- [ ] **Step 3: Implement `lex`.** One pass over the bytes, decoding UTF-8 only for bytes above 127. A number larger than `u128` is E0003. Names are ASCII letters, digits and `_`. A suffix must name a numeric type, and a number with a decimal point or exponent takes only `f32` or `f64`. An invalid number produces an `Error` token, so the parser stays quiet about it.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Commit:** `feat: add lexer`

---

### Task 3: Parser and AST

**Files:**
- Create: `compiler/crust_syntax/src/{ast,print}.rs`, `src/parser/{mod,items,statements,expressions,recovery}.rs`, `docs/compiler/syntax.md`, `tests/run/sum.crust` (the sample program)

**Interfaces:**
- Consumes: `lex`, `Token`.
- Produces:

```rust
define_id!(pub struct NodeId);   // unique per file, given to every expression, `let` and parameter
pub struct File { pub items: Vec<Item>, pub node_count: u32 }
pub enum Item { Fn(FnItem), Extern(ExternBlock), Error(Span) }
pub struct FnItem { pub is_pub: bool, pub name: Ident, pub params: Vec<Param>, pub ret: Option<TypeExpr>, pub body: Option<Block>, pub span: Span }
pub struct Param { pub id: NodeId, pub name: Ident, pub ty: TypeExpr }
pub enum TypeExpr { Name(Ident), Unit(Span), Error(Span) }
pub struct Block { pub stmts: Vec<Stmt>, pub tail: Option<Box<Expr>>, pub span: Span }
pub enum Stmt { Let { id: NodeId, mutable: bool, name: Ident, ty: Option<TypeExpr>, init: Option<Expr>, span: Span }, Expr(Expr) }
pub struct Expr { pub id: NodeId, pub kind: ExprKind, pub span: Span }
pub enum ExprKind { Int { value: u128, suffix: Option<Symbol> }, Float { text: Symbol, suffix: Option<Symbol> }, Bool(bool), Name(Ident),
    Call { callee: Box<Expr>, args: Vec<Expr> }, Unary { op: UnaryOp, operand: Box<Expr> }, Binary { op: BinaryOp, left: Box<Expr>, right: Box<Expr> },
    And(Box<Expr>, Box<Expr>), Or(Box<Expr>, Box<Expr>), Cast { value: Box<Expr>, ty: TypeExpr },
    Assign { place: Box<Expr>, value: Box<Expr> }, AssignOp { op: BinaryOp, place: Box<Expr>, value: Box<Expr> },
    If { cond: Box<Expr>, then: Block, otherwise: Option<Box<Expr>> }, While { cond: Box<Expr>, body: Block }, Block(Block),
    Return(Option<Box<Expr>>), Break, Continue, Error }
pub enum UnaryOp { Neg, Not }
pub enum BinaryOp { Add, Sub, Mul, Div, Rem, BitAnd, BitOr, BitXor, Shl, Shr, Eq, Ne, Lt, Le, Gt, Ge }
pub fn parse(tokens: &[Token], names: &mut Interner, out: &mut Diagnostics) -> File;
pub fn print_ast(file: &File, names: &Interner) -> String;   // S-expressions, one item per line
pub const MAX_DEPTH: u32 = 2_000;
```

- [ ] **Step 1: Write the failing tests for valid code**

```rust
#[test] fn precedence() {
    for (src, want) in [
        ("1 + 2 * 3", "(+ 1 (* 2 3))"), ("1 - 2 - 3", "(- (- 1 2) 3)"), ("-a as i64 * b", "(* (as (neg a) i64) b)"),
        ("a | b & c == d", "(== (| a (& b c)) d)"), ("a || b && !c", "(or a (and b (not c)))"),
        ("a = b += 1", "(= a (+= b 1))"), ("a << 1 + 2", "(<< a (+ 1 2))"),
    ] { assert_eq!(expr(src), want); }
}
#[test] fn sample_program_snapshot() { insta::assert_snapshot!(ast(include_str!("../../../tests/run/sum.crust"))); }
#[test] fn block_like_statements_need_no_semicolon() { assert_eq!(codes("fn f() { if a { } while b { } { } c }"), []); }
```

- [ ] **Step 2: Write the failing tests for recovery**

```rust
#[test] fn one_mistake_one_error() {
    for (src, want) in [
        ("fn f() { let x = 1 let y = 2; }", vec![E0101]),
        ("fn f() { let = 1; let y = ; } fn g() { 1 + }", vec![E0100, E0100, E0100]),
        ("fn f( { } fn g() { }", vec![E0102]),
        ("fn f() { (1 + 2; }", vec![E0102]),
        ("fn f() { a < b < c; }", vec![E0103]),
        ("struct X { a: i32 } fn g() { }", vec![E0100]),
    ] { assert_eq!(codes(src), want, "{src}"); }
}
#[test] fn code_after_a_broken_function_is_still_parsed() { /* `fn f( { } fn g() { }` still has an item named g */ }
#[test] fn deep_nesting_is_an_error_not_a_crash() {
    assert_eq!(codes(&format!("fn f() {{ {}1{} }}", "(".repeat(100_000), ")".repeat(100_000))), [E0105]);
    assert_eq!(codes(&format!("fn f() {{ {} }}", vec!["1"; 5_000].join("+"))), [E0105]);
    assert_eq!(codes(&format!("fn f() {{ {} }}", vec!["1"; 1_500].join("+"))), []);
}
```

- [ ] **Step 3: Run:** `cargo test -p crust_syntax`. Expected: FAIL.
- [ ] **Step 4: Implement the parser.**
  - Recursive descent for items and statements, precedence climbing for expressions.
  - Depth counts both recursion and the height of the tree being built, so long operator chains count too. Past `MAX_DEPTH`, report E0105 once, skip to the end of the enclosing function body and return `ExprKind::Error`. Tests and the driver run on a thread with a 256 MB stack.
  - A missing `;` is reported at the end of the previous token, and parsing continues as if it were there. This applies only when the next token is on a new line or starts a statement.
  - Otherwise skip to the nearest `;`, `}`, `fn`, `extern` or `pub`, jumping over balanced brackets.
  - Report nothing at a position that already has an error, or at an `Error` token.
  - E0102 points at the opening bracket and says where the closing one was expected.
- [ ] **Step 5: Run again and review the snapshot with `cargo insta review`.** Expected: PASS.
- [ ] **Step 6: Write `docs/compiler/syntax.md` and commit:** `feat: add parser with error recovery`

---

### Task 4: Expansion and name resolution

**Files:**
- Create: `compiler/crust_expand/src/lib.rs`, `compiler/crust_resolve/src/{lib,scopes,suggest}.rs`, `docs/compiler/{expand,resolve}.md`

**Interfaces:**
- Consumes: `ast::File`.
- Produces:

```rust
// crust_expand
pub struct Expansion { pub parent: ExpansionId, pub call_site: Span }
pub struct Expanded { pub file: ast::File, pub expansions: IdVec<ExpansionId, Option<Expansion>> }  // index 0 (ROOT) is None
pub fn expand(file: ast::File, out: &mut Diagnostics) -> Expanded;
// crust_resolve
define_id!(pub struct FnId);     // in source order, extern functions included
pub enum Resolution { Local(NodeId), Fn(FnId), Error }
pub enum PrimitiveType { I8, I16, I32, I64, Isize, U8, U16, U32, U64, Usize, F32, F64, Bool }
pub struct Resolutions { pub fns: IdVec<FnId, Ident>, pub names: FxHashMap<NodeId, Resolution>, pub main: Option<FnId> }
pub fn primitive(name: &str) -> Option<PrimitiveType>;
pub fn resolve(file: &ast::File, names: &Interner, out: &mut Diagnostics) -> Resolutions;
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn expansion_leaves_a_file_without_macros_unchanged() { /* print_ast before == after; expansions.len() == 1 */ }
#[test] fn functions_can_be_used_before_they_are_defined() { assert_eq!(codes("fn a() { b() } fn b() { }"), []); }
#[test] fn later_let_shadows_earlier_after_its_initializer() {
    // `let x = 1; let x = x; x`: the initializer refers to the first x, the last use to the second
}
#[test] fn block_scopes_end() { assert_eq!(codes("fn f() { { let a = 1; } a; }"), [E0200]); }
#[test] fn suggests_a_close_name() { assert_eq!(help("fn f(total: i32) { totl; }"), "did you mean `total`?"); }
#[test] fn duplicates() { assert_eq!(codes("fn f() { } fn f() { }"), [E0201]); assert_eq!(codes("fn f(a: i32, a: i32) { }"), [E0201]); }
#[test] fn unknown_type() { assert_eq!(codes("fn f(a: int) { }"), [E0202]); assert_eq!(help("fn f(a: int) { }"), "did you mean `i32`?"); }
```

- [ ] **Step 2: Run:** `cargo test -p crust_expand -p crust_resolve`. Expected: FAIL.
- [ ] **Step 3: Implement.** Collect all functions first, then walk bodies with a stack of scopes. Two names are close if their edit distance is at most a third of the longer length, rounded up; ties go to the name defined first. `int`, `float` and `double` suggest `i32`, `f32` and `f64` directly. E0201 also points at the first definition.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Write both pages and commit:** `feat: add expansion stage and name resolution`

---

### Task 5: HIR

**Files:**
- Create: `compiler/crust_hir/src/{lib,hir,lower,print,verify}.rs`, `docs/compiler/hir.md`

**Interfaces:**
- Consumes: `Expanded`, `Resolutions`, `FnId`, `PrimitiveType`, `UnaryOp`, `BinaryOp`.
- Produces:

```rust
define_id!(pub struct ExprId);  define_id!(pub struct LocalId);
pub struct Program { pub fns: IdVec<FnId, Function>, pub main: Option<FnId> }
pub struct Function { pub name: Ident, pub is_extern: bool, pub params: Vec<(Ident, TypeRef)>, pub ret: TypeRef, pub body: Option<Body>, pub span: Span }
pub enum TypeRef { Primitive(PrimitiveType), Unit, Error }
pub struct Body { pub locals: IdVec<LocalId, Local>, pub exprs: IdVec<ExprId, Expr>, pub root: ExprId }  // parameters are the first locals
pub struct Local { pub name: Ident, pub mutable: bool, pub ty: Option<TypeRef> }
pub struct Expr { pub kind: ExprKind, pub span: Span }
pub enum ExprKind { Int { value: u128, suffix: Option<PrimitiveType> }, Float { value: f64, suffix: Option<PrimitiveType> }, Bool(bool),
    Local(LocalId), Fn(FnId), Unary { op: UnaryOp, operand: ExprId }, Binary { op: BinaryOp, left: ExprId, right: ExprId }, Cast { value: ExprId, ty: TypeRef },
    Call { callee: ExprId, args: Vec<ExprId> }, Let { local: LocalId, init: Option<ExprId> }, Assign { place: ExprId, value: ExprId },
    AssignOp { op: BinaryOp, place: ExprId, value: ExprId }, If { cond: ExprId, then: ExprId, otherwise: Option<ExprId> },
    Loop { body: ExprId }, Break, Continue, Return(Option<ExprId>), Block { stmts: Vec<ExprId>, tail: Option<ExprId> }, Error }
pub fn lower(expanded: &Expanded, resolutions: &Resolutions, names: &Interner, out: &mut Diagnostics) -> Program;
pub fn print_hir(program: &Program, names: &Interner) -> String;
pub fn verify(program: &Program) -> Result<(), String>;
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn while_becomes_loop() {
    assert_eq!(hir("fn f(n: i32) { let mut i = 0; while i < n { i += 1; } }"), "\
fn f(n: i32) -> () {
    let mut i = 0;
    loop {
        if i < n {
            i += 1;
        } else {
            break;
        }
    }
}
");
}
#[test] fn and_or_become_if() { /* `a && b` prints `if a { b } else { false }`; `a || b` prints `if a { true } else { b }` */ }
#[test] fn break_outside_loop() { assert_eq!(codes("fn f() { break; }"), [E0203]); }
#[test] fn integer_with_a_float_suffix_is_a_float() { /* `1f32` lowers to Float { value: 1.0, suffix: Some(F32) } */ }
#[test] fn verifier_rejects_a_bad_local() { /* a Body whose Local(LocalId(9)) is out of range -> Err mentioning `_9` */ }
#[test] fn sample_program_snapshot() { insta::assert_snapshot!(hir(SUM)); }
```

- [ ] **Step 2: Run:** `cargo test -p crust_hir`. Expected: FAIL.
- [ ] **Step 3: Implement.** The verifier checks that every id is in range, `Break` and `Continue` are inside a `Loop`, assignment places are `Local` or `Error`, and each expression has exactly one parent. Assigning to anything else is E0100 with "only a variable can be assigned to". The printer adds parentheses only where precedence needs them.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Write `docs/compiler/hir.md` and commit:** `feat: add HIR`

---

### Task 6: Type checking

**Files:**
- Create: `compiler/crust_typeck/src/{lib,types,infer,check}.rs`, `docs/compiler/typeck.md`

**Interfaces:**
- Consumes: `hir::Program`.
- Produces:

```rust
define_id!(pub struct TypeId);
pub enum Type { Int(IntType), Float(FloatType), Bool, Unit, Never, Error }
pub enum IntType { I8, I16, I32, I64, Isize, U8, U16, U32, U64, Usize }  impl IntType { pub fn bits(self) -> u32; pub fn signed(self) -> bool; pub fn min(self) -> i128; pub fn max(self) -> i128; }
pub enum FloatType { F32, F64 }
pub struct Types;  impl Types { pub fn get(&self, id: TypeId) -> Type; pub fn intern(&mut self, ty: Type) -> TypeId; pub fn name(&self, id: TypeId) -> String; }
pub struct Signature { pub params: Vec<TypeId>, pub ret: TypeId }
pub struct BodyTypes { pub exprs: IdVec<ExprId, TypeId>, pub locals: IdVec<LocalId, TypeId> }
pub struct Typed { pub types: Types, pub signatures: IdVec<FnId, Signature>, pub bodies: IdVec<FnId, Option<BodyTypes>> }
pub fn check(program: &hir::Program, names: &Interner, out: &mut Diagnostics) -> Typed;
```

- [ ] **Step 1: Write the failing tests.** `type_of(src, "x")` gives the final type of a variable.

```rust
#[test] fn literals_take_their_type_from_use() {
    assert_eq!(type_of("fn f(a: u8) { let x = 1; a + x; }", "x"), "u8");
    assert_eq!(type_of("fn f() { let x = 1; }", "x"), "i32");
    assert_eq!(type_of("fn f() { let x = 1.0; }", "x"), "f64");
    assert_eq!(type_of("fn f(a: i64) { let x; x = a; }", "x"), "i64");
}
#[test] fn errors() {
    for (src, want) in [
        ("fn f() -> i32 { true }", vec![E0300]), ("fn f(a: i32, b: i64) { a + b; }", vec![E0300]),
        ("fn f() { if 1 { } }", vec![E0300]), ("fn f() -> i32 { if true { 1 } }", vec![E0300]),
        ("fn g(a: i32) { } fn f() { g(); }", vec![E0301]), ("fn f() { let x; }", vec![E0304]),
        ("fn f() { true + false; }", vec![E0305]), ("fn f() { -1u8; }", vec![E0305]), ("fn f() { !1.0; }", vec![E0305]),
        ("fn f() { 1.5 as bool; }", vec![E0306]), ("fn f() { let x = 1; x(); }", vec![E0309]),
        ("fn f() { let x = nope; x + 1; x(); }", vec![E0200]),       // one mistake, one error
    ] { assert_eq!(codes(src), want, "{src}"); }
}
#[test] fn number_edges() {
    assert_eq!(codes("fn f() { -2147483648; -128i8; 255u8; 18446744073709551615u64; -9223372036854775808i64; }"), []);
    assert_eq!(codes("fn f() { 2147483648; -129i8; 300u8; 18446744073709551616u64; }"), [E0308, E0308, E0308, E0308]);
}
#[test] fn diverging_code_fits_any_type() { assert_eq!(codes("fn f(a: bool) -> i32 { if a { return 1; } else { 2 } }"), []); assert_eq!(codes("fn f() -> i32 { while true { } return 1; }"), []); }
#[test] fn mismatch_points_at_both_sides() { /* `fn f() -> i32 { true }`: primary on `true` "this is `bool`", secondary on `i32` "expected `i32` because of this" */ }
#[test] fn number_mismatch_suggests_a_conversion() { /* `fn f(a: i32) -> i64 { a }`: help "convert it with `a as i64`" */ }
```

- [ ] **Step 2: Run:** `cargo test -p crust_typeck`. Expected: FAIL.
- [ ] **Step 3: Implement.** Signatures first, then each body on its own.
  - Union-find with path compression. A variable is unknown, unknown-integer or unknown-float; at the end the last two become `i32` and `f64`, and the first is E0304.
  - Expected types flow downwards into literals, blocks and `if`.
  - `Never` fits any type. `Error` fits any type and silences every check that involves it.
  - Literal ranges are checked after inference. `Neg` directly on a literal checks the negated value.
  - Conversions allowed: integer or float to integer or float, and `bool` to integer.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Write `docs/compiler/typeck.md` and commit:** `feat: add type checking`

---

### Task 7: MIR

**Files:**
- Create: `compiler/crust_mir/src/{lib,mir,print,graph,verify,simplify}.rs`, `src/build/{mod,expressions,arithmetic}.rs`, `docs/compiler/mir.md`

**Interfaces:**
- Consumes: `hir::Program`, `Typed`.
- Produces:

```rust
define_id!(pub struct Slot);  define_id!(pub struct BlockId);
pub struct Program { pub fns: IdVec<FnId, Function>, pub main: Option<FnId> }
pub struct Function { pub name: Ident, pub is_extern: bool, pub signature: Signature, pub body: Option<Body> }
pub struct Body { pub slots: IdVec<Slot, SlotDecl>, pub param_count: u32, pub blocks: IdVec<BlockId, Block> } // slot 0 is the return value, then parameters; block 0 is the entry
pub struct SlotDecl { pub ty: TypeId, pub name: Option<Ident>, pub mutable: bool }                          // name is None for temporaries
pub struct Block { pub statements: Vec<Statement>, pub terminator: Terminator }
pub struct Statement { pub target: Slot, pub value: Rvalue, pub span: Span }
pub enum Operand { Slot(Slot), Int(i128, TypeId), Float(f64, TypeId), Bool(bool), Unit }
pub enum Rvalue { Use(Operand), Unary(UnaryOp, Operand), Binary(BinaryOp, Operand, Operand), Overflows(BinaryOp, Operand, Operand), Cast(Operand, TypeId) }
pub struct Terminator { pub kind: TerminatorKind, pub span: Span }
pub enum TerminatorKind { Goto(BlockId), If { cond: Operand, then: BlockId, otherwise: BlockId }, Call { callee: FnId, args: Vec<Operand>, target: Slot, next: BlockId },
    Assert { cond: Operand, expected: bool, panic: PanicKind, next: BlockId }, Return, Unreachable }
pub enum PanicKind { Overflow(BinaryOp), NegOverflow, ShiftTooLarge, DivideByZero, DivideOverflow }  impl PanicKind { pub fn message(self) -> &'static str; }
pub struct BuildOptions { pub overflow_checks: bool }
pub fn build(program: &hir::Program, typed: &mut Typed, options: BuildOptions) -> Program;
pub fn simplify(body: &mut Body);                  // drops unreachable blocks, joins blocks linked by a single goto
pub fn print_mir(program: &Program, types: &Types, names: &Interner) -> String;
pub fn print_graph(program: &Program, types: &Types, names: &Interner) -> String;   // Graphviz
pub fn verify(program: &Program, types: &Types) -> Result<(), String>;
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn if_as_a_value() {
    assert_eq!(mir("fn pick(a: i32, b: bool) -> i32 { if b { a } else { 0 } }", RELEASE), "\
fn pick(_1: i32, _2: bool) -> i32 {
    let _0: i32;   // return value
    let _1: i32;   // a
    let _2: bool;  // b

    bb0: {
        if _2 -> bb1 else bb2;
    }

    bb1: {
        _0 = _1;
        goto -> bb3;
    }

    bb2: {
        _0 = 0_i32;
        goto -> bb3;
    }

    bb3: {
        return;
    }
}
");
}
#[test] fn checks_depend_on_the_build() {
    let src = "fn f(a: i32, b: i32) -> i32 { a + b }";
    assert!(mir(src, DEBUG).contains("assert !_3, \"overflow in addition\" -> bb1;"));
    assert!(!mir(src, RELEASE).contains("assert"));
    assert_eq!(mir("fn f(a: i32, b: i32) -> i32 { a / b }", RELEASE).matches("assert").count(), 2);   // zero, and MIN / -1
    assert_eq!(mir("fn f(a: u32, b: u32) -> u32 { a / b }", RELEASE).matches("assert").count(), 1);
    assert_eq!(mir("fn f(a: f64, b: f64) -> f64 { a / b }", DEBUG).matches("assert").count(), 0);
}
#[test] fn code_after_return_is_dropped() { /* `return 1; g();` leaves no call to g after simplify */ }
#[test] fn operands_are_evaluated_left_to_right() { /* `g() + h()` calls g in an earlier block than h; `x + { x = 2; x }` reads the old x first */ }
#[test] fn verifier_catches_wrong_types_and_bad_blocks() { /* bool assigned to an i32 slot; goto -> bb9 */ }
#[test] fn sample_program_snapshots() { insta::assert_snapshot!(mir(SUM, DEBUG)); insta::assert_snapshot!(graph(SUM, RELEASE)); }
```

- [ ] **Step 2: Run:** `cargo test -p crust_mir`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - The core is `fn expr_into(&mut self, target: Slot, expr: ExprId)`, which writes a value straight into its destination, plus `fn operand(&mut self, expr: ExprId) -> Operand`. A mutable variable is copied to a temporary when a later operand could change it.
  - `Overflows` gives a `bool`, followed by `Assert`, then the plain operation. For shifts, compare the amount with the width; without checks, mask it.
  - Messages: `overflow in addition` (subtraction, multiplication, negation), `shift amount too large`, `division by zero`, `overflow in division`.
  - `build` skips bodies containing `Type::Error`, and is only called when there are no errors.
  - The verifier checks id ranges, operand and target types, argument counts, and that `Bool` operands feed `If` and `Assert`. It runs after `build` and after `simplify` under `debug_assertions`.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Write `docs/compiler/mir.md` and commit:** `feat: add MIR`

---

### Task 8: Initialization and mutability check

**Files:**
- Create: `compiler/crust_mir/src/init_check.rs`
- Modify: `docs/compiler/mir.md`

**Interfaces:**
- Consumes: `mir::Body` before `simplify`.
- Produces: `pub fn check_initialized(program: &Program, names: &Interner, out: &mut Diagnostics);` and `pub struct BitSet` (`new(len)`, `insert`, `remove`, `contains`, `union(&other) -> changed`, `intersect(&other) -> changed`), which milestone 4's move check reuses.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn initialization_and_mutability() {
    for (src, want) in [
        ("fn f() -> i32 { let x: i32; x }", vec![E0303]),
        ("fn f(a: bool) -> i32 { let x; if a { x = 1; } x }", vec![E0303]),
        ("fn f(a: bool) -> i32 { let x; if a { x = 1; } else { x = 2; } x }", vec![]),
        ("fn f(a: bool) -> i32 { let x; if a { x = 1; } else { return 0; } x }", vec![]),
        ("fn f() { let x = 1; x = 2; }", vec![E0307]),
        ("fn f(a: i32) { a = 2; }", vec![E0307]),
        ("fn f() { let x: i32; while true { x = 1; } }", vec![E0307]),     // the second pass assigns again
        ("fn f() { let mut x = 1; x += 1; }", vec![]),
    ] { assert_eq!(codes(src), want, "{src}"); }
}
#[test] fn explains_where_it_could_be_missing() { /* second case: primary "used here", secondary on `x` "declared here without a value" */ }
#[test] fn immutable_help() { assert_eq!(help("fn f() { let x = 1; x = 2; }"), "write `let mut x`"); }
```

- [ ] **Step 2: Run:** `cargo test -p crust_mir init`. Expected: FAIL.
- [ ] **Step 3: Implement.** Two forward analyses over the blocks in reverse postorder with a worklist: "assigned on every path" (intersection) for E0303, and "assigned on some path" (union) for E0307. Report each variable once per kind of error. Temporaries and unreachable blocks are skipped.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Extend `docs/compiler/mir.md` and commit:** `feat: check initialization and mutability`

---

### Task 9: LLVM code generation

**Files:**
- Create: `compiler/crust_mono/src/lib.rs`, `compiler/crust_codegen/{build.rs,src/{lib,llvm,function,runtime}.rs}`, `docs/compiler/{mono,codegen}.md`

**Interfaces:**
- Consumes: `mir::Program`, `Types`, `SourceMap`.
- Produces:

```rust
// crust_mono
pub fn reachable(program: &mir::Program, main: FnId) -> Vec<FnId>;   // main first, then in order of discovery
// crust_codegen
pub enum Profile { Debug, Release }
pub struct Options { pub profile: Profile, pub cpu: String }          // default cpu: "x86-64-v3"
pub struct Input<'a> { pub program: &'a mir::Program, pub functions: &'a [FnId], pub types: &'a Types, pub names: &'a Interner, pub sources: &'a SourceMap }
pub fn emit_object(input: &Input, options: &Options, path: &Path) -> Result<(), CodegenError>;
pub fn emit_ir(input: &Input, options: &Options) -> Result<String, CodegenError>;     // after optimization
pub fn llvm_version() -> (u32, u32, u32);
pub enum CodegenError { Llvm(String), Io(std::io::Error) }
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn uses_llvm_23() { assert_eq!(llvm_version().0, 23); }
#[test] fn only_reachable_functions_are_kept() { /* main -> a -> b, unused c: names are [main, a, b] */ }
#[test] fn release_folds_the_sample_loop() { let ir = ir(SUM, Release); assert!(ir.contains("ret i32 42")); }
#[test] fn debug_keeps_checks() { assert!(ir(SUM, Debug).contains("llvm.sadd.with.overflow.i32")); }
#[test] fn endless_loops_survive() { let ir = ir("fn main() { while true { } }", Release); assert!(!ir.contains("mustprogress")); assert!(!ir.contains("unreachable")); }
#[test] fn float_to_int_clamps() { assert!(ir("extern \"C\" { fn get() -> f64; } fn main() -> i32 { get() as i32 }", Release).contains("llvm.fptosi.sat.i32.f64")); }
#[test] fn output_is_repeatable() { /* emitting SUM twice gives identical object bytes */ }
```

- [ ] **Step 2: Run:** `cargo test -p crust_mono -p crust_codegen`. Expected: FAIL.
- [ ] **Step 3: Write `build.rs` and `llvm.rs`.**
  - Dependency: `llvm-sys = { version = "231", features = ["no-llvm-linking", "disable-alltargets-init"] }`.
  - `build.rs` finds LLVM in `CRUST_LLVM_DIR`, or else in the parent of the `PATH` folder containing `LLVM-C.dll`. It fails with a message naming both when neither exists. It links `lib/LLVM-C.lib` with `cargo:rustc-link-lib=dylib=LLVM-C`.
  - `llvm.rs` exposes `Session`, which owns the context, module, builder and target machine and frees them in `Drop`. `Type`, `Value` and `Block` are small `Copy` handles, private to the crate and valid while their `Session` lives. Every `unsafe` block has a `// SAFETY:` comment. LLVM error strings become `CodegenError::Llvm(String)`.
- [ ] **Step 4: Write `function.rs` and `runtime.rs`.**
  - Every slot becomes an `alloca` in the entry block; LLVM turns them into registers.
  - `bool` is `i1` as a value and `i8` in memory. `bool` parameters and results of `extern` functions are `zeroext`.
  - Crust functions are named `crust.<name>` with internal linkage and `nounwind`. `extern` functions keep their own names. A C `main` calls `crust.main`.
  - A failed `Assert` branches to a cold block that calls `crust.panic(ptr, i64)` with the full message as a constant. `crust.panic` is `cold`, `noreturn` and `noinline`; it calls `_write(2, ptr, len)` and `exit(101)`, which also prints anything the program still had buffered. It is emitted only when something uses it.
  - `Overflows` uses `llvm.{s,u}{add,sub,mul}.with.overflow`; float conversions use `llvm.fpto{s,u}i.sat`.
  - Verify the module, then run `default<O0>` or `default<O3>`.
- [ ] **Step 5: Run again.** Expected: PASS.
- [ ] **Step 6: Write both pages and commit:** `feat: generate code with LLVM`

---

### Task 10: The `crust` command

**Files:**
- Create: `compiler/crust_driver/src/{main,lib,cli,pipeline,link}.rs`, `compiler/crust_driver/tests/run.rs`, `tests/run/*.crust`

**Interfaces:**
- Consumes: every stage.
- Produces:

```rust
pub enum Dump { Ast, Hir, Mir, MirGraph, LlvmIr }
pub struct Session { pub sources: SourceMap, pub names: Interner, pub diagnostics: Diagnostics }
pub struct Checked { pub program: mir::Program, pub types: Types }
pub struct BuildRequest { pub profile: Profile, pub cpu: String, pub output: Option<PathBuf> }
pub enum BuildError { Program, Tool(String) }   // Program: the errors are in session.diagnostics
pub struct LinkError(pub String);
pub fn check(session: &mut Session, file: FileId, profile: Profile) -> Option<Checked>;    // None when there are errors; runs every stage up to MIR checks
pub fn build(session: &mut Session, file: FileId, options: &BuildRequest) -> Result<PathBuf, BuildError>;
pub fn link(object: &Path, output: &Path) -> Result<(), LinkError>;
```

- Command line: `crust build|run|check FILE [--release] [--dump=ast|hir|mir|mir-graph|llvm-ir] [--cpu NAME] [-o PATH]` and `crust explain CODE`. `--dump` prints to stdout and stops after that stage. `crust test` arrives with `#[test]` in milestone 5.
- Output: `build/debug/NAME.exe` or `build/release/NAME.exe`, next to the source file.
- Exit codes: 0 success, 1 errors in the program, 2 wrong usage or a tool failure. `crust run` returns the program's own exit code.

- [ ] **Step 1: Write the run tests.** `tests/run.rs` runs every `tests/run/*.crust` in debug and release. Header comments give the expectation: `// exit: N`, `// stdout: TEXT`, `// stderr: TEXT`. An expectation for one build only is written `// debug exit: N` or `// release exit: N`.

| File | Covers | Expected |
|---|---|---|
| `sum.crust` | The sample | stdout `O`, exit 42 |
| `fib.crust` | Recursion, `fib(20) % 251` | exit 239 |
| `floats.crust` | `f64` and `f32` arithmetic, clamping, NaN to 0 | exit 0 |
| `short_circuit.crust` | `&&` and `\|\|` skip the right side | exit 0 |
| `shadowing.crust` | Scopes, `if` and blocks as values | exit 0 |
| `overflow.crust` | `2147483647 + 1` through a parameter | debug exit 101, stderr `overflow in addition`; release exit 7 |
| `divide_by_zero.crust` | Division by a zero parameter | exit 101, stderr `panic at` and `division by zero` |
| `unit_main.crust` | `fn main() { }` | exit 0 |

Files with exit 0 check themselves and return a different nonzero number per failed check.

- [ ] **Step 2: Write the command tests**

```rust
#[test] fn no_main() { /* empty file: `check` exits 0; `build` exits 1 with E0205 */ }
#[test] fn wrong_main() { /* `fn main(a: i32) { }` -> E0206 */ }
#[test] fn path_with_spaces_and_accents() { /* "my prögram/a b.crust" builds and runs, exit 42 */ }
#[test] fn output_in_use() { /* start a built endless loop, build again: exit 2, message names the .exe and says it may still be running; then stop that process */ }
#[test] fn missing_file() { /* exit 2, "can't read `nope.crust`" */ }
#[test] fn dumps() { /* each --dump value prints something and creates no build folder */ }
```

- [ ] **Step 3: Run:** `cargo test -p crust_driver`. Expected: FAIL.
- [ ] **Step 4: Implement.** `main.rs` starts the pipeline on a thread with a 256 MB stack. Stages after type checking run only without errors. `link.rs` gets the linker from `find_msvc_tools::find_tool("x86_64", "link.exe")` and passes `/nologo /Brepro /subsystem:console /defaultlib:libcmt /out:… object`; `/Brepro` keeps the time out of the `.exe`, so builds are repeatable. Object files go to a temporary folder that is always removed. Linker output is shown only on failure.
- [ ] **Step 5: Run again, then run `cargo run -p crust_driver -- run tests/run/sum.crust`.** Expected: PASS; the command prints `O` and exits with 42.
- [ ] **Step 6: Commit:** `feat: add crust build, run, check and explain`

---

### Task 11: Error tests, robustness, speed and overview

**Files:**
- Create: `compiler/crust_driver/tests/{ui,robustness}.rs`, `tests/ui/*.{crust,stderr}`, `docs/compiler/overview.md`, `README.md`

**Interfaces:**
- Consumes: the `crust` binary and `crust_driver::check`.

- [ ] **Step 1: Write the error tests.** `ui.rs` runs `crust check` on every `tests/ui/*.crust` and compares the output with the `.stderr` file exactly. `CRUST_BLESS=1` rewrites the files. A second test fails if any code in `Code::ALL` is missing from every `.stderr` file (E0205 and E0206 come from `crust build`, chosen by a `// build` first line). Include `many_errors.crust`: six independent mistakes, exactly six errors.
- [ ] **Step 2: Write the robustness test**

```rust
#[test] fn random_input_never_panics() {
    // A fixed-seed generator, 20,000 inputs, in three equal groups:
    // random bytes as lossy UTF-8; random token sequences; sum.crust with random deletions, insertions and cuts.
    // Every input goes through crust_driver::check. On a panic, print the seed and the input.
}
```

- [ ] **Step 3: Run both.** Expected: the error tests fail until blessed. Read every `.stderr` file before committing it: the message must make sense to someone who has not seen the compiler. Fix any panic the robustness test finds, and add its input as a `tests/ui` case.
- [ ] **Step 4: Measure speed.** Add `#[ignore] fn check_speed()`, which generates 50,000 and 100,000 lines of small functions and prints both times. Run `cargo test --release -p crust_driver check_speed -- --ignored --nocapture`. Expected: 100,000 lines in under one second, and less than 2.3 times the 50,000-line time. If not, profile and fix the stage that is not linear.
- [ ] **Step 5: Write `docs/compiler/overview.md`** (the stages, one example followed through all of them with `--dump`, how to add an error code, how to run and bless tests) and a short `README.md` (what Crust is, requirements, build, first program).
- [ ] **Step 6: Commit:** `test: add error, robustness and speed tests`

---

## Spec coverage

| Spec | Where |
|---|---|
| 1 Goals: readable stages, clear errors, recovery, fast algorithms | Tasks 1–11, speed in 11 |
| 3.1 Evaluation order | Task 7 |
| 3.7 Arithmetic, panics | Tasks 7, 9, 10 |
| 5 Undefined behaviour | Nothing in this subset can cause it, apart from a wrong `extern` signature |
| 6.1–6.3 Stages, crates, printers, verifiers, pages | Tasks 3–9 |
| 6.4 Parser and errors | Tasks 1, 3, 11 |
| 6.5 Algorithms | Tasks 1, 6, 8 |
| 6.6 One module, `-O3`, cold panics, AVX2 default | Task 9 |
| 6.7 LLVM and linking | Tasks 9, 10 |
| 6.8 Command | Task 10 |
| 7 Tests | Every task, gathered in 11 |

Left for later milestones, as the spec orders them: pointers and the aliasing rule, modules, `crust.toml`, debug information and parallel parsing (2), generics (3), moves and destructors (4), macros, attributes and `crust test` (5).
