# Milestone 3a, loops: implementation plan

> **For agentic workers:** use superpowers:executing-plans or superpowers:subagent-driven-development, task by task.

**Goal:** `loop`, `break` with a value, labels, and `for` over ranges, slices and arrays, as fast as a `while` written
by hand in every build.

**Architecture:** `for` is a node of its own in the HIR, because only the type checker knows what it goes through. The
MIR builder turns it into blocks with one hidden counter. There is no iterator object. Types that implement
`IntoIterator` come in 3c, beside this way and not instead of it.

**Tech stack:** Rust, LLVM 23.1 through `llvm-sys`. No new crates.

**Spec:** [language design](../specs/2026-12-22-crust-design.md), sections 3.5 and 9, and
[fast loops](../specs/2026-12-26-fast-loops-design.md), sections 2, 4 and 8.

## Constraints

- `unsafe` only in `compiler/crust_codegen/src/llvm.rs`, each with a `SAFETY` comment.
- Ids are 32 bits wide. Hash maps are only used to look something up, never iterated.
- The same input gives the same output, with one thread and with many.
- Invalid source never crashes the compiler, and one mistake gives one error.
- Each new error code has a page in `docs/errors/` with a wrong and a corrected example, and a case in `tests/ui`.
- Nothing here adds undefined behaviour. A `for` needs no check in any build.
- Tests come first and are seen to fail. Before every commit: `cargo fmt`, `cargo clippy` with `-D warnings`, and all
  tests in debug and optimized builds.
- Pages about a stage change together with the stage.

## The language

```crust
let first = loop { if ready(n) { break n; } n += 1; };          // a value from a loop
'rows: for y in 0..height { for x in 0..width { if done(x, y) { break 'rows; } } }
for i in 0..=255u8 { ... }                                      // 256 rounds
for x in &numbers { *x *= 2.0; }                                // a pointer to each value
for &x in &numbers { sum += x; }                                // a copy of each value
for (name, age) in people { ... }                               // people: [(str, i32); 3]
```

| Choice | Rule | Why |
|---|---|---|
| Value of a `loop` | The type of its `break`s. It never finishes if none of them has a value that arrives | As in Rust |
| `break` with a value in `while` or `for` | E0324 | They can end without a `break` |
| Labels | `'name:` before `loop`, `while` or `for`. The innermost loop with the name counts. An unknown one is E0213, a name that no variable could have is E0001. Not before blocks | As in Rust. Labels for blocks can come when somebody misses them |
| What is a label and what a character | `'name` is a label if `:` follows, or right after `break` or `continue`, unless a `'` follows the name | Forgotten quotes nearly always keep the errors that they have today. In `break 'a - 1`, E0213 says that a character needs a second quote |
| Ranges | `a..b` and `a..=b`, for every integer type, with or without parentheses. Only right after `in` | Ranges as values need generics (3b) |
| `a..` and `..b` | An error that says what is missing | `a..` can come with iterators |
| Going down, or in larger steps | Not yet: `while`, until 3c has `rev` and `step_by` | They are methods of a range value |
| `for x in s` | `s` is a `*[T]` or a `*[T; N]`: `x` is a `*T`. With `const`, it is a `*const T` | Section 3.5 of the design |
| `for x in a` | `a` is an array: `x` is a `T`, a copy | The same as moving the array, for plain data |
| `for x in &s`, where `s` is a slice | E0323, with the help to leave out the `&` | A pointer to a slice isn't a slice, as in Rust |
| Everything else | E0323. For a number, the help is `0..n`; for a `str`, `as_bytes()` | |
| The pattern | Must fit every value, like in a `let` (E0313) | As in Rust |
| When the parts are calculated | Once, from left to right, before the first round | Section 4 of the fast loops |
| The variable | New in every round. Changing it (`mut i`) doesn't change the next round | As in Rust |
| `break` and `continue` inside what follows `in` | Belong to the loop around the `for`, since this one hasn't started. Its own label isn't known there | As in Rust |
| `break` and `continue` in the condition of a `while` | Need a label, which can also be that of the `while`. Without one, they stay E0203 | As in Rust: it isn't clear which loop is meant |
| `{` after `break`, in a condition or after `in` | Starts the body, and isn't a value | As in Rust |
| Temporary values after `in` | Stay until the loop ends, so `for x in &[1, 2, 3]` works | As in Rust |
| Enums whose variants have no fields | `==` and `!=` work, and `as` gives the number of the variant as any integer, counted from 0 | As in C. The calculator needed it |

**Not in 3a:** ranges as values, `rev`, `step_by`, `zip`, ranges of `char`, wrapping arithmetic and comparing slices
come with 3c. `size_of` needs `::<T>`, so it comes with 3b. `i128` and `u128` need functions from a C library for
division, and get their own small plan.

