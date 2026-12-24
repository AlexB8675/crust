# Wrong signatures for C functions

The compiler can't see how a C function was declared. It believes what stands in the `extern "C"` block, and passes
the arguments accordingly. If a type or the number of parameters is different from the real one, the call is
undefined.

## Example

`sqrt` takes and returns a `double`, which is an `f64`:

```crust
extern "C" {
    fn sqrt(x: f32) -> f32;
}

fn main() -> i32 {
    sqrt(16.0) as i32
}
```

## Symptom

It returns -2147483648: `sqrt` reads eight bytes, of which only four have been set, and only half of its result is
used. Other mistakes work by accident for a long time, until a register happens to contain something else.

## How to avoid it

Copy the declaration from the C header or its documentation, type by type. This returns 4:

```crust
extern "C" {
    fn sqrt(x: f64) -> f64;
}

fn main() -> i32 {
    sqrt(16.0) as i32
}
```

| C on 64-bit Windows | Crust |
|---|---|
| `int`, `long` | `i32` |
| `unsigned int`, `unsigned long`, `DWORD` | `u32` |
| `long long` | `i64` |
| `size_t` | `usize` |
| `char`, for text | `u8` |
| `float`, `double` | `f32`, `f64` |
| `T *`, `const T *` | `*T`, `*const T` if it is never null, otherwise an enum with an empty variant |

`long` has 32 bits on Windows, but 64 on Linux.
