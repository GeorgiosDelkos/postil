# Postil code layout (#377)

Write code in its final form from the first edit; `cargo fmt`, `oxfmt` and the linters only
confirm it.

- Separate the logical blocks inside a function with a blank line.
- In a long function, put a blank line before every return: an explicit `return`, or a Rust
  trailing return expression.
- A short function of two or three statements stays compact, with no extra blank line.
- This holds for Rust (`src/`) and JavaScript (`ui/`, `tests/`) alike.
- CI checks the blank line before a return: `tools/layout-check` in the Rust (`--fix` adds the
  missing lines), the oxlint rule `layout/blank-before-return` in the JavaScript.
