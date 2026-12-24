# Null pointers

A `*T` or `*const T` always leads to something, and so does the pointer in a slice or a `str`. One that is null is
undefined, even if nobody follows it: the optimizer relies on pointers not being null and removes checks for it, and an
enum uses null for its empty variant.

## Example

`last` follows `next` before it checks it:

```crust
struct Node { value: i32, next: *Node }

fn last(node: *Node) -> i32 {
    let next = node.next;
    let value = next.value;
    if next == 0 as *Node { return node.value; }
    value
}

fn main() -> i32 {
    let mut only = Node { value: 7, next: 0 as *Node };
    last(&only)
}
```

## Symptom

A debug build ends with exit code -1073741819 (`0xC0000005`, an access violation). The release build returns 7 here,
because it moves the load behind the check. With slightly different code it removes the check instead, since `next`
was followed before.

## How to avoid it

Use an enum with an empty variant. It takes no more space than a pointer, since null stands for the empty variant, and
`match` makes sure that nobody forgets that case. This returns 7:

```crust
struct Node { value: i32, next: Link }
enum Link { None, Some(*Node) }

fn last(node: *Node) -> i32 {
    match node.next {
        Link::Some(next) => last(next),
        Link::None => node.value,
    }
}

fn main() -> i32 {
    let mut only = Node { value: 7, next: Link::None };
    last(&only)
}
```

Declare C functions that can return null with such an enum too: `fn malloc(size: usize) -> Memory;` with
`enum Memory { None, Some(*u8) }`.
