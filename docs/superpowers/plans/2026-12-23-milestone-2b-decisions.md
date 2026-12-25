# Milestone 2b: decisions

What was decided while building [milestone 2b](2026-12-23-milestone-2b-modules-and-debugging.md), where neither the
design nor the plan gave an answer, or the plan had to change. "If wrong" says what it takes to undo each one.

## Modules

- An unknown first name of a longer path, as in `X::Y::new()`, is E0200 "unknown module". *If wrong:* a message.
- Ends of ranges in patterns can be paths: `a::MIN..=b::MAX`. Why: constants of other modules would be unusable there. *If wrong:* none.
- `pub use a::E::A` with a private enum reports the enum. Why: variants are as visible as their enum. *If wrong:* a message.
- `use a::main;` in the top module makes `a::main` the start of the program. Why: `main` is then a name of that module like any other. *If wrong:* one condition.
- Names of files use the same letters as all names, so `größe.crust` is E0209. What is in it is checked all the same. *If wrong:* the lexer would have to allow other alphabets.
- Every folder below `src` is part of a project once. A link into `src`, or a second one to the same folder, is E0209. Why: stacked links gave exponential work. *If wrong:* code can't be shared inside a project by links, but `use` does that.
- When names are missing because of a syntax error, uses of them aren't reported. Why: one mistake, one error. *If wrong:* an error can show up only after the syntax error is corrected.
- Suggestions change at most a third of the longer name. Why: `foo` became `bool`. *If wrong:* one number.

## Projects and libraries

- A folder without a `crust.toml` isn't a program, even with a `src/main.crust`. Why: the design says a program has one. *If wrong:* one condition.
- A mistake in any `crust.toml` stops before the modules are read. Why: nobody knows then what they can use. *If wrong:* mistakes in the code show one step later.
- A library with the name of a module or an item at the top of the project is E0210. *If wrong:* one check.
- Paths in a `crust.toml` start at the real folder, not where a link is that led there. Why: the result would depend on which way is taken first. *If wrong:* one line.
- The linker runs in a temporary folder, so `link = ["a.lib"]` never means a file beside the `crust.toml`; `"./a.lib"` does. Why: the linker looks in the current folder first, so the result would depend on where `crust` is started. *If wrong:* one line.
- Programs are linked in that folder, copied beside their place, and renamed. Why: a failed build keeps the old program, several builds can run at once, and paths over 260 letters work. *If wrong:* one more copy of the file.
- A C function that doesn't exist is E0212 with its place, and one that is declared in two different ways is E0322, also across libraries. Only what pointers lead to may differ. *If wrong:* two libraries with different ideas of a C function can't be combined unchanged.
- Errors about listed C libraries have a text of our own, chosen by the linker's number. Why: its output is in the code page of the system, and reading that needs `unsafe` or another crate. *If wrong:* less detail.
- If a C library needs a function that no listed library has, that is E0210 at its entry, with the name of the function. *If wrong:* a message.
- In a language other than English, the missing function is the first declared name in the linker's line. Why: the text around it isn't known. *If wrong:* a function that is called like a word in that text is blamed.
- `crust check` reports a `main` with the wrong signature, but not a missing one. Why: `check` said that all was well, and `build` failed. A file that isn't finished has no `main` yet. *If wrong:* one call.

## Many threads

- At most 8 threads look for errors. Why: measured on 32 processors, 8 threads took 213 ms, 16 took 220 and 32 took 248. *If wrong:* one number.
- `CRUST_THREADS` divides even small programs, and is at most 256. Why: the tests with small projects would never use threads otherwise. *If wrong:* none.
- Searches for similar names run after everything else, in the order of the source, with one limit for each stage. Why: a limit that threads share would make the output depend on time. *If wrong:* none.
- Syntax trees and HIR aren't freed; the system does it when `crust` ends. Why: freeing took 60 of 280 ms. *If wrong:* `crust check` needs more memory (949 instead of 569 MB for a file of 5 MB), and a compiler that keeps running would need another way.
- Building, checking and simplifying the MIR stay separate rounds. Why: joining them would save 1 ms. *If wrong:* one function.

## Debugging

- There are lines, but no columns. Why: Visual Studio stops several times in one line with them. *If wrong:* one number; two calls in one line look the same in a list of calls.
- The compiler calls itself `clang LLVM (crust VERSION)` in the `.pdb`. Why: Visual Studio decides by the name where it looks for parameters, and showed text, slices and larger structs wrongly with any other. *If wrong:* one text.
- `main` in Crust is the C function `main` itself, not called by one. Why: breakpoints in it were lost in release builds, and stepping in at the start ended up in the C library. *If wrong:* two places in the code generator.
- An enum is a struct with a `tag` and one struct for each variant, all at the same place, instead of a union in a struct as planned. Why: one level less to open in every debugger. *If wrong:* the names in the display rules.
- The linker leaves out what nothing uses, also in debug builds. Why: `/debug` alone would switch that off, and a small program has 523 instead of 136 KB then. *If wrong:* one option.
- At most 500 scopes are nested in the debug information. Why: LLVM's time grows with the square of the depth, so 10,000 `let` in one block took 1.6 seconds. *If wrong:* one number.
- Building twice gives the same `.exe`, but not the same `.pdb`. Why: Microsoft's linker writes the types in another order each time. *If wrong:* another linker, such as LLVM's, would be needed.
- The `.pdb` has no checksums of the source files. Why: they need MD5 or SHA-256, and so another crate. *If wrong:* Visual Studio doesn't notice that a source has changed since the build.
- Names that are words of C++, such as `operator`, get a `_` at the end in the debug information. Why: Visual Studio ignores all display rules of a type with such a field. What it shows for a variant still has the name from the source. *If wrong:* who types in an expression must write `value.operator_`.
- A debug build stores the addresses of parameters in memory once more. Why: debuggers lose them otherwise. *If wrong:* one instruction for each such parameter, only in debug builds.
- The closing brace of a function shows all its variables. At the closing brace of an inner block, a `let` right before it isn't there yet. Why: there is no instruction between the two. *If wrong:* debug builds would need one that does nothing.

