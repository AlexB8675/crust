# Milestone 2b: Modules, Projects and Debugging Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `crust run` builds a project of many files and libraries, checks it on all processors, and the program can be debugged in Visual Studio.

**Architecture:** The driver finds the files of a project and its libraries and hands the resolver a tree of modules. Files are read and parsed in parallel, functions are checked in parallel, and results are always put together in the order of the ids, so the output doesn't depend on timing. MIR gets scopes, from which code generation writes debug information in Microsoft's format.

**Tech Stack:** As in [part 2a](2026-12-23-milestone-2a-data-and-pointers.md), plus `toml` 1.2 and `serde` 1 (with `derive`) for `crust.toml`.

**Spec:** `docs/superpowers/specs/2026-12-22-crust-design.md`, sections 1 (goal 5), 3.8, 6.4, 6.5, 6.7 and 6.8.

**Builds on:** part 2a, finished and merged. Its Global Constraints and its **Review** steps apply here too. Branch: `milestone-2b`.

## Extra constraints

- The output of every command is the same with one thread and with many, byte for byte.
- Paths in messages and in panics are relative to the project's folder and use `/`, as in `src/main.crust` or `../json/src/lib.crust`, so a built program doesn't depend on where the project lies. A library on another drive appears as `json/src/lib.crust`, with its name in front.
- Building twice gives the same `.exe`, with debug information too.

## How projects look

```
viewer/
  crust.toml            name = "viewer"
                        libraries = ["../json"]        # folders, relative to this file
                        link = ["user32.lib"]          # C libraries; with a `/`, relative to this file
  src/main.crust        the root module. A library has src/lib.crust instead
  src/shapes.crust      module `shapes`
  src/shapes/round.crust   module `shapes::round`
  build/debug/viewer.exe, viewer.pdb
```

`crust build`, `run` and `check` take a project's folder, a single `.crust` file as before, or nothing: then the project is the nearest folder upwards with a `crust.toml`.

### Choices the spec leaves open

| Question | Choice | Why |
|---|---|---|
| Where a `use` path starts | Always at the top: a module or item in the root of the same project, or a library. No `crate`, `super` or `self` | One rule, and a `use` line means the same in every file. `super` stays reserved |
| Paths in code | The first name is an item of this module or something brought in with `use`. `json::parse` needs `use json;`, as in the spec's example | Every file shows at its top what it depends on |
| Kinds of names | Types, functions and constants share one set of names per module. Modules below it are not among them: code reaches those only through `use`. An item with the name of a module directly below its own is E0201 | A `use` path means one thing |
| What "private" means | Usable in the module that defines it and the modules below it, for items, fields and methods. Variants are as visible as their enum | As in Rust |
| Modules themselves | Always visible | Nothing declares them, so nothing could mark them |
| `impl` for a type of another library | E0211 until traits arrive | Two libraries could add the same method |
| `use` inside functions, and `use a::*` | Not supported | The spec has neither |

## Error codes

| Code | Meaning | Code | Meaning |
|---|---|---|---|
| E0207 | Private item, field or method | E0209 | File or folder that can't be a module |
| E0208 | `use` that leads nowhere, or in a circle | E0210 | Problem in `crust.toml` or with a library |

## Review Focus

1. **Paths as people have them** (spaces, accents, other upper and lower case than in the `use`, a project opened from another folder, `..` in `libraries`): they work, or the error names the file. Tests in Tasks 1 and 2.
2. **`use` in circles and names defined twice across files:** one error that shows both places, never an endless loop. Test in Task 1.
3. **One file of many that is missing, locked or not UTF-8:** the error names it, and the errors of the other files still appear. Test in Task 1.
4. **Building while a debugger has the `.pdb` open:** a clear message naming the file, and the old program stays usable. Test in Task 4.
5. **Results that depend on timing:** random projects give the same output with 1, 3 and 32 threads. Test in Task 3.

## File structure

