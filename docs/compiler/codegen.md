# Code generation (`crust_codegen`)

## Purpose

Turns MIR into LLVM IR, lets LLVM optimize it, and writes an object file for the linker. No other crate
uses LLVM.

## Files

| File | What it does |
|---|---|
| `lib.rs` | The interface of the crate, and the declarations of all functions. |
| `function.rs` | The body of one function. |
| `memory.rs` | Reading and writing places, addresses, and the sizes of types. |
| `runtime.rs` | `crust_rt.panic`, and the C function `main` where the program starts. |
| `llvm.rs` | A small layer over LLVM's C interface. It is the only file with `unsafe` code. |
| `build.rs` | Finds LLVM: in `CRUST_LLVM_DIR`, or else through the `PATH` folder that holds `LLVM-C.dll`. |

## From MIR to LLVM

| MIR | LLVM |
|---|---|
| Slot | An `alloca` at the start of the function. LLVM turns them into registers. |
| Block | A block with the same name. A block `start` before them reserves the slots. |
| `bool` | `i1` while it is computed, one byte in memory. |
| `()` | Nothing. It is not passed to functions, and has a slot only if its address is taken. |
| `offset(p, n)` | `getelementptr inbounds`, which counts in bytes times the size of a value. |
| `distance(p, q)` | The difference of the two addresses, divided by the size of a value. |
| Pointers to `usize` and back | `ptrtoint` and `inttoptr`. |
| `+ - *` | The plain instructions, which wrap. They never get LLVM's `nsw` or `nuw`. |
| `overflows(a + b)` | `llvm.sadd.with.overflow` and its relatives. |
| Float to integer | `llvm.fptosi.sat` and `llvm.fptoui.sat`, which clamp and turn NaN into 0. |
| `assert` | A jump to a block that calls `crust_rt.panic` with the finished message. |

**Names.** Functions written in Crust are called `crust.name`, and those of the runtime `crust_rt.name`, so a
function called `exit`, `memcpy` or `panic` doesn't clash with either. C functions keep their names.

**C functions** follow the Windows x64 rules. For the types of this milestone, only `bool` needs care: it is
passed as a whole byte that is 0 or 1.

**Panics.** `crust_rt.panic` writes the message to the standard error stream and calls C's `exit(101)`, which
also prints whatever the program still had buffered. It is marked `cold` and `noinline`, so LLVM moves the
calls out of the way of the normal path. It is left out when nothing can panic.

**Promises to LLVM.** Parameters and results of Crust functions are marked `noundef`, since they always have a
value, and pointers also `nonnull`. C functions get neither. Two things are never promised: that a pointer leads
to memory (`dereferenceable`), because it may dangle while nobody uses it, and that memory doesn't change because
a `*const T` leads to it (`readonly`), because other pointers may change it.

## Invariants

- LLVM's verifier runs on every module before the optimizer. A failure is a mistake in the compiler.
- Functions never get `mustprogress`, so a loop without an end stays a loop.
- Functions are marked `nounwind`, since panics end the program, and `uwtable`, so that debuggers and
  Windows can walk the stack.
- The same input gives the same object file, byte for byte.

## Optimization

The whole program is one LLVM module, and every function except `main` is internal to it. LLVM therefore
sees every call, as with link-time optimization in C.

| | Debug | Release |
|---|---|---|
| Passes | `default<O0>` | `default<O3>`, with inlining and vectorization |
| Machine code | fast to generate | fast to run |

`--cpu` takes `x86-64`, `x86-64-v2`, `x86-64-v3`, `x86-64-v4` or `native`. The default is `x86-64-v3`, which
has AVX2. Other names are refused here, because LLVM would end the compiler.

## Cost

Generating IR is one walk over the MIR. Nearly all the time of a build is spent inside LLVM.

## Example

```crust
fn add(a: i32, b: i32) -> i32 { a + b }
fn main() -> i32 { add(40, 2) }
```

In a debug build, `add` becomes:

```llvm
define internal noundef i32 @crust.add(i32 noundef %0, i32 noundef %1) #0 {
start:
  %2 = alloca i32, align 4
  %3 = alloca i32, align 4
  %4 = alloca i32, align 4
  %5 = alloca i8, align 1
  store i32 %0, ptr %3, align 4
  store i32 %1, ptr %4, align 4
  br label %bb0

bb0:                                              ; preds = %start
  %6 = load i32, ptr %3, align 4
  %7 = load i32, ptr %4, align 4
  %8 = call { i32, i1 } @llvm.sadd.with.overflow.i32(i32 %6, i32 %7)
  %9 = extractvalue { i32, i1 } %8, 1
  %10 = zext i1 %9 to i8
  store i8 %10, ptr %5, align 1
  %11 = load i8, ptr %5, align 1
  %12 = trunc i8 %11 to i1
  br i1 %12, label %panic, label %bb1

bb1:                                              ; preds = %bb0
  %13 = load i32, ptr %3, align 4
  %14 = load i32, ptr %4, align 4
  %15 = add i32 %13, %14
  store i32 %15, ptr %2, align 4
  %16 = load i32, ptr %2, align 4
  ret i32 %16

panic:                                            ; preds = %bb0
  call void @crust_rt.panic(ptr @0, i64 47)
  unreachable
}
```

In a release build only the C function `main` is left, and all it does is return 42.
