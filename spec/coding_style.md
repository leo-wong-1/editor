# Coding style

## Design

- Always value performance / efficiency / simplicity over strictly correctness / defensive design, let me know if there is any trade off to make.
- Fix bugs at the root with the structurally right design, not the smallest patch. Minimize accidental complexity, accept inherent complexity.
- When a bug comes from messy structure (re-entrancy, unclear ownership, stale state), fix the structure: run workspace-level operations at workspace level, scope ownership to the pending operation instead of self-references.
- Deferring (e.g. `window.defer`) to dodge re-entrancy is a hack, not a fix.
- Locks are sync (`parking_lot`) and never held across an `.await`: do the async work unlocked, then lock to apply. Work that must run in order is chained explicitly, not serialized by an async mutex. Async primitives are for waiting that is the point (the git object read `Semaphore`).
- Prefer strict code over defensive design. A state unreachable by design panics (plain indexing, `unwrap`/`expect`) instead of taking a fallback branch; no untestable dead fallback code.
- Log a swallowed error where it is handled, with plain `match` / `if let Err` and `log::error!("{error:#}")`; no logging extension traits on `Result` or `Task`. A detached task logs its own error inside its body before `detach`.

## Lint

- If a `cargo lint` rule looks wrong, report it instead of contorting code; the lint lives in neowu/core_rs_workspace `tool/lint` and gets improved.
- Closures and `async` blocks are capped at 200 lines (`max_closure_lines` in `xtask`), above the lint's default of 50 because gpui scope wrappers and spawned tasks hold whole function bodies. Lower it as long closures are moved; do not split one only to pass the limit when the result is an `_inner` function with the same body.
