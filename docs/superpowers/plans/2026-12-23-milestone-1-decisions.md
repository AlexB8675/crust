# Milestone 1: decisions

What was decided while building [milestone 1](2026-12-23-milestone-1-first-executable.md), where neither the
design nor the plan gave an answer, or the plan had to change. "If wrong" says what it takes to undo each one.

## Before the start

- Work on branch milestone-1 in the project folder, no worktree. Why: the repository is brand new and the user asked to build here. *If wrong:* none, the branch isolates it.
- `PrimitiveType` and `primitive()` live in `crust_syntax`, and `crust_resolve` re-exports them. Why: one list of type names instead of two. *If wrong:* moving one enum.
- `build()` returns unsimplified MIR; the driver runs `check_initialized`, then `simplify`; MIR text tests simplify first. *If wrong:* reordering two calls.

## Source files and errors

- `rust-toolchain.toml` uses channel "stable" (1.100.1 installed) with rust-version = "1.100", not a pinned number. Why: pinning by number makes rustup download a duplicate toolchain, and it failed here. *If wrong:* a later stable could change behaviour or lints.

## Tokens

- Token gains `starts_line: bool`. Why: the parser's missing-`;` rule needs to know about line breaks and parse() only receives tokens. *If wrong:* one field.
- E0002 also covers text that is never closed. Why: `extern "C` needs an error and the plan's table had no code for it. *If wrong:* renumbering one error.
- `[ ] . # ?` are lexed as tokens although this milestone never accepts them. Why: the plan says unsupported syntax is E0100, not an unknown character. *If wrong:* none.

## Parser

- `parse()` takes `&Interner`, not `&mut`. Why: it only reads names. *If wrong:* one signature.
- FnItem gains `signature_is_broken`, and names of such functions resolve to Resolution::Error. Why: otherwise a call to a half-parsed function gives a false E0301. *If wrong:* one field.
- Recovery also stops at a `let` that starts a line. Why: skipping it would lose the variable and cause false E0200s. *If wrong:* slightly more errors in garbage input.
- A stray `;` is accepted as an empty statement. Why: the plan only says `;` isn't needed after blocks. *If wrong:* stricter parsing later.
- `with_deep_stack()` (256 MB thread) lives in crust_syntax beside MAX_DEPTH, shared by tests and the driver. *If wrong:* moving one function.

## Names

- A function defined twice, or with a broken signature, resolves to Resolution::Error. Why: otherwise calls would be checked against the wrong one. *If wrong:* one line.
- Names that share no letter are never suggested. Why: the plan's limit (a third, rounded up) would suggest `y` for `x`. *If wrong:* one condition.

## HIR

- Float literals hold the value for f32 and for f64 (FloatValue) instead of one f64. Why: going through f64 rounds an f32 literal twice and can give the wrong number. *If wrong:* 4 bytes per literal.
- TypeRef is { kind, span } and Function.ret is Option<TypeRef>. Why: Task 6 must point at the written type. *If wrong:* one field.
- `break`/`continue` in a `while` condition is E0203, as in Rust. Why: the condition ends up inside the Loop, so it would leave the wrong one. *If wrong:* rejects odd code.
- The HIR printer writes the second variable named x as `x#2`. Why: otherwise shadowing can't be seen. *If wrong:* debug text only.

## Types

- A function used as a value is E0300 with "call it with `f()`". Why: the table has no code for it and function pointers come later. *If wrong:* another code.
- `==` and `!=` also work on bool, `<` and the rest only on numbers. Why: the plan doesn't say. *If wrong:* one table row.

## MIR

