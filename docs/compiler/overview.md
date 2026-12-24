# The compiler

A program goes through these stages. Each one is a crate in `compiler/` with a page of its own.

| Stage | Crate | Input | Output |
|---|---|---|---|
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

## One program through all stages

```crust
fn max(a: i32, b: i32) -> i32 {
    if a > b { a } else { b }
}

fn main() -> i32 { max(40, 2) }
```

`crust check max.crust --release --dump=ast` prints the syntax tree:

```
(fn max ((a i32) (b i32)) i32 (block (tail (if (> a b) (block (tail a)) (block (tail b))))))
(fn main () i32 (block (tail (call max 40 2))))
```

`--dump=hir` shows names replaced by the variables and functions they stand for:

```
fn max(a: i32, b: i32) -> i32 {
    if a > b {
        a
    } else {
        b
    }
}

fn main() -> i32 {
    max(40, 2)
}
```

`--dump=mir` shows the steps. The comparison and the jumps are now separate:

```
fn max(_1: i32, _2: i32) -> i32 {
    let _0: i32;  // return value
    let _1: i32;  // a
    let _2: i32;  // b
    let _3: bool;

    bb0: {
        _3 = _1 > _2;
        if _3 -> bb1 else bb2;
    }

    bb1: {
        _0 = _1;
        goto -> bb3;
    }

    bb2: {
        _0 = _2;
        goto -> bb3;
    }

    bb3: {
        return;
    }
}

fn main() -> i32 {
    let _0: i32;  // return value

    bb0: {
        _0 = max(40_i32, 2_i32) -> bb1;
    }

    bb1: {
        return;
    }
}
```

`--dump=llvm-ir` shows the end result. LLVM has moved `max` into `main` and worked it out:

```llvm
define noundef i32 @main() local_unnamed_addr #0 {
start:
  ret i32 40
}
```

`--dump=mir-graph` draws the blocks of the MIR, for Graphviz.

## Speed

`crust check` has to handle 100,000 lines in under one second. This measures it, and also that twice the
lines take about twice the time. Files with 20,000 mistakes have to be done in a second too:

```
cargo test --release -p crust_driver --test speed -- --ignored --nocapture
```

## Tests

| Where | What |
|---|---|
| `src/tests.rs` or a `tests` module in each crate | One stage at a time. The printed results in `snapshots/` are compared with `insta`. |
| `tests/ui` | Programs with mistakes, and the exact text of their errors in `.stderr` files. |
| `tests/run` | Programs that are run in both builds. Comments at the top say what must happen. |
| `compiler/crust_driver/tests/commands.rs` | The `crust` command. |
| `compiler/crust_driver/tests/robustness.rs` | 20,000 broken programs and 3,000 generated ones. None may crash the compiler. |
| `compiler/crust_driver/tests/results.rs` | 960 random functions that are correct in Crust and in Rust. They must compute the same in both. |

The examples on the pages in `docs/compiler` and `docs/errors` are tested too.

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
