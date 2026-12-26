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
