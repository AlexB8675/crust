# Crust

Crust is a low-level language between C and Rust. It has Rust's syntax and modern features, and C's freedom:
there is no borrow checker and there are no lifetimes. Programs are compiled to fast machine code with LLVM.

This is an early version. It has functions, structs, enums, `match`, methods, arrays, slices, text, pointers,
constants, global variables, calls to C, modules and libraries. Generics, destructors and a standard library are
still missing. The full language is described in the [design](docs/superpowers/specs/2026-12-22-crust-design.md).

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

Pointers are freer than in C: they may overlap, and memory may be read as another type. Where that costs speed, a
parameter with `restrict` promises that nothing else is used to get to its memory. This and the few other ways to go
wrong are explained in [Undefined behaviour](docs/undefined/README.md).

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
| `crust build` | Builds `build/debug/NAME.exe`, and `NAME.pdb` for debuggers. |
| `crust run` | Builds the program without debug information, as `build/run/debug/NAME.exe`, and runs it. |
| `crust check` | Only looks for errors. |
| `crust explain E0300` | Explains an error. |

The first three take a file such as `hmm.crust`, the folder of a project, or nothing: then it is the project that the
current folder is in. `--dump=mir` and similar options show what the compiler makes of it.

There are three kinds of builds:

| Option | Optimized | Stops with a message at an overflow, an index out of range or a division by zero |
|---|---|---|
| none, a debug build | no | yes |
| `--dev` | yes | yes |
| `--release` | yes | no: numbers wrap, and the others are [undefined](docs/undefined/release-builds.md) |

### Projects

A project is a folder with a `crust.toml`, which has its name and what it needs:

```toml
name = "viewer"
libraries = ["../json"]     # folders of other projects, with src/lib.crust
link = ["user32.lib"]       # C libraries
```

The program starts in `src/main.crust`. Every other file in `src` is a module with the name of the file, and folders
have modules inside them. `pub` makes something available to other modules, and `use` brings it in:

```
use shapes::round::{Circle, area};      // from src/shapes/round.crust
use json;                               // the library, for json::parse(text)
```

More about this is in the page on [projects](docs/compiler/projects.md). A larger example is the
[calculator](tests/projects/calculator/src/main.crust), which has a library and four modules.

### Debugging

Visual Studio can debug every program that `crust` has built. In the "Developer PowerShell for VS", which
is in the start menu and knows `devenv`:

```
crust build
devenv /debugexe build\debug\NAME.exe
```

Press F11 to start, and it stops in `main`. Open a source file with File > Open and click beside a line to set a
breakpoint. Variables, text, slices and enums look as they do in the source. LLVM's `lldb` works too.

With `--dev` and `--release` there are breakpoints as well, but many variables have been optimized away.

## Working on the compiler

Start with the [overview](docs/compiler/overview.md). Before every commit:

```
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

One of the tests uses LLVM's `lldb`, which needs Python. `CRUST_SKIP_LLDB=1` leaves it out.
