# Tests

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
  `cargo run -p language_test -- <sample> <file.png>` saves a screenshot of one
  sample and exits. Samples are opened through a real project, so the language
  comes from the registry and the file name as in the app, and the header
  names the language and the lexer grammar that highlights it. A screenshot
  waits up to 3 s for the sample's language to load. No language server runs
  (no semantic tokens) and no keymap is loaded. Add a file to `assets/` to
  cover another language; run it before and after a highlighting change.
- Name packages `<topic>_test`. Members are picked up by `test/*`.

## Running

- `cargo test -p <name>` runs one package; `cargo test` alone runs only the
  default member (`ed`).
