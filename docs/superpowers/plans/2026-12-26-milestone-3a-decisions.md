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

## Random loops

- The test compares random loops with the same loops in Rust, instead of running them itself as the plan says. Why: Rust
  is what the rules come from, and a second reading of the rules by the same author would repeat a mistake. *If wrong:*
  the generator can stay, with another judge.
- A second test compares which functions are rejected. Why: the first one found hardly any mistake in the types of loops,
  since those that it can run have to be right. *If wrong:* it takes three seconds.
- Every expression is checked as if it was reached, as in Rust. Why: the tests found that `return; if c { } else { 5 }`
  and `let x: bool = { let y = loop { continue; break 6u8; }; y };` were accepted, because what came before an expression
  changed its type. The repair after Gemini's attack was a special case of this rule for loops, and is gone. *If wrong:*
  one line in `expr`.
- Three differences to Rust stay. If a condition is a constant, only the branch that runs counts for whether a variable
  has a value. In a `match`, the arms below an `if` that never finishes don't count either. And a variable whose value
  never arrives is a `()`, where Rust has the type `!`. Why: the first two accept more programs that are right, and the
  third only matters in code that nothing reaches. *If wrong:* the generator avoids them, so they can change on their own.
- `break || c` is `(break) || c`. Rust reads a closure there, and so will Crust once it has closures. Nobody writes this
  except a generator. *If wrong:* an error for it now.
- The scanner's signs stay characters, although the plan wanted an enum for them. Why: `takes(')')` can't get clearer,
  and each sign would be written down twice. The parser compares `Binary::Power` instead. *If wrong:* a small change to a
  test program.

## Speed

- The step of a counter keeps its promise to LLVM that it never overflows, although it gains nothing: four loops with
  `i / 64` and `i % 64` take as long without it, also with ends that LLVM can't know. The plan had measured 25%, before
  there was a `for`. Why: it is true, and debug and dev builds need no check there. *If wrong:* one function in
  `llvm.rs`.

## After Gemini's review of the branch

- A value that never arrives, as in `(return 1) + 2`, fits every place that says which type it needs, but no operator,
  `&`, `[]`, `.`, call or `for` works on it. Why: before, `(return 1)(2)` crashed the compiler and `(return 1) + false`
  was accepted, both already without this branch. My first rule was that such an operation is an error only if it is
  wrong for every type. Gemini broke it in both directions, because it needs sets of types: what is on the left of
  `… + 1usize` can still be a pointer. The new rule needs none, and is Rust's, except that Rust also accepts `!return`,
  `&return`, and comparisons such as `n == return` if the type on the left can be compared with only one type. *If
  wrong:* `unary`, `address_of` and `right_operand` can let these through.
- The patterns for a value that never arrives must cover the type that they say, as in Rust: `let 1 = return;` is an
  error. Why: Gemini found that nothing was checked there. Without a type there is nothing to cover, so
  `match (return) { x if c => { } }` is fine, but not if `x` is used as a `()`. *If wrong:* one condition in
  `finish_patterns`.
- `for i in (return)..(return)` counts through an `i32`, and Rust rejects it. Why: one end that never arrives is fine in
  both, so two of them get the type of a number that nothing decides. Rust can only say that `Range<!>` is no iterator.
  *If wrong:* one line in `range`.
- The compiler checks its own result after type checking, in debug builds, as it already did for the HIR and the MIR.
  The unit tests do the same with every program. Why: the crash happened because an unknown type without an error got
  through. *If wrong:* one line in `pipeline.rs`.
- What a pattern keeps (E0316) is read from the finished pattern, which says whether a variable gets a copy or an
  address, and each address is reported once. Why: Gemini found a pattern with alternatives where an address was missed,
  and after my repair one where a copy was reported. Both came from guessing this from the source. All alternatives
  are merged first, because comparing each with every value took seconds for a few thousand. *If wrong:* everything about
  this is in `kept.rs`.
- What an element of an array, a moved or a converted pointer leads to isn't followed for E0316, so an address can be
  kept there without an error: `let &x = [&1].as_ptr();`. Why: the source doesn't say which element is read, and guessing
  rejected correct programs such as `let &x = [&a, &1].as_ptr();`. `[&1][0]` wasn't followed either. *If wrong:* one
  `match` in `check_taken`.
- An operation with a wrong side has no result, so nothing more is said about it, except that a comparison is always a
  `bool`. Why: `let d: isize = p - 1.5;` gave two errors for one mistake. *If wrong:* some mistakes are only found after
  another one is repaired.
- The random tests only change an array through its pointer while a loop goes through it. Why: the Rust side did both
  at once, which Rust doesn't promise to allow, so it was no judge there. *If wrong:* two lines of the generator.
- E0316 still looks only at the expression itself, so `for x in &[1, 2] { p = x; }` isn't found. Why: following
  pointers through variables needs what the ownership pass will know (milestone 4). It is documented instead. *If
  wrong:* a wrong program gets no error, like every other pointer to memory that is gone.
- The help for a variable that can't change is "declare it as `mut i`", since `let mut i` is wrong in a `for`.
