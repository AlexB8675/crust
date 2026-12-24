# Diagnostics (`crust_diagnostics`)

## Purpose

Builds, collects and prints errors and warnings. Every stage reports into one `Diagnostics` and keeps going, so one
run shows every independent mistake.

## Data structures

| Type | What it is |
|---|---|
| `Code` | The code of an error, such as `E0200`, or of a warning, such as `W0001`. Each has a page in `docs/errors/`, which `crust explain` prints. |
| `Severity` | Whether it is an error or a warning, which the first letter of the code says. |
| `Diagnostic` | One error or warning: its code, message, primary label, other labels, and an optional suggestion. |
| `Label` | A span and a short note. The primary label marks the mistake with `^`, the others with `-`. |
| `Diagnostics` | Everything found so far. Its `map` runs jobs on many threads. Each has errors of its own, which are taken in by the order of the jobs. |

## Invariants

- Everything has a code, and every code has a page with a wrong and a corrected example.
- A warning never stops a program from being built, and never changes the exit code of `crust`. It is only for
  code that does nothing, where nobody can want it that way.
- Labels can be in different files. The one with the primary label is shown first.
- A label can point at a file as a whole, or a folder, that has no text. Then only its path is shown.
- Stages may report in any order. `into_sorted` puts errors in source order, so output never depends on
  how the compiler works inside.

## Algorithms

- **Printing:** labels become markers with a line, a start and a width, sorted by position. Each line is printed
  once, with one row per marker below it. Other files follow, each after a line with `:::`. A tab prints as four
  spaces, in the line and in the marker row alike, so they stay aligned. Chinese, Japanese and Korean characters and
  most emoji count as two columns. A span over several lines is marked on its first line.
- **Long lines** are cut to 160 columns around the marker, with a `…` where something is missing. If two
  labels on one line are too far apart for that, the line is printed once for each.
- **Cost:** sorting takes `n log n` for `n` errors. Printing one error only touches the lines it shows, and
  `crust` prints at most 100 errors and warnings. If there are more, errors come first.

## Writing a good error

1. The message says what is wrong, in the words of the person's own code: "`text` can't be changed".
2. The primary label is the place they need to look at. Others say why: "defined here".
3. The suggestion is something they can type. Leave it out when there is no obvious fix.
4. One mistake gives one error. Stay quiet about anything that follows from an earlier error.

## Example

```rust
Diagnostic::error(Code::E0307, use_span, "`text` can't be changed")
    .label("changed here")
    .also(let_span, "defined here")
    .help("write `let mut text`")
```

```
error[E0307]: `text` can't be changed
 --> src/main.crust:9:11
  |
7 |     let copy = text;
  |                ---- defined here
9 |     print(text);
  |           ^^^^ changed here
  |
  = help: write `let mut text`
```
