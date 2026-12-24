# Values that a type doesn't have

Some types don't use all patterns of their bits. Making one of the others is undefined, even if nobody looks at it:

| Type | Allowed |
|---|---|
| `bool` | 0 and 1 |
| `char` | 0 to 0xD7FF and 0xE000 to 0x10FFFF |
| an enum | the numbers of its variants, and valid contents |
| `str` | valid UTF-8 |

Numbers have no invalid values, so memory can be read as any type of number.

## Example

The byte could come from a file or the network. It isn't 0, 1 or 2:

```crust
enum Light { Red, Yellow, Green }

fn seconds(light: Light) -> i32 {
    match light {
        Light::Red => 40,
        Light::Yellow => 3,
        Light::Green => 30,
    }
}

fn main() -> i32 {
    let mut byte = 7u8;
    let light = *(&byte as *Light);
    seconds(light)
}
```

## Symptom

A debug build returns 30, although the light isn't green, and a release build something like -2147483645: `match`
has no arm for 7, so it runs any of them, or reads what comes after a table of results. A `bool` with the value 2
can be both true and false, depending on how it is tested.

## How to avoid it

Read a number, and check it before you make another value of it. This returns 40:

```crust
enum Light { Red, Yellow, Green }

fn light(byte: u8) -> Light {
    match byte {
        1 => Light::Yellow,
        2 => Light::Green,
        _ => Light::Red,
    }
}

fn seconds(light: Light) -> i32 {
    match light {
        Light::Red => 40,
        Light::Yellow => 3,
        Light::Green => 30,
    }
}

fn main() -> i32 {
    let mut byte = 7u8;
    seconds(light(byte))
}
```
