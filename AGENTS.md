# Overview

this is Zed fork and trim down everything i don't need

# code style

- Default to no comments, Add one only to explain intent or non-obvious behaviour, in at most 2 lines; detail goes to `/spec`
- Prefer straightforward code over unnecessary encapsulation and abstraction
- Format Rust code with `cargo +nightly fmt --all`
- Leave no warning from `cargo lint`: fix, or if the rule does not fit, mark it with `#[expect()]` or `// lint: expect()`
- Use the rules above for routine changes. Consult `spec/coding_style.md` only when a style decision is complex, ambiguous, or requires judgment beyond those rules.

# spec

- update `/spec` to reflect what code and design changed
- for spec doc, only keep key design decisions / behaviour / requirements, always goes to code for impl details

# test

- add unit tests for every function added or changed
- for e2e test, put to `test` (layout in `spec/test.md`)
- automation ui test, follow `spec/automation.md`
