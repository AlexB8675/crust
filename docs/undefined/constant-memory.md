# Changing constants and literals

Text such as `"crust"`, and everything that a `const` or a `static` without `mut` leads to, never changes. The type
system helps: you get a `*const T`, which can't be written through. But a conversion can remove the `const`.

## Example

```crust
fn main() -> i32 {
    let word = "crust";
    let letters = word.as_ptr() as *u8;
    letters[0] = 67;
    letters[0] as i32
}
```

## Symptom

A debug build ends with exit code -1073741819 (`0xC0000005`, an access violation), because this memory is read-only.
The release build leaves out the write and returns 99, the old letter. Equal constants can share their memory, so a
change could also show up in all of them.

## How to avoid it

Copy the text into a variable, and change that. This returns 67:

```crust
fn main() -> i32 {
    let word = "crust";
    let mut letters = [0u8; 5];
    let mut i = 0;
    while i < word.len() {
        letters[i] = word.as_bytes()[i];
        i += 1;
    }
    letters[0] = 67;
    letters[0] as i32
}
```

Removing `const` with a conversion is allowed as such, for example for a C function that is declared without `const`
but only reads.