## Replacing a program

- A program and its `.pdb` are always replaced together. A lock file lets builds of the same program do that one after another, and the other files have fixed names, so a build can undo what a stopped one left. Why: no single step can replace two files. *If wrong:* a build waits up to 20 seconds for another one.
- A `.pdb` is only replaced if it is one, and `-o x.pdb` is refused. So is a build whose `.pdb` would replace a source file, a library, the `.pdb` of a library, or a folder. The `.pdb` of another program is replaced: `foo.exe` and `foo.bin` have the same one, as with Microsoft's tools. *If wrong:* none.
- `-o` only replaces programs and empty files. Why: `-o notes.txt` destroyed the notes. *If wrong:* another file has to be deleted by hand first.
- Temporary files are in `crust-builds` in the temporary folder of the system, one folder for each build with a lock file beside it. The next build removes the folders of builds that were stopped. Why: they stayed for good. *If wrong:* one place in `temporary.rs`.
- The linker doesn't see the variables `LINK` and `_LINK_`. Why: the program would depend on who builds it. *If wrong:* two lines; options for the linker need a place in `crust.toml` then.

## The final review

Two reviewers read the whole branch, one the language and one the driver and the code generation. They found no wrong
code: 250 random projects and 450 random programs gave the right results, 900 damaged projects gave the same errors with
1, 3 and 32 threads, and 226 builds stopped at random moments never left a program with the wrong `.pdb`. These
mistakes were found and corrected, each with a test that failed before:

- `pub(crate) fn f()` made `f` private, so every use of it was an error too.
- The help for a private name that was brought in with `as` lost its new name.
- A `use` that failed gave a second error if there was a module with the same name.
- `crust check` accepted a `main` with parameters.
- A `.pdb.crust-old` that was left at the very end of a stopped build could later replace the right `.pdb`.
- E0212 blamed the wrong function if a C library needed another one, or if a function was called like a word in the
  linker's text.
- `-o` replaced any file, and stopped builds left their temporary files.

Two things were looked at and stay:

- A constant of another module in a pattern, without a `use` for it, is a new variable, with warning W0001. Why: the same as in Rust. *If wrong:* E0320 could cover it too.
- A `.pdb` contains the path of the temporary folder, and so the name of the user. The `.exe` doesn't. Why: the same as with Microsoft's tools. *If wrong:* it matters to those who give away a `.pdb`.

Small things that were found and left:

- Upper and lower case in the name `Crust.toml` and in the folders of libraries isn't checked. That works on Windows, but wouldn't on other systems.
- A program with a name of about 230 letters fails with the linker's own error LNK1104.
- If the old program is read-only, the error says that it may still be running.
- `-o x.exe:stream` fails, but leaves an empty `x.exe`.

## What debug information costs

The plan allowed 40 % more time for LLVM's part. It takes more, so the owner decided on 2026-12-25 that `crust run`
leaves it out and `crust build` keeps it. This was measured before that:

| | Without | With |
|---|---|---|
| LLVM's part, 20,000 lines, debug | | + 45 % |
| LLVM's part, 100,000 lines, debug | | + 48 to 58 % |
| LLVM's part, release | | + 22 % |
| Whole debug build, 100,000 lines | 3.5 s | 5.4 s |
| Linking a small program | 40 to 50 ms | 80 to 95 ms |
| Linking a large program | 89 ms | 186 ms |
| `crust run` of a small program | 48 ms | 89 ms |

With one line for each function and no variables, a third of the growth is still there, so most of it is inside LLVM.

Measured after it, `crust build` and starting the program against `crust run`: 113 and 67 ms for a small program, 2.5 and
1.6 s for 99,000 lines. Two things follow from the decision:

- Programs of `crust run` are in `build/run/debug` and `build/run/release`. Why: in the same place, they would replace the one that somebody is debugging. *If wrong:* one line in `output_path`.
- `crust run -o x.exe` never changes an `x.pdb`. Why: the new program doesn't name one, so debuggers don't look for it, and it could belong to another program. *If wrong:* an old `.pdb` lies there until the next `crust build`.

## Known problems

- A function with 10,000 variables takes LLVM's optimizer 0.56 s in a release build.
- The known problems in the [decisions of milestone 2a](2026-12-23-milestone-2a-decisions.md) are still there.

## What was awkward in the calculator

`tests/projects/calculator` and its library `scan` are the first real program in Crust. This list is for the plan of
milestone 3:

1. A function that ends with an endless `while true { … }` needs a value behind it, although the compiler knows that
   nothing gets there. `loop` would solve that.
2. Enums without fields can't be compared or turned into a number. The scanner uses a `char` for its signs for that
   reason.
3. Slices can't be compared, and text has no `starts_with`.
4. An array of structs needs a value for elements that aren't used yet, and a counter beside it.
5. Without `Option`, `Result` and `?`, there are four enums that mean "a value or a problem", and every step is a
   `match`.
6. A method that finds something needs a cast to return a `*T` from a `*const self`, or has to exist twice.
7. Every loop is a `while` with a counter.
8. Printing a number takes 30 lines.
9. A question such as "is this token a name?" takes a `match` with `true` and `false`.