```
compiler/
  crust_source/    src/parallel.rs        new: work on many threads, results in order
  crust_syntax/    src/parser/uses.rs     new
  crust_resolve/   src/{modules,imports,visibility}.rs   new
  crust_mir/       src/mir.rs, src/build/   scopes
  crust_codegen/   src/{debug_info,visualizers}.rs   new
  crust_driver/    src/{project,manifest}.rs   new    tests/{projects,debugging}.rs   new
tests/projects/    one folder per project, with the expected output in expected.txt
docs/compiler/     new page: projects.md
```

---

### Task 1: Modules

**Files:**
- Create: `crust_syntax/src/parser/uses.rs`, `crust_resolve/src/{modules,imports,visibility}.rs`, `crust_driver/src/project.rs`, `crust_driver/tests/projects.rs`, `tests/projects/{shapes,private,circle,broken_file}/`, `docs/compiler/projects.md`
- Modify: `crust_source/src/{span,source_map}.rs`, `crust_diagnostics/src/render.rs`, `crust_hir/src/lower.rs`, `crust_typeck/src/{check,members,patterns}.rs` (private fields and methods), `crust_driver/src/pipeline.rs`; pages for E0207–E0209

**Interfaces:**
- Produces:

```rust
// ast
Item::Use(UseItem { is_pub: bool, tree: UseTree, span: Span })
pub enum UseTree { Name { path: Path, rename: Option<Ident> }, Group { prefix: Path, trees: Vec<UseTree> } }     // `use a::{b, c::d as e};`
// crust_resolve
define_id!(ModuleId);  define_id!(LibraryId);        // the program is library 0; modules in order: parents first, then by name
pub struct Module { pub name: Symbol, pub library: LibraryId, pub parent: Option<ModuleId>, pub file: Option<FileId> }   // no file: only a folder
pub struct ModuleTree { pub modules: IdVec<ModuleId, Module>, pub libraries: IdVec<LibraryId, Library> }
pub struct Library { pub name: Symbol, pub root: ModuleId, pub uses: Vec<LibraryId> }
pub fn resolve(tree: &ModuleTree, files: &IdVec<ModuleId, Option<ast::File>>, names: &Interner, out: &mut Diagnostics) -> Resolutions;
// Resolutions::names becomes one map per module, since NodeIds are unique per file. Every item has a full path that starts with its library or program, as in
// `json::Value` or `viewer::shapes::Circle`. LLVM (`crust.viewer::shapes::Circle::area`) and the debugger use it, so a module `util` and a library `util`
// never get in each other's way. Messages leave out the program's own name. A single file has no name in front, as before.
// crust_driver
pub struct Project { pub root: PathBuf, pub name: String, pub tree: ModuleTree }
pub fn open(session: &mut Session, path: Option<&Path>) -> Result<Project, String>;
```

- [ ] **Step 1: Write the failing tests for names.** `project(&[("main", "…"), ("a", "…"), ("a/b", "…")])` builds a tree from texts and returns the codes.

```rust
#[test] fn uses() {
    for (files, want) in [
        ([("main", "use a; use a::b::g; fn main() { a::f(); g(); }"), ("a", "pub fn f() { }"), ("a/b", "pub fn g() { }")], vec![]),
        ([("main", "use a::{f, b::{g as h}}; fn main() { f(); h(); }"), ("a", "pub fn f() { }"), ("a/b", "pub fn g() { }")], vec![]),
        ([("main", "use a::g; fn main() { g(); }"), ("a", "pub use a::b::g;"), ("a/b", "pub fn g() { }")], vec![]),
        ([("main", "fn main() { a::f(); }"), ("a", "pub fn f() { }"), ("a/b", "")], vec![E0200]),                 // help: add `use a;`
        ([("main", "use a::f; fn main() { f(); }"), ("a", "fn f() { }"), ("a/b", "")], vec![E0207]),
        ([("main", "fn hidden() { }"), ("a", ""), ("a/b", "use hidden; fn g() { hidden(); }")], vec![]),          // below its module
        ([("main", "use a::nope; fn main() { nope(); nope(); }"), ("a", ""), ("a/b", "")], vec![E0208]),
        ([("main", "use a::x; fn main() { x(); }"), ("a", "pub use a::b::x;"), ("a/b", "pub use a::x;")], vec![E0208]),
        ([("main", "use a::f; fn f() { } fn main() { }"), ("a", "pub fn f() { }"), ("a/b", "")], vec![E0201]),
        ([("main", "use a::S; fn main() { let s = S::new(); s.hidden; }"), ("a", "pub struct S { hidden: i32 } impl S { pub fn new() -> S { S { hidden: 1 } } }"), ("a/b", "")], vec![E0207]),
        ([("main", "fn main() { }"), ("a", "pub use a::b::g;"), ("a/b", "fn g() { }")], vec![E0207]),
        ([("main", "fn a() { } fn main() { }"), ("a", ""), ("a/b", "")], vec![E0201]),
        ([("main", "use a::E::{A, B}; fn f(e: *const a::E) { }"), ("a", "pub enum E { A, B }"), ("a/b", "")], vec![E0202]),
    ] { /* … */ }
}
#[test] fn an_error_can_show_two_files() {
    // E0201 for `use a::f; fn f() { }`: the first definition appears below as `::: src/a.crust:1:8` with its own line
}
```

