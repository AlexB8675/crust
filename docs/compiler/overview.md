# The compiler

A program goes through these stages. Each one is a crate in `compiler/` with a page of its own.

| Stage | Crate | Input | Output |
|---|---|---|---|
| [Finding the files](projects.md) | `crust_driver` | A folder or a file | Text, and which module each file is |
| [Lexing and parsing](syntax.md) | `crust_syntax` | Text | Tokens, then the syntax tree (AST) |
| [Expanding](expand.md) | `crust_expand` | AST | AST without macros |
| [Resolving names](resolve.md) | `crust_resolve` | AST | What each name stands for |
| [Lowering to HIR](hir.md) | `crust_hir` | AST and names | A smaller tree with fewer kinds of nodes |
| [Type checking](typeck.md) | `crust_typeck` | HIR | The type of everything, and the value of every constant |
| [Building MIR](mir.md) | `crust_mir` | HIR and types | Simple steps in blocks, with every check written out |
| [Choosing functions and globals](mono.md) | `crust_mono` | MIR | What `main` needs |
| [Generating code](codegen.md) | `crust_codegen` | MIR | An object file, made by LLVM |
| Linking | `crust_driver` | Object file | The program |

Two crates serve all of them: [`crust_source`](source.md) holds files, positions and names, and
[`crust_diagnostics`](diagnostics.md) holds errors. `crust_driver` runs the stages in order and is the `crust`
command.

## Rules for every stage

- **Errors don't stop a stage.** It reports them and goes on, with an error node or type in the broken place.
  Nothing complains about those again, so one mistake gives one error. The stages up to type checking always
  run. Building MIR needs a program without errors.
- **Ids instead of pointers.** Functions, expressions, types and blocks are in arrays and refer to each other
  by 32-bit numbers.
- **Every result can be printed and checked.** Each representation has a printer. HIR and MIR also have a
  `verify` function, which debug builds of the compiler run after every step.
- **The same input gives the same output.** Nothing is ever printed or generated in the order of a hash map.
- **Close to linear.** Each stage takes time in proportion to the program. The page of each stage says why.

## Many threads

Finding errors uses up to 8 threads. `crust_source::parallel::map` runs a function on many items, and returns the
results in the order of the items. Items are given out in groups of about 2,000 lines, so small programs stay on one
thread.

| Work | Divided into |
|---|---|
| Reading, lexing, parsing, resolving names | Files |
| Lowering to HIR, types, MIR and its checks | Functions |
| `use` lines, structs, enums, constants, signatures, sizes | Not divided |

What is printed and built never depends on the threads:

- A job only reads what is shared. It has its own errors, and its own names or types. If an error needs a search for
  similar names, the job only notes that, and the search follows later, because all searches share one limit.
- One thread takes in the results, in the order of the files and functions. Only there do names, types and written
  types get their final numbers.

The variable `CRUST_THREADS` sets the number of threads. Then even small programs are divided, which the tests use:
`threads.rs` compiles random projects with 1, 3 and 32 threads and compares everything, down to the finished program.

Syntax trees and HIR are kept until `crust check` ends, or until LLVM starts, which needs the memory. Freeing all
their small parts takes half as long as making them, while the system takes back the memory of a finished command at
once.

## One program through all stages

```crust
struct Size { width: i32, height: i32 }

enum Shape { Square(i32), Rectangle(Size) }

fn area(shape: *const Shape) -> i32 {
    match *shape {
        Shape::Square(side) => side * side,
        Shape::Rectangle(size) => size.width * size.height,
    }
}

fn main() -> i32 {
    let shape = Shape::Rectangle(Size { width: 6, height: 7 });
    area(&shape)
}
```

`crust check area.crust --release --dump=ast` prints the syntax tree:

```
(struct Size (width i32) (height i32))
(enum Shape (Square (i32)) (Rectangle (Size)))
(fn area ((shape *const Shape)) i32 (block (tail (match (deref shape) (arm (Shape::Square side) (* side side)) (arm (Shape::Rectangle size) (* (field size width) (field size height)))))))
(fn main () i32 (block (let shape (call Shape::Rectangle (struct Size (width 6) (height 7)))) (tail (call area (address shape)))))
```

`--dump=hir` shows names replaced by the variables, types and functions they stand for:

```
struct Size { width: i32, height: i32 }
enum Shape { Square(i32), Rectangle(Size) }

fn area(shape: *const Shape) -> i32 {
    match *shape {
        Shape::Square(side) => side * side,
        Shape::Rectangle(size) => size.width * size.height,
    }
}

fn main() -> i32 {
    let shape = Shape::Rectangle(Size { width: 6, height: 7 });
    area(&shape)
}
```

`--dump=mir` shows the steps. `match` has become a jump by the number of the variant, and every use of memory says
how it gets there:

