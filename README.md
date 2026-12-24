# Crust

Crust is a low-level language between C and Rust. It has Rust's syntax and modern features, and C's freedom:
there is no borrow checker and there are no lifetimes. Programs are compiled to fast machine code with LLVM.

This is an early version. It has functions, structs, enums, `match`, methods, arrays, slices, text, pointers,
constants, global variables, and calls to C. Modules, generics, destructors and a standard library are still
missing. The full language is described in the [design](docs/superpowers/specs/2026-12-22-crust-design.md).

```crust
extern "C" {
    fn putchar(c: i32) -> i32;
}

enum Step { Letter(char), Repeat { letter: char, times: i32 } }

impl Step {
    fn print(*const self) {
        match *self {
            Step::Letter(letter) => { putchar(letter as i32); }
            Step::Repeat { letter, times } => {
                let mut left = times;
                while left > 0 {
                    putchar(letter as i32);
                    left -= 1;
                }
            }
        }
    }
}

fn main() {
    let steps = [Step::Letter('h'), Step::Repeat { letter: 'm', times: 5 }, Step::Letter('!')];
    let mut i = 0;
    while i < steps.len() {
        steps[i].print();
        i += 1;
    }
}
```

Pointers are as free as in C, with one rule: a function can rely on its pointers leading to different memory, unless
they are marked with `alias`. This and the few other ways to go wrong are explained in [Undefined
behaviour](docs/undefined/README.md).

## Requirements

- Windows 11 on x86-64
- Rust 1.100 or later
- The C++ build tools of Visual Studio, for the linker
- LLVM 23 with its `bin` folder in `PATH`. To build against an LLVM in another place, set `CRUST_LLVM_DIR` to
  its folder. `LLVM-C.dll` must still be found through `PATH` when `crust` runs.

## Using it

Save the program above as `hmm.crust`, and run it from this folder:

```
cargo run --release -p crust_driver -- run hmm.crust
```

This builds `crust` itself as `target/release/crust.exe`, which has these commands:

| Command | What it does |
|---|---|
| `crust build FILE` | Builds `build/debug/NAME.exe` beside the source file. |
| `crust run FILE` | Builds the program and runs it. |
| `crust check FILE` | Only looks for errors. |
| `crust explain E0300` | Explains an error. |

`--release` optimizes the program. `--dump=mir` and similar options show what the compiler makes of it.

## Working on the compiler

Start with the [overview](docs/compiler/overview.md). Before every commit:

```
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