- [ ] **Step 2: Write the failing tests for projects.** `projects.rs` runs `crust` on every folder in `tests/projects` in debug and release, and compares output, errors and exit code with `expected.txt`. `shapes` has three levels of modules and shared structs. `broken_file` has one file that isn't UTF-8 and one with a type error: both are reported. A test in code covers a folder with spaces and accents, another current folder, `use Shapes` for `shapes.crust` (E0208, did you mean `shapes`), and `2d.crust` (E0209).
- [ ] **Step 3: Run:** `cargo test --workspace`. Expected: the new tests fail.
- [ ] **Step 4: Implement.**
  - The driver lists `src/` sorted by name. Every `.crust` file is a module and is checked, used or not. Names are compared exactly, also on Windows.
  - Collect all items first, then follow each `use` to its end, remembering results and marking those under way: a circle is found when one is met again. No repeated passes are needed, because there is no `use a::*`.
  - `pub use` needs an item that is `pub` itself; passing on a private one is E0207, even where it is visible.
  - A file that can't be read, or isn't UTF-8, is E0209 with exit code 1. It is added with its valid part, and the error points at the end of that. Nothing in it is parsed, and its name counts as `Resolution::Error`.
  - A `use` that failed defines its name as `Resolution::Error`, so uses of it stay quiet. An unknown first name that is a module or library gets the help `add use a;`.
  - Visibility is checked where a name, field or method is used; types that appear without being named are not checked.
- [ ] **Step 5: Run again.** Expected: PASS.
- [ ] **Step 6: Write `projects.md`, the error pages, update `resolve.md` and commit:** `feat: add modules`

---

### Task 2: `crust.toml`, libraries and the command line

**Files:**
- Create: `crust_driver/src/manifest.rs`, `tests/projects/{viewer,json_like,library_circle,bad_manifest}/`
- Modify: `crust_driver/src/{cli,pipeline,link,project}.rs`, `Cargo.toml`, `README.md`; page for E0210; `docs/compiler/projects.md`

**Interfaces:**
- Produces:

