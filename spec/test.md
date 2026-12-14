# Tests

Use unit tests for expected behavior and error handling for recoverable failures.
Clippy flags debug assertions. Reserve runtime assertions for invariants that must be enforced in release builds.

## Where a test goes

- **Unit test**: a `#[cfg(test)]` module next to the code, in the crate that
  owns it. It uses only the crate's own dependencies. Every function added or changed gets one.
- **End-to-end test**: a test that needs more than the crate under test, such as
  another dependency (a real grammar). "End-to-end" means real
  parts and runtime, no mocks. It does not mean launching the whole app: test
  the part in question directly. GUI flows through the running app go through
  `edctl` (`automation.md`) instead. Each one lives in its own package under
  `test/<name>/`:
  - `tests/*.rs` holds the tests;
  - `src/lib.rs` holds support code the tests share; the tests exercise it, so
    it has no unit tests of its own; a package without support code has no `src/`;
  - `assets/` holds fixed input files the tests read in place (via
    `CARGO_MANIFEST_DIR`); only per-run state goes to a temp dir.
- No crate has `[dev-dependencies]`. A test that needs one is an end-to-end
  test. If the code under test is private (e.g. inside the `ed` binary), move
  the dependency-free core into the library crate that fits, so the e2e
  package can call it, and keep the caller as a thin adapter.
- No doctests: every library target sets `doctest = false` (add it to any new
  `[lib]`), so `cargo test` skips the empty doctest pass.
- `cargo lint` treats the tests under `test/` as real callers (`api_tests` in
  `xtask`): a `pub` item only they use counts as used. An item used only by
  unit tests is reported as unused and is removed with its tests.

## Packages

- `test/lexer_test` is where a bundled grammar is tested; `crates/lexer`'s
  unit tests cover only the engine, with grammars written in the test. Each
  grammar has its own test file (`tests/<grammar name>.rs`), which is where
  assertions specific to it go. It checks each
  source file in `assets/<grammar name>/`: lexed by that grammar and
  compared with the token dump next to it (`<source>.tokens`: one line per
  token with its capture, text, class, bracket side and definition flag, then
  the embedded parts). A case is a small source file named for what it shows;
  to add or change one, edit the source, run
  `LEXER_TEST_UPDATE=1 cargo test -p lexer_test` and review the dump's diff.
  Every bundled grammar must have a test file and at least one case.
- `test/action_test` reads the source instead of running anything: it lists
  the actions declared in `crates/actions` and scans the other crates for
  each one. An action taken as `_: &Action` (or named as `::<Action>`) counts
  as handled; any other mention outside a `use` counts as constructed. Rules
  in `action.md`. It does not tell whether the handler is registered (the
  compiler reports an unused handler) or whether you still want the action.
- `test/gpui_test` covers the parts of `gpui` that need the platform under
  them: `LineLayoutCache` shaping through CoreText (`AppleTextSystem`) with a
  font macOS ships. A unit test in `gpui` never fakes the platform.
- `test/task_test` runs each language's runnable scanner (what
  `ContextProvider::find_runnables` calls, e.g. `languages::go::go_runnables`)
  over real fixture files in `assets/` (the folder stands in for the worktree
  root) and feeds what it finds to the task builders behind
  `ContextProvider::runnables` (public in each language module, e.g.
  `languages::go::go_tasks`). It runs no app or project, so the async
  `package.json` lookups are supplied by the test; the click-to-terminal path is checked with `edctl`. Rust runnables
  come from rust-analyzer and are not covered.
- `test/theme_test` is a GUI tool, not a test target: everything is in `src/`
  (`main.rs` plus modules with unit tests), and `cargo run -p theme_test`
  shows it (`theme.md`). GUI code can't run under `#[test]`: AppKit needs the
  process's main thread, libtest runs tests on spawned threads, and quitting
  the app ends the process before the harness reports. A GUI check is a binary
  like this, or goes through `edctl` against the running app.
- `test/language_test` is a GUI tool like `theme_test`, for checking syntax
  highlighting by eye: `cargo run -p language_test` lists the sample files in
  `assets/` and opens the selected one in a real editor;
  `cargo run -p language_test -- <sample> <file.png> [line]` saves a screenshot of one
  sample and exits; `line` scrolls that line to the top first, for the part of
  a sample below the window. Samples are opened through a real project, so the language
  comes from the registry and the file name as in the app. `assets/` is the
  project's worktree and the editor has the project, so each sample's language
  servers start as in the app (found through the login shell's environment,
  which is why the binary answers `--printenv` like `ed`), and semantic
  tokens, diagnostics and inlay hints show. The header names the language, the
  lexer grammar that highlights it, the running servers, and "semantic tokens"
  once a server's tokens are applied; a server that is not installed is simply
  missing there. No keymap is loaded.
  - Checked with servers: Rust (rust-analyzer) and TypeScript (tsgo, biome).
    `assets/Cargo.toml` makes `sample.rs` a crate of its own (rust-analyzer
    sends no semantic tokens for a file outside a crate); its `Cargo.lock` is
    committed and its `target/` ignored. Other samples start their servers
    too when installed, but are loose files with no project around them.
  - A screenshot is taken once the sample is settled for 1 s: the language is
    loaded and, for a language with semantic token rules, the tokens are in
    and no server reports work in progress. It gives up waiting after 60 s
    and takes the screenshot anyway (missing server, no tokens, no language).
    While waiting it draws the window itself: the window is not on screen,
    and an editor that was never drawn has no visible rows, so it would skip
    the server's "tokens changed" refresh and keep rust-analyzer's first,
    unresolved answer.
  - Add a file to `assets/` to cover another language; run it before and
    after a highlighting change.
- Name packages `<topic>_test`. Members are picked up by `test/*`.

## Running

- `cargo test -p <name>` runs one package; `cargo test` alone runs only the
  default member (`ed`).
