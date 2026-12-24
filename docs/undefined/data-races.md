# Data races

If two threads use the same memory at the same time and one of them writes, the threads have to be synchronized:
with a lock, an atomic, or by waiting for a thread to end. Otherwise the behaviour is undefined.

Crust can't start threads by itself yet, but a program can already be part of one that does, for example through C.

## Example

One thread calls `wait`, and another one sets `IS_DONE`:

```crust
static mut IS_DONE: bool = false;

fn wait() {
    while !IS_DONE { }
}

fn main() {
    IS_DONE = true;
    wait();
}
```

## Symptom

A debug build seems to work. In a release build, `wait` may never return: nothing in the loop changes `IS_DONE`, so
the optimizer reads it only once. Counters that several threads increase lose some of the steps, and values of
several parts can be read half old and half new.

## How to avoid it

Let each thread work on memory of its own, and put the results together after the threads have ended. This returns
10. Each call of `add_up` could run on a thread of its own:

```crust
struct Work { numbers: *const [i32], sum: i32 }

fn add_up(work: *Work) {
    let mut i = 0;
    while i < work.numbers.len() {
        work.sum += work.numbers[i];
        i += 1;
    }
}

fn main() -> i32 {
    let numbers = [1, 2, 3, 4];
    let mut first = Work { numbers: &numbers[..2], sum: 0 };
    let mut second = Work { numbers: &numbers[2..], sum: 0 };
    add_up(&first);
    add_up(&second);
    first.sum + second.sum
}
```

Where threads have to share something, use the functions of the operating system for locks until the standard
library has its own.
