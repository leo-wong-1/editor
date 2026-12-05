# Overview

this is Zed fork and trim down everything i don't need

always value performance / efficiency / simplicity over strictly correctness / defensive design, let me know if there is any trade off to make

# code style

- Default to no comments, Add one only to explain intent or non-obvious behaviour, in at most 2 lines; detail goes to `/spec`
- Prefer straightforward code over unnecessary encapsulation and abstraction
- Format Rust code with `cargo +nightly fmt --all`
- Leave no warning from `cargo lint`: fix, or if the rule does not fit, mark it with `#[expect()]` or `// lint: expect()`

# spec

- update `/spec` to reflect what code and design changed
- for spec doc, only keep key design decisions / behaviour / requirements, always goes to code for impl details

# test

- add unit tests for every function added or changed
- for e2e test, put to `test` (layout in `spec/test.md`)
- automation ui test, follow `spec/automation.md`