- Code that can't be reached is not built at all, rather than built and dropped by simplify(). Why: less work, same result. *If wrong:* none seen.
- `while true` has no exit edge, so code after it counts as unreachable and `let x; while true { x = 1; break; } x` is accepted. Why: it is the only way to write an endless loop now. *If wrong:* one match arm.
- Conditions with `&&`, `||` and `!` jump directly instead of storing a bool. Why: faster debug builds. *If wrong:* one function.
- .gitignore excepts compiler/*/src/build/. Why: the plan's `build/` rule hid the MIR builder from git. *If wrong:* none.
- `build()` has no guard for Type::Error. Why: the plan asks for one, but also says build() only runs without errors, and a function without a body would break the invariants. *If wrong:* one check.

## Checks for uninitialized variables

- Statement is an enum: Assign, Declare, Read, Change. Why: the last three mark what the source does to a variable, with exact spans, for check_initialized() only; simplify() removes them. A store alone has the span of the value, not of `x = 2`, and a `let` in a loop would look like a second assignment. *If wrong:* three variants.
- Declare is emitted only for a `let` without a value; variables with one in their `let` are not analyzed at all. Why: keeps the check linear in functions with very many variables. *If wrong:* none for results, only speed.
- One pass computes both sets instead of two separate analyses. Why: same results, half the work. *If wrong:* none.
- A value that nobody uses (`a + 1;`) is not computed, but its overflow and division checks stay. *If wrong:* a few extra steps in the MIR.

## Generated code

- `as` to the same type is allowed for every type, so `true as bool` is no longer an error. Why: the message "`bool` can't be converted to `bool`" made no sense. *If wrong:* one line.
- Generated functions also get `uwtable`. Why: Windows needs it to walk the stack for debuggers and crash reports. *If wrong:* one attribute, a few bytes per function.
- `--cpu` accepts only x86-64, -v2, -v3, -v4 and native. Why: LLVM ends the whole compiler for an unknown name (tried). *If wrong:* a longer list.
- The object is written by Rust from memory, not by LLVM. Why: gives a real io::Error and handles any path. *If wrong:* none.
- `reachable()` lists the used C functions too, since codegen has to declare them. *If wrong:* one filter.

## The command

- Output without an extension gets `.exe`; `-o` that names the source file is refused; the program is deleted before linking, which is how a running one is noticed. *If wrong:* small changes in output_path() and link().
- `crust build` prints `built PATH`, and errors end with a count (`2 errors`). *If wrong:* two lines.
- Source files that aren't UTF-8 are refused with exit 2 and the line number. Why: the spec doesn't say. *If wrong:* one message.
- `--dump=ast` and `--dump=hir` also work for programs with errors, and then exit with 1. *If wrong:* none.

## Tests and recovery

- An unknown character swallows the values after it on the same line, a name with foreign letters is reported once per file, and brackets or punctuation at the end of an unclosed text count as code. Why: each mistake should give one error. *If wrong:* small changes in lexer.rs and `reported()`.
- A block whose last statement is broken has an unknown value, so no type error follows. *If wrong:* a wrong type there is only reported after the first mistake is fixed.
- LLVM's targets are registered once per process (`Once`). Why: registering isn't safe on several threads, and tests run in parallel. *If wrong:* none.
- A fourth kind of robustness test writes 3,000 mostly correct programs, so that MIR and LLVM are reached too. *If wrong:* under a second of test time.
- The speed test is in tests/speed.rs, takes the best of 20 runs per size and alternates the sizes. Why: running all small ones first gave a false "not linear" while another build was running. *If wrong:* none.

## After the review

- The reviewer runs on Opus, not Fable. Why: the Fable run stopped at once because the account has no usage credits left for it. *If wrong:* a review by the same model family as the author; it can be repeated on another model.
- Only a number directly before `as` (also behind `-` or `!`) takes the new type; `(1 << 40) as u64` is therefore calculated as an i32, panics in debug and gives a wrong value in release, as in C, without an error at compile time. Why: the review suggests a compile-time error for constant shifts that are too far. *If wrong:* one more check when MIR is built.
- An unknown name that is called is reported once per file, others once per function. Why: one missing declaration is one mistake. *If wrong:* the same typo in two functions shows up one at a time.
- At most 100 errors are printed, lines are cut to 160 columns, and suggestions stop after 50 million compared letters per file. *If wrong:* three constants.
- `unicode-width` 0.2 is a new dependency of crust_diagnostics. Why: correct widths need a Unicode table. *If wrong:* a short table by hand.
- A call whose last argument is an error isn't checked for the number of arguments. *If wrong:* a wrong number is reported only after the first mistake is fixed.
- `-1 as u8` stays allowed although Rust refuses it. Why: documented, and gives 255 as in C. *If wrong:* one error message.
- A stack overflow ends the program without a message. Why: the spec only says that it ends. *If wrong:* a handler in the runtime.
- `a * b + c` isn't combined into one instruction (fused multiply-add). Why: it changes results in the last digit; the review measured one loop about 30% slower than clang's default. *If wrong:* speed in floating-point loops, until `fast_math` arrives.
- `nsw` on loop counters and a faster internal calling convention are left for a later milestone, as the plan has it. *If wrong:* some speed until then.
- Debug information, modules, crust.toml, parallel parsing, crust test and Linux stay in their later milestones. *If wrong:* none now.
- Programs need a processor with AVX2 unless `--cpu` says otherwise. Why: the spec's default. *If wrong:* one constant.
- `if true { x = 1; } x` is accepted. Why: follows from not building unreachable code. *If wrong:* a stricter check would refuse programs accepted today.
- LLVM's own compile time isn't measured. Why: not Crust's code. *If wrong:* none now.

## Known problems, not fixed yet

- Checking for uninitialized variables needs memory proportional to their number squared (30,000 in one function: 781 MB).
- `-9223372036854775808` suggests the suffix `u64`, which can't be negative.
- An `else if` chain of more than 2,000 gives a second, wrong error.
- `--release=false` turns release on.
- `-o outdir/` writes `outdir.exe` beside the folder, and an existing folder gives "it may still be running".
- `fn f(_: i32, _: i32)` reports `_` as defined twice.
- Keywords of later milestones (`for`, `struct`, `match`, `loop`) are still ordinary names.
- `i++;` gives two errors.
- `built PATH` mixes `/` and `\` when the source path has `/`.