## How a loop is built

Four ways to count were measured, for `usize`, `u32` and `i32`, with three loop bodies:

- **`a..b`:** `counter = a; while counter < b { … counter += 1; }`. The step can't overflow, and the compiler tells
  LLVM so. That made loops with `i / 64` and `i % 64` 25% faster when `i` is an `i32`, and changed nothing else.
  (The finished compiler doesn't show this gain, see the decisions.)
- **`a..=b`:** `if a <= b { counter = a; loop { … if counter == b { break; } counter += 1; } }`. It is right for the
  largest number too, and as fast as `a..b`. `while counter <= b` never ends there, and took up to 7 times as long.
  With a flag, as in Rust's `RangeInclusive`, the hint about overflow has no effect.
- **Slices and arrays:** a `usize` counter from 0 to the length.
- **Everything is read once.** Ends, pointers and lengths are copied before the first round, with `operand_before` and
  `keep`. The hint about overflow depends on it: if the body could change `b` in `a..=b`, the test for the end could
  miss it, and the counter would go past the largest number.
- **An array by value** goes through `keep` as well: it is copied if the body writes anything and the array could
  change. No new analysis decides about that. LLVM removed the copy of a local array in 11 of 12 cases by itself. What
  stays is an array behind a pointer: for the sum of 4,096 numbers or more, the copy makes it 2.3 to 3 times slower.
  There, `for &x in &p.numbers` needs none, and the page about loops says so.

`continue` goes to the block that counts on. In `a..=b`, that block starts with the test for the last value. `break`
goes behind the loop.

## Review focus

What a reader should try to break, most likely first:

- `continue` in a `for`, also from an inner loop with a label: the counter must go on.
- The largest and the smallest number: `0..=255u8`, `-128..=127i8`, `250..255u8`, `a..=b` with `a > b`.
- What the body changes although the loop has read it already: the ends, the slice, an array by value.
- `break` with a value that reads the variable that the loop's value goes to:
  `p = loop { … break P { x: p.y, y: p.x }; };`.
- Loops that never finish, or whose `break` can't be reached, and what comes after them.
- A quote that is a label for the lexer and a character for a person, or the other way round.

## Tasks

### 1. `loop`, labels, and `break` with a value

Files: `crust_syntax` (`token.rs`, `lexer/text.rs`, `ast.rs`, `parser/expressions.rs`, `parser/statements.rs`,
`parser/recovery.rs`, `print.rs`), `crust_resolve/src/bodies.rs`, `crust_hir` (`hir.rs`, `lower/mod.rs`, `print.rs`,
`verify.rs`), `crust_typeck` (`check.rs`, `pointers.rs`, `patterns.rs`, `errors/`), `crust_mir/src/build/`, codes
E0213 and E0324 with pages, and the pages `syntax.md`, `hir.md`, `typeck.md` and `mir.md`.

**Produces:**

```rust
// Token: the name without the quote.
TokenKind::Label(Symbol)

// AST. `While` and `WhileLet` get the same `label` field.
Loop { label: Option<Ident>, body: Block },
Break { label: Option<Ident>, value: Option<Box<Expr>> },
Continue { label: Option<Ident> },

// HIR. Labels are gone: each `break` names its loop.
define_id!(pub struct LoopId);      // counted per body, in the order in which the loops start
Loop { id: LoopId, source: LoopSource, body: ExprId },
Break { target: LoopId, value: Option<ExprId> },
Continue { target: LoopId },
pub enum LoopSource { Loop, While }
```

- **The lexer** runs on many files at once, and each file has its own symbols. `Token::translate` has to change those
  of labels too. It has a `_ => {}`, so the compiler wouldn't complain.
- **The parser** needs `loop`, `for` and labels in `starts_expression`, `starts_statement` and `statement_expression`.
  Two labels in a row are an error, and the second one isn't read recursively.
- **Lowering** replaces `in_loop: bool` by the list of loops around an expression, each with its label, its id and
  what it is.
- **`for_each_child`** visits the value of a `break`. `may_write`, the verifier and the constants depend on it.
  `not_constant` has a `_ => true`, so each new kind of expression has to be added there.
- **The type checker** keeps one entry per loop: the type that is expected, the type found so far and where, and
  whether a `break` was reached. `break` values agree on a type like the arms of a `match`. A `break` that can't be
  reached doesn't count, so `Never` still means that nothing after it runs. That includes `break return`. A `break`
  without a value has the type `()`, but as an expression it is `Never`, so errors need a reason of their own
  (`Because`) for it. Values of `break` are also checked for addresses of temporary values (E0316), through
  `check_kept_addresses` and `check_kept_parts`.
- **The MIR builder** stores the target of the value in `LoopBlocks`. `writes_too_early` is true for every `loop` with
  a struct, tuple or array as its value. Its `break`s can be anywhere in the body, so nothing searches for them.
- A function that ends in `while true { … }` without a value gets the help to write `loop`.

- [ ] **Tests**, seen to fail:

| Test | What it shows |
|---|---|
| lexer: `labels_and_characters` | `'a: loop`, `break 'a`, `continue 'a;` are labels. `'a'`, `break 'a'`, `f('a, 'b')`, `'ab'`, `'outer: while c != 'x'` are what they should be. |
| parser: `loops_with_labels`, `break_values` | Printed trees, also `break` alone before `}`, `,` and `;`. A label before a block or an `if`, and two labels, are one error with help. `if break { }` has a body. |
| driver: `labels_in_many_files` | Three files with different labels and names, on one thread and on many. Fails without the change to `translate`. |
| HIR: `breaks_name_their_loop` | Three loops inside each other, two with the same label. The verifier rejects a `break` whose loop isn't around it, a value for a `While`, and an id that is used twice. |
| typeck: `types_of_loops` | `let x: u8 = loop { break 1; };`, two `break`s that decide each other, one that never finishes, `loop { }` as the end of a function with a result. |
| ui: `loops.crust` | E0203, E0213, E0324, E0300 for two `break`s with different types and for `break;` beside `break 1;`, E0316 for `break &5`, a `loop` in a constant, one error each. |
| ui: additions to `no_value_yet.crust` | A variable that gets its value in a `loop`: before every `break` is fine, before only one of them is an error. |
| run: `loop_values.crust` | Values through nested loops, of large structs, and with the swap from the review focus, also from an inner loop. |

- [ ] **Write it**, and run all checks.
- [ ] **Commit:** `feat: loops with values and labels`.

### 2. `for` over ranges

Files: the same stages, `crust_mir/src/mir.rs`, `print.rs` and `verify.rs`, `crust_codegen/src/function.rs` and
`llvm.rs`, code E0323 with its page, and `codegen.md`.

**Produces:**

```rust
// AST
For { label: Option<Ident>, pattern: Pattern, values: Box<Expr>, body: Block },

// HIR
For { id: LoopId, pattern: Pattern, values: ForValues, body: ExprId },
pub enum ForValues { Range { from: ExprId, to: ExprId, inclusive: bool }, Each(ExprId) }

// MIR: an integer plus one. Only used where it fits, so LLVM may rely on that.
Rvalue::Next(Operand)
```

- `for` reads what follows `in` like a condition, so a struct literal there needs parentheses.
- After `..=`, a `{` that would be the body is a missing end. Today the parser would take it as the end.
- Names from the pattern are only visible in the body. The MIR builder opens a scope for them (`open_scope`), or a
  debugger doesn't show them.
- What follows `in` is outside of the loop: for the names, for `break`, and for the verifier.
- `For` also belongs into `not_constant`, `only_reads` (`overlap.rs`), `for_each_operand` and `origins.rs`.
- If an end never finishes, as in `0..return`, the type checker still knows the type of the counter, and nothing is
  built.
- Both ends have one integer type. If nothing decides it, it is `i32`. Until task 3, `Each` is E0323 for every type.
- `Next` becomes an `add nsw` for signed and an `add nuw` for unsigned types. It is the only addition with such a
  mark.
- The span of the test and of the step is the head of the loop, so a debugger stops there in each round.

- [ ] **Tests**, seen to fail:

| Test | What it shows |
|---|---|
| parser: `for_loops` | Printed trees, with a label, a tuple pattern, `0..n {` and `(0..n) {`. `for i 0..n`, `for in x`, `0.. {`, `0..= {` are one error each. |
| MIR: `for_over_a_range` | The printed blocks of `a..b` and `a..=b`, with `continue`. No `Assert` belongs to the loop itself. |
| codegen: `counters_never_overflow` | The marks for `i32` and `u8`. A normal `i += 1` has none. |
| codegen: `ranges_vectorize` | `s[i as usize] = i` over `0..n` and `0..=n`, with an `n` that isn't known, has vectors in dev and release builds. |
| codegen: `loop_variables_have_debug_information` | `i` is there, in a scope of its own. |
| ui: `for.crust` | E0323 for a number, a `bool` and a struct, E0300 for ends of two types, E0313 for `for 0 in 0..3`, `0..`, `..3`, floats, a `for` in a constant. |
| run: `ranges.crust` | All cases from the review focus, the order of `for i in a()..b()`, `continue` and `break` after `in`, a changed `mut i`, ends that the body or the other end changes. |

- [ ] **Write it**, and run all checks.
- [ ] **Commit:** `feat: for loops over ranges`.
- [ ] **Gemini** attacks tasks 1 and 2 with programs of its own, which run unchanged.

### 3. `for` over slices and arrays

Files: `crust_typeck/src/check.rs` and `patterns.rs`, `crust_mir/src/build/`, and the pages.

- `BodyTypes` keeps for each `Each` which kind it is: `Pointers` (slice, or pointer to an array) or `Copies` (array).
- The pattern is checked against the type of one value with the code of `let`, so it can follow pointers and take values
  apart. `finish_patterns` only knows `match` and `let` so far, and takes the type of the whole value. It needs the type
  of one value here. `report_missing` marks the pattern, not the whole loop.
- For `Pointers`, each round starts with `Offset { pointer, by: counter }`. For `Copies`, the pattern looks at
  `array[counter]`, without a check, so only the parts that it names are copied.
- `keep` decides about the copy of an array, as described above. A value without a place, such as the result of a call,
  isn't copied again. Constants are read through a pointer, so `keep` would copy them: `is_in_constant` tells them apart.

- [ ] **Tests**, seen to fail:

| Test | What it shows |
|---|---|
| typeck: `values_of_for` | The type of `x` for a slice and a pointer to an array, both with and without `const`, for an array, and for `&[1, 2, 3]`. |
| MIR: `arrays_are_kept` | No copy for an array without `mut` whose address isn't taken, for a constant, for the result of a call, and for a body that writes nothing. A copy for all others. |
| codegen: `local_arrays_are_not_copied` | The sum over a `mut` array has no `memcpy` in a release build. |
| codegen: `slices_vectorize` | `for x in s { *x = *x * by + 1.0; }` and a sum have vectors in dev and release builds. With a `restrict` parameter, there is no test for overlapping memory. |
| ui: additions to `for.crust` | `&s` for a slice, a `str`, a `*T`, a pattern that doesn't fit every value. |
| run: `for_each.crust` | Empty slices and arrays, values without a size, large structs, slices of a slice, writing through `x`, an array that changes during the loop (by `=`, by `+=`, in a field, through a pointer, as a `static mut`), a slice variable that changes, `for x in &[1, 2, 3]`, tuples. |

- [ ] **Write it**, and run all checks.
- [ ] **Commit:** `feat: for loops over slices and arrays`.

### 4. Comparing enums without fields

Files: `crust_typeck/src/check.rs`, `evaluate.rs` and `calculate.rs`, `crust_mir/src/build/expressions.rs`, and the
pages.

- `==`, `!=` and `as` work for an enum if none of its variants has fields. Both use `VariantOf`, so code generation
  stays as it is. An enum with one variant has no number in memory; `VariantOf` is then 0.
- `Needs::accept` only sees a `Type`, so it gets the types as well, to look at the variants.
- The left side is read before the right side runs, with `operand_before`, as for numbers.
- They also work in constants: `calculate::convert` and the comparison in `evaluate.rs` get a case for enums. `<` and
  the like stay E0301, and enums with fields get the help to use a `match`.

- [ ] **Tests**, seen to fail: `run/plain_enums.crust` (equal, different, one variant, inside structs, as an index, in
  constants, through pointers, `e == { e = E::B; E::A }`), and cases in `ui/operators.crust` and `ui/conversions.crust`.
- [ ] **Write it**, run all checks, and commit: `feat: compare enums without fields`.
- [ ] **Gemini's program** from the review of this plan mixes everything so far. It runs unchanged and becomes a test.

### 5. Random programs, real use and speed

- [ ] **Random loops:** `compiler/crust_driver/tests/loops.rs` makes random nested loops with labels, `break`,
  `continue`, values, both kinds of ranges near the ends of `u8` and `i8`, and arrays that change during the loop. The
  test runs each one itself with Rust's own loops, and compares the numbers with what the program prints in all three
  builds. `CRUST_SEEDS` makes it longer. Mistakes are planted to see that it finds them: `continue` skips the step,
  `<` instead of `<=`, the step before the test for the end, an end that is read in every round, a missing copy, a
  label that leads to the wrong loop.
- [ ] **Real use:** `tests/projects/calculator` and `scan` use `loop` and `for` wherever they fit, and enums for the
  scanner's signs. What stays awkward goes into the list for 3b.
- [ ] **Speed,** with the rules in section 4 of the strict aliasing design. Each loop of section 2 of the fast loops,
  and the three from "How a loop is built", as `for` and by hand, in all three builds: at most 1.1 times as long as by
  hand. Large arrays by value are measured and written down, but have no limit.
- [ ] **Pages:** sections 3.5 and 11 of the language design say what is built, and the fast loops get the
  measurements.
- [ ] **Gemini** reviews the whole branch. Findings are checked and repaired, and its programs become tests.
- [ ] **Commit:** `test: random loops`, `docs: record what loops cost`. 