# Milestone 2a: decisions

What was decided while building [milestone 2a](2026-12-23-milestone-2a-data-and-pointers.md), where neither the
design nor the plan gave an answer, or the plan had to change. "If wrong" says what it takes to undo each one.

## The two most important ones

- LLVM's pass `argpromotion` is switched off. Why: LLVM 23.1.7 compiles functions wrongly that call themselves with the same pointer, also in C with `clang -O3`. The random aliasing programs found it. *If wrong:* functions that aren't inlined get pointers instead of values. The switch is one of LLVM's debugging options, so a new LLVM version needs another look; `tests/run/recursion_changes_memory.crust` fails if it stops working.
- LLVM doesn't turn `noalias` into scopes, and Crust's own scopes are removed before functions are inlined, for which programs with scopes are optimized in two steps. Why: LLVM 23.1.7 takes scopes for a promise about all rounds of a loop, also in C with `restrict` and `clang -O2`. The Opus reviewer found it. *If wrong:* after inlining, vectorized loops check at run time whether memory overlaps. Nine measured programs are as fast as before. Release builds of larger programs with an `alias` take 20 to 25% longer. Never inlining such functions, as the reviewer proposed, was up to 20 times slower.

## Types

- `Types` and `Overlay` share a trait, `TypeStore`, instead of having the same methods twice. *If wrong:* an import.
- Types deeper than 2,000 levels are E0105, also when they only arise from many `let`s. Why: walking them would crash the compiler. *If wrong:* none in practice.
- Types that are too large are E0312 even behind a pointer, and only the smallest one is reported. Why: `p + 1` needs the size. *If wrong:* none known.
- A `let` with a pattern only gives E0316 for what its variables keep, so `let &x = &1;` is fine. *If wrong:* none.
- An `if` whose branches are tuples converts `*T` to `*const T` inside them only when the first branch has the `*const T`. Why: the type of a finished tuple can't change. *If wrong:* the order of the branches can matter; the error says how to fix it.
- `x as *const [u8]` decides the type of numbers only in `&[1, 2]` and `&[0; 3]`, as `300 as u8` does. Why: a cast must not change the types of variables. *If wrong:* `&[-1, 2] as *const [i8]` needs `-1i8`.
- Every slice type is stored together with the type of a pointer to its first value. Why: building the MIR can't add types. *If wrong:* a few unused types.

## Names and syntax

- Functions and structs share one set of names, and a clash is E0201, as are fields or methods defined twice. Why: `Meters(1.0)` is both a call and a struct literal. *If wrong:* C code with `struct stat` and `stat()` needs another name for one.
- A struct literal in a condition is recognized when `{ name:` or `{ name,` follows, and is one E0100 with the parentheses written out. *If wrong:* none.
- Ranges exist only in `&base[from..to]`; `..=` there is E0100. Why: the spec has no range values before iterators. *If wrong:* a message changes later.
- E0204 (unknown macro) is reported by the parser. Why: `panic!` is the only macro, and nobody knows what the brackets of another one mean. *If wrong:* it moves to the expansion stage once macros exist.
- A `let` that takes a value apart needs a value; only a single name can get its value later. *If wrong:* none.
- Text over several lines is reported once and skipped as a whole, if nothing at the ends of its lines looks like code. Why: one mistake gave four errors. *If wrong:* rarely, code is skipped after a forgotten quote.
- Swapping two neighbouring letters counts as one mistake in suggestions. *If wrong:* none.
- `ast::Path` has a `prefix` and a `name` instead of a list. Why: a plain name then needs no allocation. *If wrong:* one type.

- In the lengths of a signature, a name means a constant even if a parameter has the same name, whatever the order. Why: before, `fn f(N: usize, a: [i32; N])` failed and the other order worked. *If wrong:* none.

## Patterns

- The search for uncovered values remembers what it has looked at, and gives up after 1,000,000 steps. Why: the plain algorithm doubles with each column. *If wrong:* a `match` that nobody writes by hand needs an arm with `_`.
- A `match` on an enum without variants needs no arm. *If wrong:* none.
- `if let` and `while let` get neither E0313 nor W0001. Why: they are made for patterns that may not fit. *If wrong:* a pattern that always fits goes unnoticed.
- Float patterns compare with `==` and never cover everything. A range without values (`5..=1`) is W0001. `usize` counts as 64 bits. *If wrong:* another target needs a change in the coverage check.
- The condition of an arm is built once, even with several alternatives. Why: the plan would copy it up to 256 times. *If wrong:* one more store and jump in rare matches.
- Ranges of at most 64 values are cases of a `switch`, larger ones two comparisons. *If wrong:* one number.
- A constant with more than 10,000 parts can't be a pattern. Why: such patterns hung the compiler. *If wrong:* one number.

## Constants

- Constants can't follow pointers or read global variables, not even in a part that is left out. Why: the rule is then about the form alone and easy to explain. *If wrong:* some harmless constants are refused.
- E0319, for calculations that are known to fail, is an error in release builds too. Why: whether a program compiles must not depend on the build. *If wrong:* whoever wants wrapping needs values that aren't known.
- `&CONST` counts as the address of a temporary value (E0316), even when the constant is in memory. Why: whether it is depends on its type, and a rule shouldn't. *If wrong:* a `static` is needed for an address that stays.
- A constant with an error in it has no value, even if the error is in a part that isn't needed. Why: one mistake is one error. *If wrong:* none.
- Constants inside functions are an error, but keep their names. *If wrong:* a later change if they are wanted.
- A wrong length such as `2.0` or `-1` is a type error, not E0310. Why: lengths are ordinary constant values of type `usize`. *If wrong:* messages.
- Values of constants can be repeated or shared parts (`Repeat`, `Slice`), and global values are always used through their address. Why: `[0; 1000000]` would otherwise be a million values. *If wrong:* one more load in debug builds.