```
fn area(_1: *const Shape) -> i32 {
    let _0: i32;           // return value
    let _1: *const Shape;  // shape
    let _2: i32;           // side, scope 1
    let _3: Size;          // size, scope 2
    let _4: u32;

    bb0: {
        _4 = variant((*_1));
        switch _4 { 0 -> bb1, 1 -> bb2, else bb4 };
    }

    bb1: {
        _2 = ((*_1) as Square).0;
        _0 = _2 * _2;
        goto -> bb3;
    }

    bb2: {
        _3 = ((*_1) as Rectangle).0;
        _0 = _3.0 * _3.1;
        goto -> bb3;
    }

    bb3: {
        return;
    }

    bb4: {
        unreachable;
    }
}

fn main() -> i32 {
    let _0: i32;    // return value
    let _1: Shape;  // shape, scope 1
    let _2: *const Shape;

    bb0: {
        (_1 as Rectangle).0.0 = 6_i32;
        (_1 as Rectangle).0.1 = 7_i32;
        variant(_1) = Rectangle;
        _2 = &_1;
        _0 = area(_2) -> bb1;
    }

    bb1: {
        return;
    }
}
```

`--dump=llvm-ir` shows the end result. LLVM has moved `area` into `main` and worked it out:

```llvm
define noundef i32 @main() local_unnamed_addr #0 {
start:
  ret i32 42
}
```

`--dump=mir-graph` draws the blocks of the MIR, for Graphviz.

## Speed

`crust check` has to handle 100,000 lines in under one second. This measures it, and also that twice the
lines take about twice the time. Files with 20,000 mistakes have to be done in a second too, and 200 files have to be
checked at least twice as fast as with one thread:

```
cargo test --release -p crust_driver --test speed -- --ignored --nocapture
```

## Tests

| Where | What |
|---|---|
| `src/tests.rs` or a `tests` module in each crate | One stage at a time. The printed results in `snapshots/` are compared with `insta`. |
| `tests/ui` | Programs with mistakes, and the exact text of their errors in `.stderr` files. |
| `tests/run` | Programs that are run in both builds. Comments at the top say what must happen. |
| `tests/projects/` | Projects with several files, and what `crust run` prints for each, in `expected.txt`. |
| `compiler/crust_driver/tests/projects.rs` | These projects, and files and folders with unusual names. |
| `compiler/crust_driver/tests/libraries.rs` | `crust.toml`, libraries and C libraries. |
| `compiler/crust_driver/tests/threads.rs` | 200 random projects, half of them with mistakes. The number of threads must not change anything. |
| `compiler/crust_driver/tests/copies.rs` | 2,000 random functions with many copies of the same value. Optimized builds must print the same as debug builds. |
| `compiler/crust_driver/tests/commands.rs` | The `crust` command. |
| `compiler/crust_driver/tests/debugging.rs` | `tests/projects/debugging` as debuggers see it. One test drives Visual Studio, and only runs with `--ignored`. |
| `compiler/crust_driver/tests/robustness.rs` | 20,000 broken programs, 7,000 generated ones, and 1,200 projects with lost, renamed and mixed up files. None may crash the compiler. |
| `compiler/crust_driver/tests/results.rs` | 960 random functions with numbers. They must compute the same in Crust and in Rust. |
| `compiler/crust_driver/tests/data.rs` | The same for 720 functions with structs, enums, arrays, slices, pointers and `match`. |
| `compiler/crust_driver/tests/constants.rs` | 2,000 random constants. The compiler must calculate the same as a program does. |
| `compiler/crust_driver/tests/aliasing` | 1,000 random programs whose pointers overlap wherever no `restrict` forbids it. No change may get lost. |
| `compiler/crust_driver/tests/undefined.rs` | The examples on the pages about [undefined behaviour](../undefined/README.md). |

`tests/common` holds what these share. With the variable `CRUST_SEEDS`, `data.rs` and `aliasing` test more programs
than usual: `CRUST_SEEDS=100`, for example. The examples on the pages in `docs/compiler` and `docs/errors` are
tested too.

Run them for the optimized compiler as well, with `cargo test --release`. It calls LLVM through C functions, and a
mistake with a pointer there often shows only after optimization.

When the text of an error changes, write the expected files again and read them before committing:

```
CRUST_BLESS=1 cargo test -p crust_driver --test ui
```

In PowerShell, set the variable first with `$env:CRUST_BLESS = 1`, and remove it afterwards. Snapshots are
written again with `INSTA_UPDATE=always` in the same way.

## Adding an error

1. Add the code to `compiler/crust_diagnostics/src/codes.rs`. Numbers are never used twice.
2. Write its page in `docs/errors`: what is wrong, an example that causes it, and a correct one.
3. Report it with `Diagnostic::error`. Say what is wrong in the message, mark the place, and add `help` if there
   is an obvious fix.
4. Add a program that causes it to `tests/ui`. A test fails while a code has none.
