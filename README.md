# Crust

Crust is a low-level language between C and Rust. It has Rust's syntax and modern features, and C's freedom:
there is no borrow checker and there are no lifetimes. Programs are compiled to fast machine code with LLVM.

This is an early version. It has functions, numbers, `bool`, `if`, `while`, and calls to C. The full language
is described in the [design](docs/superpowers/specs/2026-12-22-crust-design.md).

```crust
extern "C" {
    fn putchar(c: i32) -> i32;
}

fn main() -> i32 {
    let mut letter = 97;
    while letter <= 122 {
        putchar(letter);
        letter += 1;
    }
    0
}
```

## Requirements

- Windows 11 on x86-64
- Rust 1.100 or later
- The C++ build tools of Visual Studio, for the linker
- LLVM 23 with its `bin` folder in `PATH`. To build against an LLVM in another place, set `CRUST_LLVM_DIR` to
  its folder. `LLVM-C.dll` must still be found through `PATH` when `crust` runs.

## Using it

Save the program above as `alphabet.crust`, and run it from this folder:

```
cargo run --release -p crust_driver -- run alphabet.crust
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