## MIR and generated code

- `p - q` for pointers into different arrays has a result without meaning, but isn't undefined. Why: it isn't in the spec's list. *If wrong:* one shift where LLVM could know more.
- Assignments of values in memory always use `memmove`. Why: LLVM turns it into `memcpy` where nothing can overlap. *If wrong:* slower debug builds at most.
- A temporary that is passed in memory isn't copied, which the MIR verifier guarantees to be safe. *If wrong:* a later pass that reuses temporaries must keep this rule.
- The address of a field behind a pointer is calculated without `inbounds` unless it is read or written. Why: section 5 of the design allows dangling pointers that nobody uses. *If wrong:* LLVM knows a little less.
- An enum that is a pointer or null is a kind of value of its own, `NullablePointer`. What is beside it in a pair gets no `noundef`. Why: the empty variant has no value there. *If wrong:* LLVM knows a little less.
- Array elements have two forms in the MIR, `Element(u32)` and `Index(Slot)`; slices go through a pointer and an offset. *If wrong:* two more steps for each access to a slice.

- All used global variables together can have at most 1,900,000,000 bytes; more is E0312. Why: Windows refuses to start programs from 1,996,488,704 bytes on, and LLVM ran out of memory with much more. *If wrong:* one number.

## The aliasing rule

- Calls get scopes too, against the plan. Why: the plan's own test wants the loop to stay fast with `self.len()` in it. *If wrong:* a mistake in the summaries of functions would let LLVM reorder calls wrongly, which is what the random programs look for.
- Scopes refer to themselves instead of being named by a text. Why: scopes named by a text stay the same when a function is copied twice. *If wrong:* slightly longer metadata.
- Parameters that can become a number get scopes instead of `noalias`, and every parameter that gets to memory can. Why: LLVM replaces a number by an equal one that was made from another pointer, and the function that reads the bytes of a pointer as a number may be a different one. Looking only for conversions missed cases in two reviews. *If wrong:* such functions lose a little where they aren't inlined; nine measured programs are as fast as before. Release builds of programs that store pointers take 10 to 15% longer.
- `q + (p - q)` is reached from `q`, and a pointer made from a number from everything that the number was made from. The design says so now. *If wrong:* one more kind of undefined program.
- Parameters from number 1,023 on count as ones with an `alias`. *If wrong:* such functions are slower.
- E0317 and W0002 are left out if the call has another error. *If wrong:* an overlap shows up only after the other error is fixed.

- E0317 also covers two arguments whose memory a third one with an `alias` can change, as in `add(&v, &v, &v)`. Why: a test program of this very compiler had the mistake. *If wrong:* one condition.
- `--assume-alias` doesn't switch E0317 and W0002 off. Why: whether a program compiles must not depend on the build, and they show where an `alias` is missing. *If wrong:* one condition.

## Tests

- The aliasing programs are compared with an interpreter in the test instead of `rustc`. Why: only something that follows every pointer can tell whether a program keeps the rule, and it adds `alias` exactly where it is needed. *If wrong:* a mistake in the interpreter shows up as a difference to debug builds.
- The comparison of random structs, enums, arrays and pointers with Rust is a file of its own, `data.rs`. *If wrong:* none.
- All tests also run for the optimized compiler before each commit. Why: a mistake with a C pointer only showed up there.
- The memory test allows 5 seconds. *If wrong:* a slowdown under four times goes unnoticed there; the speed test covers whole programs.

## The final review

Gemini reviewed the whole branch in four parts, 40 findings in all. 25 were real and are fixed, nearly all with a test
that failed first. Two more, of the fixes themselves, had 13 more, 10 of them fixed. The worst, in both rounds,
were ways to turn a pointer into a number that the analysis for `noalias` didn't see, so that release builds could
calculate something wrong. These are the ones that were dropped:

- Scopes that stay in functions a pass splits off: no pass in this pipeline does that.
- `p - q` rounds for sizes that are no power of two: only where the result has no meaning anyway.
- `a == b` between pointers and `noalias`: five programs showed that LLVM only replaces equal numbers by each other.
- `break` in the condition of an inner `while`: E0203, as in Rust.
- `let _: [u8; 3000000000] = return;` is accepted: nothing of that size is ever made.
- Pointer arithmetic with variables that are gone, in the interpreter of the random programs: LLVM allows it.
- The lexer knows about the `.` before a number, the parser remembers where an `alias` may be, and patterns are walked
  twice: matters of taste, and each is tested.

## Known problems, not fixed yet

- LLVM can mix up a pointer that was made from a number with a local variable whose address is equal to that number, as in C.
- Values with three or more small parts, such as `struct Rgba(u8, u8, u8, u8)`, are passed in memory between functions that aren't inlined. One or two registers would be faster.
- Temporary values have no lifetime markers, so large ones don't share stack memory.
- `let p = (&f(), 1).0;`, `let p = [&1][0];`, `let &p = [&1].as_ptr();` and `let p = match &1 { x => x };` keep the address of a temporary value without E0316. Finding all of them needs the check in the MIR.
- The text of a `panic!` can't contain braces until formatted printing arrives.
- A long chain of functions that all change different global variables takes LLVM quadratic time: 37 seconds for 4,000 of them, and clang needs 39 for the same program in C.
- In debug builds, each element of `["a"; N]` in a global has its own copy of the text.
- A struct of a plain pointer and one that can be null loses `noundef nonnull` on the plain one when it is passed.

## For part 2b

- Function pointers need `sret` and `zeroext` on calls too, not only on the functions that are called.