```rust
#[derive(Deserialize)] #[serde(deny_unknown_fields)]
pub struct Manifest { pub name: Spanned<String>, #[serde(default)] pub libraries: Vec<Spanned<String>>, #[serde(default)] pub link: Vec<Spanned<String>> }
pub fn read(session: &mut Session, folder: &Path) -> Option<Manifest>;       // problems become E0210 at their place in crust.toml
pub fn link(object: &Path, output: &Path, libraries: &[OsString]) -> Result<(), LinkError>;
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn manifest_errors() {
    // each is one E0210 at the right place: no name; `name = "2d"`; `nmae = "a"`; a broken string; a library folder that doesn't exist;
    // a library without src/lib.crust; two libraries with the same name; a library named like a top-level module, like an item in the root, or like the program itself; both main.crust and lib.crust;
    // two libraries that use each other (shows the circle)
}
#[test] fn one_library_used_twice_is_loaded_once() { /* viewer uses json_like and other; other uses json_like through another relative path */ }
#[test] fn libraries_see_only_what_they_list() { /* `other` can't `use viewer` or a library that only viewer lists: E0208 */ }
#[test] fn finds_the_project_from_inside() { /* `crust run` in viewer/src/shapes builds viewer */ }
#[test] fn building_a_library() { /* `crust build` in a library: exit 2, "a library can only be checked"; `check` works */ }
#[test] fn links_what_a_library_needs() { /* only `json_like` lists "extra/helper.lib", in its own folder; viewer builds and runs */ }
#[test] fn links_c_libraries() { /* link = ["user32.lib"], calls GetSystemMetrics; an unknown library gives the linker's message and its place in crust.toml */ }
#[test] fn flags_take_no_value() { /* `--release=false`: exit 2, "`--release` takes no value" */ }
#[test] fn output_can_be_a_folder() { /* `-o out/` and an existing folder `out`: out/NAME.exe */ }
#[test] fn printed_paths_use_one_kind_of_slash() { /* `built build/debug/viewer.exe` */ }
```

- [ ] **Step 2: Run:** `cargo test -p crust_driver`. Expected: FAIL.
- [ ] **Step 3: Implement.** Libraries are told apart by their folder, after `..` and links are resolved. Names are unique in the whole program, also between libraries that don't know each other. The `link` entries of all libraries are collected, each once, in the order of the libraries; one with a `/` or `\` is relative to its own `crust.toml`. `crust.toml` goes into the `SourceMap`, so errors in it look like all others: `toml::de::Error` and `Spanned` give byte ranges.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Remove the fixed entries from milestone 1's known problems, write the pages and commit:** `feat: add projects and libraries`
- [ ] **Step 6: Review** Tasks 1 and 2 together.

---

### Task 3: Many threads

Measured on 2026-12-23 for 100,000 lines on one thread: lexing 37 ms, parsing 41, names 20, HIR 42, types 24, MIR 41, initialization 39, `simplify` 9; together 253 ms. All but part of the names can run in parallel.

**Files:**
- Create: `crust_source/src/parallel.rs`
- Modify: `crust_source/src/interner.rs`, `crust_syntax/src/lexer/mod.rs`, `crust_hir/src/lower.rs`, `crust_typeck/src/check.rs`, `crust_mir/src/build/mod.rs`, `crust_driver/src/pipeline.rs`, `crust_driver/tests/{speed,projects}.rs`, `docs/compiler/overview.md`

**Interfaces:**
- Produces:

```rust
/// Runs `work` on every item and returns the results in the order of the items. Small jobs stay on the calling thread.
pub fn map<T: Sync, R: Send>(items: &[T], weight: impl Fn(&T) -> usize, work: impl Fn(&T) -> R + Sync) -> Vec<R>;
pub fn thread_count() -> usize;       // CRUST_THREADS if set, else the number of processors, at most 16
impl Interner { pub fn absorb(&mut self, other: Interner) -> Vec<Symbol>; }      // old symbol -> new symbol
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn results_keep_their_order() { /* 10,000 items whose work takes different times */ }
#[test] fn a_panic_in_one_job_reaches_the_caller() { /* and the other threads end */ }
#[test] fn output_does_not_depend_on_threads() {
    // 200 random projects of 1 to 30 files, half of them with mistakes: errors, `--dump=mir` and `--dump=llvm-ir` are equal for CRUST_THREADS=1, 3 and 32
}
```

- [ ] **Step 2: Run:** `cargo test -p crust_source -p crust_driver`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - Scoped threads take jobs from a shared counter, in groups of about 2,000 source lines. Each has a 256 MB stack, of which Windows only provides what is used.
  - Files: read and lex each with its own interner; take the interners in, one after the other in module order; give the tokens their final symbols and parse, with the shared interner only read.
  - Signatures, structs, enums and constants come first, on one thread. Then two rounds over all functions, with the same gate between them as today: HIR and types; then, only if the whole program has no error, MIR, the initialization check and `simplify`.
  - In each round a function has its own `Diagnostics` and `Overlay`. Both are taken in by function order. The ids of types in MIR are translated with the `Remap`.
  - If a job panics, no new jobs start, the running ones end, and the panic continues in the caller.
