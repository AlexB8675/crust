# Crust: language and compiler design

Status: approved on 2026-12-23. Milestones 1 and 2 of [section 9](#9-building-it) are built: everything here except
generics, traits, `for`, ownership, macros, attributes, closures and the standard library.

Each choice is marked **[decided]** (made by the language's owner) or **[proposed]** (filled in
by Claude, open to change). Choices that came up later, in the plans for the milestones, are in
[section 11](#11-choices-from-the-plans). Syntax in examples is as intended for v1.

## 1. Intent

Crust is a general-purpose, low-level, compiled language: C's directness with Rust's modern
conveniences, and without the borrow checker, references or lifetimes.

- What C lacks: generics, proper objects, modules and libraries. **[decided]**
- What Rust gets wrong: the borrow checker, lifetime constraints, and how much rewriting a small
  change causes. Trait bounds are fine. **[decided]**

### Goals

1. **Fast programs come first.** LTO, aggressive optimization, inlining and vectorization are
   required. **[decided]**
2. **A clean, readable compiler, written in Rust,** where every stage is planned and documented.
   HIR and MIR each have a printer, debug views and tests. **[decided]**
3. **Clear errors and real recovery.** One run reports every independent mistake. **[decided]**
4. **Fast algorithms** in the compiler: each stage scales close to linearly. **[decided]**
5. **A full compiler:** source to a working `.exe`, debug and release, with debug information
   that works in Visual Studio. **[decided; debug information proposed]**

When goals conflict **[proposed]**: correct output, then program speed, then good errors, then
readable compiler code, then compile speed.

### Targets **[proposed]**

- Release builds within 10% of the same program in C under `clang -O3`, over a benchmark set.
- 100,000 lines checked in under one second, not counting LLVM.
- Invalid source never crashes the compiler.

### Not in v1

- Package manager, prebuilt binary libraries, reading C headers, networking, threads, async.
  **[decided]**
- Procedural macros and the full power of Rust's `macro_rules!`. Both are planned for later.
  **[decided]**
- Incremental compilation, a language server, backends other than LLVM, a self-hosted compiler.
  **[proposed]**

### What would make this a failure

- Lifetimes, or anything that spreads through signatures the same way, coming back.
- Undefined behaviour that is not written down in section 5.
- A stage nobody can inspect or explain.

## 2. The language at a glance

```
use std::fs;
use json;

trait Shape {
    fn area(*const self) -> f64;
}

struct Circle { radius: f64 }              // plain data: copies

impl Shape for Circle {
    fn area(*const self) -> f64 { 3.14159 * self.radius * self.radius }
}

struct Canvas<T: Shape> {
    name: String,                          // has a destructor, so Canvas moves
    shapes: List<T>,
    selected: Option<*T>,                  // points into `shapes`
}

impl<T: Shape> Canvas<T> {
    fn total(*const self) -> f64 {
        let mut sum = 0.0;
        for s in &self.shapes { sum += s.area(); }
        return sum;
    }
}

fn main() -> Result<(), Error> {
    let text = fs::read_file("config.json")?;
    let value = json::parse(&text)?;
    println!("{}", value);
    return Ok(());
}                                          // `value` and `text` are freed here
```

## 3. Language rules

### 3.1 Values, moves and destructors

- A type has a destructor if it implements `Drop` or contains a field that does. Such types
  **move**; all others are plain data and **copy**. Destructors run automatically.
  **[decided]** There is no `derive(Copy)`. **[proposed]**
- Using a moved variable is a compile error. **[decided]**
- Generic values are treated as moving. Copying one requires `T: Copy`, which plain data
  satisfies automatically. **[proposed]**
- Moving one field out of a local struct is allowed if the struct has no `Drop` of its own. The
  remaining fields are freed at the end of the scope. Assigning the field again makes the struct
  whole. **[proposed]**
- Moving a value out through a pointer or an index is a compile error, because it would be freed
  twice. The explicit operations are: **[proposed]**

  | Operation | Effect |
  |---|---|
  | `take(p)` | Moves the value out. The memory now counts as uninitialized. |
  | `replace(p, v)` | Moves the old value out and puts `v` in its place. |
  | `write(p, v)` | Stores `v` without freeing what was there. |
  | `drop_in_place(p)` | Frees the value and leaves the memory uninitialized. |
  | `*p = v` | Frees the old value, then stores `v`. |

- Order **[proposed]**: locals are freed in reverse order of declaration, fields in declaration
  order. A temporary is freed at the end of its statement, or before the body for an `if` or
  `while` condition. Taking the address of a temporary in a `let` is an error.
- Evaluation is strictly left to right, receiver first. In an assignment the right side is
  evaluated before the place. **[proposed]**

### 3.2 Pointers

- `*T` reads and writes; `*const T` only reads. No references exist. **[decided]**
- Receivers are `self` (consumes), `*self` (modifies) and `*const self` (reads). **[decided]**
- `&x` gives `*T` when `x` is `let mut`, otherwise `*const T`. `*T` converts to `*const T`
  implicitly; the reverse needs a cast. `const` is shallow, as in C. **[proposed]**
- `.` works through any number of pointers, and through `Box`. **[proposed]**
- `p[i]` and `p + n` work as in C and are unchecked. **[proposed]**
- Pointers are not tracked and may dangle. **[decided]**
- `*T` is never null. A pointer that may be null is `Option<*T>`, at the same size. **[proposed]**
- There is no `unsafe` keyword. **[proposed]**

### 3.3 Types

- Integers `i8`–`i128`, `u8`–`u128`, `isize`, `usize`; `f32`, `f64`; `bool`; `char`; tuples;
  arrays `[T; N]`. Conversions use `as`. **[proposed]**
- Slices are a pointer and a length: `*[T]` and `*const [T]`. **[proposed]**
- `String` owns UTF-8 text. `str` is a read-only pointer and length that copies freely. String
  literals are `str`; `c"text"` is a null-terminated `*const u8`. **[proposed]**
- The compiler orders struct fields for size and alignment. `#[repr(C)]` keeps declaration
  order. **[proposed]**
- `const` is a compile-time value. `static` and `static mut` are global variables with
  compile-time initial values; their destructors never run. **[proposed]**

### 3.4 Structs, enums, traits and generics

- Structs with methods, plus traits as interfaces. No class inheritance. **[proposed]**
- Generic bounds are required and checked once, at the definition. **[decided]**
- Traits have associated types and constants, default methods, supertraits and `where` clauses.
  Integer constants can be generic parameters, for array lengths, but v1 has no arithmetic on
  them in types (`[T; N + 1]`). **[proposed]**
- Any module may implement any trait for any type. Two implementations that overlap anywhere in
  the program are an error. This replaces Rust's orphan rule. **[proposed]**
- Dynamic dispatch uses `*dyn Trait` and `Box<dyn Trait>`. Methods that take `self` by value or
  have generic parameters cannot be called through `dyn`. **[proposed]**
- Types are inferred inside functions. Signatures are always written out. **[proposed]**

### 3.5 Loops and patterns

Loops and patterns follow Rust's rules, with pointers in place of references. **[decided]**

```
for s in &self.shapes { s.size += 1; }     // a pointer to each element; the list stays
for &n in &numbers { total += n; }         // a copy of each element; plain data only
for s in names { archive.push(s); }        // moves the list; each element is yours
for s in events.drain() { handle(s); }     // moves the elements out; the list stays, empty

match self {                               // `self` is a pointer, so names bind pointers
    Null         => print!("null"),
    Number(n)    => print!("{}", n),
    Array(items) => for item in items { item.print(); },
}
```

- What follows `in` is an ordinary expression: `list` moves the list, whatever its elements are,
  and `&list` takes its address. Using a moved list is an error that suggests `&list`.
- `&list` gives `*T` elements when the list can be modified, otherwise `*const T`.
- Matching on a value moves or copies its contents. Matching on a pointer binds pointers to the
  contents, so inspecting an object never moves out of it.
- `&name` in a pattern matches a pointer and copies what it points to.

Details **[proposed]**:

- `for` works on any type that implements `IntoIterator`. `List<T>`, `*List<T>` and
  `*const List<T>` each have their own implementation, as in Rust.
- Leaving a loop early frees the elements that a moved list or a `drain` had not reached.
- `drain` takes over the list's memory and leaves the list empty, so pushing to the list inside
  the loop is safe. Afterwards it gives the memory back, unless the list has allocated its own.
  The list must not be moved or freed during the loop.
- Growing a list inside `for s in &list` can leave the loop with a dangling pointer, which is
  undefined behaviour (section 5).

### 3.6 Closures **[proposed]**

- One trait, `Fn(A) -> R`, instead of Rust's three. A closure that would move a captured value
  out of itself is rejected. Calling one takes `*alias self`, so it may change its captures.
- `|x| ...` captures by pointer; `move |x| ...` captures by copy or move. Returning or storing a
  non-`move` closure gives a warning, because its captures would dangle.

### 3.7 Errors, panics and arithmetic

- `Option`, `Result` and `?`, which converts errors through `From`. **[proposed]**
- A panic prints a message with its source location and ends the program. It does not unwind, so
  destructors do not run. **[proposed]**
- There are three builds. A **debug** build isn't optimized and checks the program while it runs. A
  **release** build is optimized and checks nothing. A **dev** build is a release build with the checks
  of a debug build. **[decided]**
- A check that fails panics. The checks look for:
  - integer overflow, and shifting by the type's width or more. A release build wraps, and uses the low
    bits of the shift. **[proposed]**
  - an index or a range that isn't inside its array, slice, list or text. `get_unchecked` is never
    checked. **[decided]**
  - dividing by zero, dividing the smallest integer by -1, a range that cuts a character of a text in
    half, and the condition of a `match` arm that changes the matched value to one that no later arm
    covers. **[proposed]**
- Apart from overflow and shifts, what a check would find is undefined in a release build (section 5).
  **[decided]** for indexes and ranges, **[proposed]** for the others.
- What a program says itself, such as `panic!`, `assert!` and `unwrap()`, is in every build.
  **[proposed]**
- Converting a float to an integer clamps to the integer's range; NaN becomes 0. **[proposed]**
- Loops that never end are allowed. Running out of stack ends the program. **[proposed]**
- A calculation or an index that the compiler knows to fail is an error in every build. **[proposed]**

### 3.8 Modules and libraries

- One module per file, folders nest modules, items are private unless `pub`. **[proposed]**
- `use` brings names in **[decided]**: `use a::b;`, `use a::{b, c};`, `use a::b as d;`. `pub use`
  also makes the name available to other modules. There are no `mod` declarations, because files
  and folders already define the modules. **[proposed]**
- A library or program is a folder with a `crust.toml` that names it, lists the folders of the
  libraries it uses and any C libraries to link. Libraries cannot depend on each other in a
  circle; modules inside one can. **[proposed]**

### 3.9 Macros

- Rust's `macro_rules!` core: patterns, `$x:expr` fragments, repetition, `name!(...)`. Macros are
  ordinary items, made visible with `pub` and brought in with `use`. **[decided in outline]**
- Names inside a macro resolve where the macro was defined. **[proposed]**
- In v1 **[the split is proposed]**: the fragments `expr`, `ident`, `ty`, `literal`, `block` and
  `tt`; repetition; macros used as expressions, statements or items; and macros that call macros,
  themselves included, up to a depth limit.
- Later **[decided; the list is proposed]**: the remaining fragments, nested repetition, macros
  that generate imports or other macros, and procedural macros, including custom derives.
- `print!`, `println!`, `format!`, `panic!` and `assert!` are built in, because their format
  strings are checked at compile time. **[proposed]**

### 3.10 Attributes

Attributes are part of v1 **[decided]**; the set is **[proposed]**. Unknown ones are an error.

| Purpose | Attributes |
|---|---|
| Generated code | `derive(Debug, Eq, Ord, Hash, Clone)` |
| Layout | `repr(C)`, `repr(packed)`, `repr(align(N))` |
| Speed | `inline`, `inline(always)`, `inline(never)`, `cold`, `target_feature(...)`, `fast_math` |
| Building | `cfg(...)`, `test`, `link(...)`, `export(...)` |
| Diagnostics | `must_use`, `deprecated`, `allow(...)`, `deny(...)` |

`fast_math` lets floating-point operations be reordered and combined. It does not assume that
NaN or infinity never occur.

## 4. Aliasing

### 4.1 The rule **[decided]**

Pointer parameters are restrict by default, and `alias` turns that off.

> If memory that a pointer parameter points to is modified while the function runs, it may only be
> accessed through that parameter. This does not apply when the parameter is marked `alias`, or to
> accesses through another parameter marked `alias`. Breaking this rule is undefined behaviour.

Details **[proposed]**:

- "Points to" means the object itself, and elements reached from the parameter by arithmetic or
  indexing. It does not extend through pointers stored inside the object: `self` covers a list's
  pointer and length, not its elements.
- What counts is the pointer that the arithmetic starts from: `q + (p - q)` is reached from `q`, even
  though it has the address of `p`. A pointer made from a number is reached from every pointer that
  the number was made from.
- "While a function runs" includes everything it calls.
- It applies to parameters of type `*T`, `*const T`, slices, `str`, an `Option` of these, and
  pointer receivers. `*const` is no exemption: it means "I won't write through this", not "nobody
  will write to this".
- It does not apply to local variables, struct fields or return values. Storing two pointers to
  the same object is always fine.
- Marking either parameter of an overlapping pair is enough. If the other access is not through a
  parameter (a stored pointer, a global, a callback), mark the parameter itself.
- `alias` is written only on parameters and does not create a different type: `*alias T` and `*T`
  convert freely. An implementation may add `alias` to a trait's method.
- `alias struct Node { ... }` marks every pointer to that type. It suits graph and list nodes,
  locks and atomics. A type that contains such a type by value is treated the same way.
- `*dyn Trait` parameters are always `alias`, since the real type is unknown.
- `Drop::drop` takes `*alias self`, because freeing a child may touch its parent.
- Pointers in `extern` declarations are `alias`, since C promises nothing.
- A closure's parameters, and its hidden pointer to its captures, are `alias`. Closures often
  receive pointers to variables they also captured, and inlining usually recovers the speed.
- There are no type-based rules. Reading memory as a different type is allowed, as long as the
  memory is initialized and the value is valid for that type (section 5).

### 4.2 Where overlap really happens

Measured as C equivalents under Clang 23.1.7 at `-O3`; every case was correct at `-O0`.

| Pattern | Without `alias` | Mark |
|---|---|---|
| `button.fire()`, where the callback changes the button | Wrong result | `*alias self` |
| `connect(n, n)`: the same object twice | Wrong result | either parameter |
| `canvas.grow_all(canvas.selected)`: a pointer into the object's own data | Wrong result | `by: *alias Circle` |
| A pointer to a global, while using that global | Wrong result | the parameter |
| Copying forward within one array | Wrong result | either parameter |
| Summing into an element of the same array | Wrong result | either parameter |
| `swap(x, x)`, `add(v, v, w)` | Correct in practice, still undefined | either parameter |
| Reading the same data twice, as in `dot(w, w)` | Always allowed | nothing |

Not measured, but follows from the rule: `list.retain(f)` where `f` uses the same list. Library
functions that take a closure document this. `push_str` and `extend` accept the list's own contents,
because growing would otherwise free what they are reading.

The test to apply to each pointer: can the memory it points to be written some other way while
this function runs, through another parameter, a stored pointer, a global, a callback or another
thread?

### 4.3 Safeguards **[proposed]**

1. Error: the same variable passed twice to parameters where one is written.
2. Warning: an argument reached through another argument, as in
   `canvas.grow_all(canvas.selected)`.
3. `--assume-alias` builds the program with the rule switched off. If a release-only bug
   disappears with it, the cause is a missing `alias`.
4. After v1: a checked build that stops when the rule is broken.

## 5. Undefined behaviour

This is the complete list for v1. Anything not listed has defined behaviour. **[proposed]**

1. Breaking the aliasing rule in section 4.
2. Accessing memory through a pointer that is dangling, out of bounds or misaligned, or freeing it
   twice. Pointer arithmetic that leaves the array it started in, other than to one past its end.
3. In a release build, whatever a check of the other builds would find, except overflow and shifts: an
   index or a range that isn't inside its array, slice, list or text, a range that ends before it starts
   or cuts a character in half, dividing by zero or the smallest integer by -1, and changing a matched
   value to one that no later arm covers.
4. A `*T` or `*const T` that is null.
5. Reading uninitialized memory, including the padding between struct fields.
6. A value its type does not allow: a `bool` other than 0 or 1, an unknown enum tag, an invalid
   `char`, or a `str` that is not UTF-8.
7. Writing to a string literal or a constant.
8. Two threads accessing the same memory without synchronization, when one of them writes.
9. Breaking the stated conditions of a function named `*_unchecked`.
10. Calling a C function with the wrong signature.

Every entry gets a page with an example, the symptom, and how to avoid it.

## 6. Compiler

### 6.1 Stages

```
source files
  -> lex and parse          AST, with error nodes
  -> cfg, imports, macros   resolve imports and macro names, then expand
  -> resolve names          every name points at a definition
  -> build HIR              simplified tree, not yet typed
  -> type check             types, traits, method lookup
  -> build MIR              control-flow graph, still generic
  -> move check             use after move, uninitialized variables
  -> destructors            place drops, remove flags that are statically known
  -> specialize generics    one copy per set of types actually used
  -> optimize MIR           fewer copies, build return values in place
  -> LLVM IR -> optimize -> object file -> link
```

HIR and MIR as separate, documented stages are **[decided]**. The order is **[proposed]**.

- Expansion keeps a queue of macro calls still to expand and works until it is empty. In v1, macro
  names are all known before it starts. Macros that generate imports or macros will only need to
  add names while the queue runs, not a new stage.
- Macros receive and return tokens, with their source positions and expansion history. Procedural
  macros can later use that same boundary. How their code runs at compile time is left open.
- Moves and destructors are handled on MIR because `?`, `break` and conditional moves need a
  control-flow graph.
- Errors in generic code are found once, before specialization.
- Drops of a generic `T` stay in MIR as "drop T" and disappear in specialization when `T` has no
  destructor.

### 6.2 Crates **[proposed]**

| Crate | Job |
|---|---|
| `crust_source` | Files, spans, line lookup, interned names |
| `crust_diagnostics` | Building, collecting and printing errors |
| `crust_syntax` | Tokens, lexer, AST, parser |
| `crust_expand` | `cfg`, macro lookup and expansion, macro name scopes |
| `crust_resolve` | Modules, imports, names |
| `crust_hir` | HIR, its builder and verifier |
| `crust_typeck` | Types, inference, traits |
| `crust_mir` | MIR, its builder, verifier, analyses and optimizations |
| `crust_mono` | Specializing generics |
| `crust_codegen` | The only crate that uses LLVM |
| `crust_driver` | The `crust` command, linking |

The standard library lives in `library/` and is written in Crust.

### 6.3 What every representation provides

AST, HIR and MIR each have **[decided for HIR and MIR, proposed for the AST]**:

- a page in `docs/compiler/`: its purpose, data structures, invariants, algorithms with their
  cost, and a worked example;
- a stable text printer, available as `crust build --dump=hir` and similar, for one function or
  the whole program;
- a verifier for its invariants, run after each pass in test and debug builds of the compiler;
- snapshot tests against the printed form.

MIR can also be written as a graph (`--dump=mir-graph`).

### 6.4 Parser and errors

- Hand-written recursive descent, with precedence climbing for expressions. **[proposed]**
- Recovery **[proposed]**: insert an obviously missing token, or skip to a safe point such as
  `;`, `}` or the start of an item. Failed parts become error nodes that later stages skip.
- A value whose type is unknown because of an earlier error causes no further errors.
  **[proposed]**
- Every error has a code, the source line, the cause, and a suggested fix when there is an
  obvious one: **[proposed]**

```
error[E0302]: `text` was moved and can't be used again
  --> src/main.crust:9:14
   |
 7 |     let copy = text;
   |                ---- moved here
 9 |     println!("{}", text);
   |                    ^^^^ used after the move
   |
   = help: use `text.clone()` if you need both
```

- Errors in macro output show both the call and the line inside the macro. **[proposed]**

### 6.5 Algorithms **[proposed]**

- Names are interned; types, items and nodes are stored in arrays and referred to by 32-bit ids.
- Type inference uses union-find. Trait implementations are indexed by trait and outermost type.
- Dataflow analyses use bitsets, with a worklist in reverse postorder.
- Files are parsed, and function bodies checked, in parallel. Results are ordered by id, so the
  same source always gives the same output.

### 6.6 Making programs fast

- Release builds put the whole program, libraries included, into one LLVM module and run the
  `-O3` pipeline over it. This gives LTO by construction. Splitting it up for faster builds comes
  later. **[proposed]**
- Restrict parameters become LLVM `noalias`. In a function with any `alias` parameter, the
  compiler uses alias metadata for each pair instead, because `noalias` would also cover the
  `alias` pointer. LLVM 23 misreads scopes once a function is inlined into a loop, so they are used
  before that and then removed. Slices, `str` and `dyn` pointers are passed as two separate
  values. Tested in LLVM IR: with only `by` marked in `grow_all`, the result was correct, the
  length was read once and the loop still vectorized. **[proposed]**
- `for` loops and slice operations read the pointer and length once. **[proposed]**
- Panic paths are marked cold and kept out of line. **[proposed]**
- Loop counters that provably cannot overflow are marked so for LLVM. **[proposed]**
- LLVM is told that memory is read-only only when the compiler has proved it, never because of
  `*const`. **[proposed]**
- Explicit vector types such as `f32x8`, and `target_feature` for individual functions.
  **[proposed]**
- Release builds target `x86-64-v3` (AVX2) by default; `--cpu` selects another. **[proposed]**
- One global allocator, plus an `Arena` in the standard library. **[proposed]**

Measured on this machine with C equivalents: a `usize` list loop ran about 5 to 6 times faster
with the overlap rule than without it. These are small loops in cache, so they show what blocks the
optimizer rather than what whole programs will gain.

Bounds checks were measured with Crust itself on 2026-12-25. They cost nothing in a loop that runs to
the length they check against, because LLVM removes them there. A loop that runs to another number,
such as the used part of a buffer, was 4 to 10 times slower with them, because it could no longer work
on several values at once. That is why release builds have none. Five whole programs were equally fast
with and without them, and a loop that sorts was 20 % faster with them, because LLVM happens to arrange
it better. Telling LLVM that every index is in range, without checking it, gained nothing.

### 6.7 LLVM and linking

- LLVM 23.1 through the `llvm-sys` crate, version 231. LLVM through Rust bindings is
  **[decided]**; the crate is **[proposed]**. A small safe wrapper inside `crust_codegen` holds all
  the `unsafe` code.
- It links to `LLVM-C.lib` and `LLVM-C.dll` from the installed LLVM. Tested on 2026-12-23: a Rust
  program built, optimized and linked an `.exe` this way, with the Visual Studio linker.
- Inkwell was the first choice. Version 0.11.0 needs `llvm-config` and the C headers, which the
  installed LLVM lacks, so it would have required a separate 275 MB LLVM package.
- Windows x64 first. Linux must stay possible. **[proposed]**
- Passing structs to C by value follows the Windows x64 rules, which LLVM does not apply by
  itself. Crust's own calls use a faster internal convention. **[proposed]**

### 6.8 The `crust` command **[proposed]**

`crust build`, `run`, `check`, `test`, and `crust explain E0302`. Without an option, the build is a
debug build. `--dev` and `--release` select the others.

## 7. Testing **[proposed, except where section 6.3 says decided]**

- **Error tests:** a source file and the exact errors expected. Every error code has one.
- **Snapshot tests** for the AST, HIR and MIR printers.
- **Run tests:** programs with expected output, in every build.
- **Aliasing tests:** every row of section 4.2, with and without `alias`.
- **Speed tests:** key loops must still vectorize; the benchmark set is compared with C.
- **Fuzzing:** random input never crashes the lexer or parser.

## 8. Approaches considered

| Question | Options | Choice |
|---|---|---|
| Cleanup | `defer`: nothing hidden, but manual frees. Automatic destructors: less to forget, but moves must be tracked. | Destructors **[decided]** |
| Generics | Bounds checked at the definition: errors found early. Checked per use: less to write, but errors come late. | Required bounds **[decided]** |
| Aliasing | No rule: about 5 to 6 times slower on list loops. Mixed rule based on types: as fast in tests, fails in fewer cases, but needs two undefined-behaviour rules. Restrict by default with `alias`: one rule, fails silently if `alias` is forgotten. | Restrict by default **[decided]** |
| Checks while a program runs | In every build: a mistake always ends the program, but some loops are 4 to 10 times slower. In every build, with a switch: fast for those who ask for it. Not in release builds: those are always fast, but a mistake is undefined there, so a `dev` build has both speed and checks. | Not in release builds, and a `dev` build **[decided]** |
| Compiler structure | Syntax tree straight to LLVM: least code, but destructors and moves become fragile. Stages with HIR and MIR: more code, each part inspectable. On-demand stages for incremental builds: best for editors, costly up front. | Stages with HIR and MIR **[decided]** |

## 9. Building it

This is too large for one plan. Each milestone gets its own plan and ends with a compiler that
works end to end. **[proposed]**

1. **First executable:** link LLVM from Rust; functions, integers, floats, `if`, `while` and
   scalar `extern` calls, through every stage, with printers, error reporting and a release build.
   Every name and source position carries its macro expansion from the start, even though
   expansion does nothing yet.
2. **Data:** structs, enums, `match`, pointers, arrays, slices, `str`, modules, `panic!`, the
   aliasing rule, and debug information for Visual Studio.
3. **Abstraction:** generics, traits, operators, iterators, `for`, `Option` and `Result`.
4. **Ownership:** moves, destructors, `take` and `replace`, `?`, `Box`, `List`, `String`.
5. **Macros and attributes:** expansion, derives, formatted printing.
6. **Closures and `dyn`.**
7. **Standard library and the JSON tool,** the first real program. **[decided]**
8. **C structs by value and the 2D game** on an existing C library, plus the benchmark set.
   **[game decided]**

## 10. Left to the builder

Internal data layouts, exact error wording, the names of helper functions, the hash function and
list growth policy in the standard library, and the choice of test and benchmark crates.

## 11. Choices from the plans

The design left these open. They were made in the plans for milestone 2, which the owner approved
as a whole, and are built. Smaller ones are on the pages with decisions beside the plans.

**Data and pointers**

- A variant is written `Value::Null`, or `Null` after `use Value::Null;`. A plain name in a pattern
  that equals a variant of the matched type is an error, since it would fit everything.
- Arrays and slices take a `usize` as index, pointers also an `isize`.
- `p[i]` on a pointer to an array is the element `i` of that array, with a check, and will be the
  same for lists. In C it would step over whole arrays, which `*(p + i)` does here.
- `&s[1..3]` on a `str` is a `str`, and cutting a character in half is a mistake (3.7). `==` compares the text.
- Built-in types only have the methods `len()`, `as_ptr()`, `get_unchecked(i)` and `as_bytes()`.
- A `static` without `mut` is in read-only memory.
- A struct literal in a condition needs parentheses.
- A calculation with only constants that overflows is an error.

**Modules and libraries**

- A `use` path always starts at the top: with a module or item of the project's root, or with a
  library. There is no `crate`, `super` or `self`.
- In code, the first name of a path is an item of the same module or something from a `use`.
- Types, functions and constants of a module share one set of names, and none may be called like a
  module directly below.
- What is private can be used in its module and the modules below it: items, fields and methods.
  Variants are as visible as their enum, and modules always are.
- Only the library that defines a type can have an `impl` for it, until there are traits.
- There is no `use` inside functions, and no `use a::*`.

**Debugging**

- `crust build` writes a `.pdb` beside the program, with `--release` too. `crust run` leaves debug information out, and
  its program is in `build/run`.
