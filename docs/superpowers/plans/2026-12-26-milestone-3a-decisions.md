# Milestone 3a: decisions

What was decided while building [milestone 3a](2026-12-26-milestone-3a-loops.md), where neither the design nor the plan
gave an answer, or the plan had to change. "If wrong" says what it takes to undo each one.

## Loops and labels

- A label that is a keyword, a built-in type or `_` is E0100, not E0001 as the plan says. Why: E0001 is about characters
  that Crust doesn't know, and its page would not help. Foreign letters in a label stay E0001. *If wrong:* one code.
- A label where a `;` is missing, as in `x = 1 'a: loop { }`, is a missing `;` (E0101). *If wrong:* a message.
- The printed HIR shows labels only for loops that an inner loop leaves or repeats. Why: all others would only add
  numbers to read. *If wrong:* one condition.
- After `break` with a value in a `while`, the value is still checked, and the `while` counts as an unknown value. Why:
  a function that ends with such a loop would get a second error, that it returns nothing. *If wrong:* one line.
- If one `break` of a `loop` has a mistake, the value of the loop fits everything. Why: one mistake, one error.
  *If wrong:* an error can show up only after the first one is corrected.

## `for` over ranges

- `for i in 0..{ n } { … }` is one error, which says that the block needs parentheses. Why: by Rust's rules the first
  block is the body, and three errors about the second one would follow. *If wrong:* one function in the parser.
- `for (i = 0; i < n; i++)`, as in C, is one error with the way to write it here. Why: people who know C will write it.
  *If wrong:* one function in the parser.
- `loop`s and `for`s have one list of loops in the MIR builder, in a file of their own (`build/loops.rs`), and the parser
  has one too (`parser/loops.rs`). *If wrong:* moving code.
- A `for` with a pattern that doesn't fit every value suggests a name and a `match` inside. Why: the help of a `let`,
  "write `if let`", makes no sense there. *If wrong:* a text.

## `for` over slices and arrays

- `BodyTypes::for_values` has the type of one value, and nothing says whether it is a pointer or a copy. Why: the type
  of what the loop goes through says it already, and two places can't disagree. The plan had a field for it.
  *If wrong:* one more field.
- An array is only copied if the loop has an assignment or a call. Why: everything else can't change it. *If wrong:* a
  loop would see its array change; `arrays_are_kept` and `for_each.crust` test this.

## After Gemini's first attack

Seven findings. Six are repaired: a `break` inside the value of a `break` was forgotten (the compiler crashed, or lost a
`const`), breaks in code that nothing reaches weren't compared, the pattern of `for 0 in (return)..5` wasn't checked, a
block with more behind it at the end of a range gave several errors, and two texts. Its three programs and ten correct
ones ran without a change.

- `fn f() -> i32 { for i in 0..(return 1) { } }` stays an error, and is fine with a `;` behind it. Why: Rust does the
  same with both. *If wrong:* one line.
- After `for i in 0..{ 3 }`, a `{` on the next line starts a new block, so the range has no end. Why: a forgotten end is
  as likely as forgotten parentheses. *If wrong:* one condition in the parser.

## Comparing enums without fields

- A variant such as `First()` or `Second { }` has no fields either, so its enum can be compared. Why: only the number of
  the variant matters. *If wrong:* one function.
- `<` on such an enum stays an error that suggests `as i32`, and a number never becomes an enum. Why: the order of the
  variants is seldom meant, and not every number has a variant. *If wrong:* a line in the table of operators.