- [ ] **Step 4: Run again.** Expected: PASS.
- [ ] **Step 5: Measure** with `speed.rs`, 100,000 lines in 200 files. Expected: at least twice as fast as with `CRUST_THREADS=1`, and a program of 100 lines no slower than before. If not, look for the stage that still waits.
- [ ] **Step 6: Update the overview and commit:** `feat: parse and check on all processors`
- [ ] **Step 7: Review.**

---

### Task 4: Debug information

Tried on 2026-12-23 with programs from Clang: LLVM's `lldb` 23.1.7 and Visual Studio 2026 both read this format. A hidden Visual Studio, driven through its automation interface, stops at a breakpoint and lists the variables in about 6 to 10 seconds, and shows enums, slices and text properly with display rules (`.natvis`) stored inside the `.pdb`. `vsdbg` alone can only be used by Microsoft's own editors, so tests don't use it.

**Files:**
- Create: `crust_codegen/src/{debug_info,visualizers}.rs`, `crust_driver/tests/debugging.rs`, `crust_driver/tests/visual_studio.ps1`, `tests/projects/debugging/`
- Modify: `crust_mir/src/{mir,print,verify}.rs`, `crust_mir/src/build/mod.rs`, `crust_codegen/src/{llvm,function,lib}.rs`, `crust_driver/src/{link,pipeline}.rs`, `docs/compiler/{mir,codegen}.md`, `README.md`

**Interfaces:**
- Produces:

```rust
// crust_mir
define_id!(ScopeId);   pub struct Scope { pub parent: Option<ScopeId>, pub span: Span }
// Body::scopes; `scope: ScopeId` in SlotDecl, Statement and Terminator. Every `let` opens a scope that lasts to the end of its block, so shadowed names stay apart
// crust_codegen
pub struct DebugInfo<'a>;      // one per module; wraps LLVM's DIBuilder, whose calls stay in llvm.rs
pub fn visualizers(input: &Input) -> String;      // the text of a .natvis file: `str`, slices, and every enum of the program
// crust_driver::link: also takes the .natvis file and writes NAME.pdb beside NAME.exe
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn scopes_keep_shadowed_names_apart() { /* MIR of `let x = 1; let x = x + 1; { let x = 2.0; }`: three scopes, one inside the other */ }
#[test] fn the_pdb_describes_the_program() {
    // llvm-pdbutil dump: functions `main`, `shapes::Circle::area`; lines of src/main.crust; types Circle, `slice<Circle>`, the fields of Circle at their offsets
}
#[test] fn lldb_stops_and_shows_variables() {
    // debug: breakpoint in shapes.crust; `frame variable` shows an i32, an f64, a struct, a pointer, the inner of two shadowed names; `bt` shows both functions with file and line
    // release: a breakpoint in a recursive function, which isn't inlined away, stops at the right line
}
#[test] #[ignore] fn visual_studio_shows_values() {
    // the same project through visual_studio.ps1: text as "héllo", `Number(4.25)`, `3 elements` with [0] to [2], `Some(…)` and `None` for an optional pointer
}
#[test] fn builds_are_repeatable() { /* the .exe is identical after building twice in one folder, and in two different folders */ }
#[test] fn a_running_program() { /* build again while it runs: exit 2, and the old .pdb still belongs to the old .exe */ }
#[test] fn a_pdb_in_use() { /* the file is held open: exit 2, the message names it; the old .exe is still there and runs */ }
#[test] fn debug_information_changes_no_code() { /* release: the instructions of every function are the same with and without it */ }
```

`lldb` needs a `python3.dll`; the test puts the folder that `python -c "import sys; print(sys.base_prefix)"` names on the `PATH`. If `lldb` still doesn't start, the test fails and says so; `CRUST_SKIP_LLDB=1` leaves it out on purpose.

