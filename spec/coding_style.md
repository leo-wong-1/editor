# Coding style

## Design

- Always value performance / efficiency / simplicity over strictly correctness / defensive design, let me know if there is any trade off to make.
- Fix bugs at the root with the structurally right design, not the smallest patch. Minimize accidental complexity, accept inherent complexity.
- When a bug comes from messy structure (re-entrancy, unclear ownership, stale state), fix the structure: run workspace-level operations at workspace level, scope ownership to the pending operation instead of self-references.
- Deferring (e.g. `window.defer`) to dodge re-entrancy is a hack, not a fix.
- Locks are sync (`parking_lot`) and never held across an `.await`: do the async work unlocked, then lock to apply. Work that must run in order is chained explicitly, not serialized by an async mutex. Async primitives are for waiting that is the point (the git object read `Semaphore`).
- Prefer strict code over defensive design. A state unreachable by design panics (plain indexing, `unwrap`/`expect`) instead of taking a fallback branch; no untestable dead fallback code.
- Log a swallowed error where it is handled, with plain `match` / `if let Err` and `log::error!("{error:#}")`; no logging extension traits on `Result` or `Task`. A detached task logs its own error inside its body before `detach`.

## Errors

- `exception::Exception` is the only error type; `anyhow` and `thiserror` are gone from the workspace. It is a stack of causes, each with an optional `ErrorCode`, message and the location where it was raised. `{error}` is the messages of the stack, one per line, for anything shown to the user; `{error:#}` and `{error:?}` are the backtrace with codes and locations, for the log.
- Explicit over magic: signatures spell out `Result<T, Exception>` (no alias), and `exception!` is the only way to raise one: `return Err(exception!("..."))`, no `bail!`/`ensure!`. The message is a format string with its arguments, as in `format!`, so a literal `{` is written `{{`; the options `code = `, `source = ` come before it, in that order. It carries no severity: the site that handles the error picks the log level.
- No `.context()`: put what the reader needs in the message, or stack a new exception on the cause with `exception!(source = error, "...")` when the cause alone does not say which item failed. `Option` uses `.ok_or_else(|| exception!(...))`.
- No error enums: return the exception from where the failure happens. When a caller must tell one failure apart, give it a code, declared once as a `const ErrorCode` in the crate's `error_code` module, and match `error.code`. An exception stacked on top without a code of its own inherits its source's code, so the top level `code` is always the one to compare.
- `?` converts a std error into an exception that keeps the message and source chain and records the location of the `?`, but not the type, so check `io::ErrorKind` or other typed errors before converting. `fs` codes `NOT_FOUND` and `ALREADY_EXISTS` on the operations callers check (create, rename, load); `lsp` codes server error responses by kind.
- `Display`/`Debug` print the message, then the whole stack, also in UI text (toasts, prompts): the first line is the message.
- A shared task's error is `Arc<Exception>`; turn it back with `Arc::unwrap_or_clone` instead of formatting it into a new message.

## Lint

- If a `cargo lint` rule looks wrong, report it instead of contorting code; the lint lives in neowu/core_rs_workspace `tool/lint` and gets improved.
- Closures and `async` blocks are capped at 200 lines (`max_closure_lines` in `xtask`), above the lint's default of 50 because gpui scope wrappers and spawned tasks hold whole function bodies. Lower it as long closures are moved; do not split one only to pass the limit when the result is an `_inner` function with the same body.
- Build a `String` with `util::write_str!` / `util::writeln_str!`, not `write!(..).expect()`/`.ok()` or `push_str(&format!(..))` (`format_push_string`); writing to a `String` cannot fail, so the macros carry that `expect` once. `write!` stays for `Formatter` and `io::Write`.