- [ ] **Step 2: Run:** `cargo test -p crust_mir -p crust_codegen -p crust_driver`. Expected: FAIL.
- [ ] **Step 3: Implement.**
  - Module flags `CodeView` 1 and `Debug Info Version` 3. The compile unit says C++, because that decides how Visual Studio evaluates expressions.
  - Every instruction gets the line, column and scope of its MIR statement; checks and their panics get those of the operator. The start of a function gets its first line, so breakpoints stop after the parameters are stored.
  - Types: structs with their real offsets; `slice<T>`, `const_slice<T>` and `str` with `data` and `len`; `tuple<A, B>`; enums as a `tag` and a union with one struct per variant; an enum that uses null has only the struct. Fields without a name are called `_0`, `_1`, because the debugger can't read `0`. The `.pdb` has full paths of the source files, since Visual Studio needs them; the `.exe` has none. Pointers make recursive types possible: create them as placeholders first.
  - Display rules compare the tag as a number, `Condition="(int)tag == 1"`, or the pointer with 0 if the enum uses null.
  - Linker: `/debug /pdbaltpath:%_PDB% /natvis:FILE /incremental:no`, and in release `/opt:ref /opt:icf`, which `/debug` would switch off.
  - Always link in an empty folder beside the output, under the final names. An old `.pdb` in the same place makes the linker count up its "age", which changes the `.exe` (checked on 2026-12-23; the paths of the sources and of the `.natvis` don't change it).
  - Then replace the old files: rename the old `.pdb` out of the way, delete the old `.exe`, move the new two in. If a step fails, undo the ones before it and name the file that is in use.
- [ ] **Step 4: Run again,** then the ignored test: `cargo test -p crust_driver --test debugging -- --ignored`. The script stops only the Visual Studio process that it started. Expected: PASS.
- [ ] **Step 5: Look at it once by hand:** open `tests/projects/debugging` in Visual Studio with `devenv /debugexe`, step through it, and describe the steps in `README.md`.
- [ ] **Step 6: Measure:** checking and building 100,000 lines with and without debug information. Expected: LLVM's part grows by less than 40%. More than that goes to the owner as a question, with numbers.
- [ ] **Step 7: Update the pages and commit:** `feat: add debug information for Visual Studio`
- [ ] **Step 8: Review.**

---

### Task 5: Finish

- [ ] **Step 1: Write a real program** as `tests/projects/calculator`: a library `scan` that splits text into tokens and a program that parses and evaluates expressions from an array of examples, with enums, slices, `str`, `match`, modules, `alias` where the rule asks for it, and pointers into an array as its tree. About 300 lines. Note everything that was awkward in the decisions page; that list goes into the plan for milestone 3.
- [ ] **Step 2: Extend `robustness.rs`** with random edits to whole projects: lines moved between files, files renamed or removed, `crust.toml` damaged. Expected: no panic, no endless loop.
- [ ] **Step 3: Update `overview.md`, `README.md` and the spec:** its status line, and the choices from both plans that the owner has confirmed.
- [ ] **Step 4: Run everything,** the ignored tests too. Commit: `test: add a real program and damaged projects`
- [ ] **Step 5: Final review.** Gemini, adversarial, over `main..milestone-2b`, with the Review Focus above as the question. Fix real findings test first. Then write `2026-12-23-milestone-2b-decisions.md` and ask the owner about merging.

---

## Spec coverage

| Spec | Where |
|---|---|
| 1 Goal 5: debug information in Visual Studio | Task 4 |
| 1 Goal 4: linear stages; 100,000 lines in a second | Tasks 3, 5 |
| 3.8 Modules, `use`, `pub`, `crust.toml`, no library circles | Tasks 1, 2 |
| 6.4 Errors across files | Task 1 |
| 6.5 Files and functions in parallel, results ordered by id | Task 3 |
| 6.6 One module for the whole program, libraries included | Tasks 1, 2 |
| 6.7 Linking C libraries | Task 2 |
| 6.8 `crust build`, `run`, `check` on projects | Task 2 (`crust test`: milestone 5) |
| 7 Error, run and speed tests | Every task |
| 9 Milestone 2: modules, debug information | Tasks 1–4 |
