# GUI automation (`edctl`)

## Decision

Agents test the editor through a control socket and a CLI, not macOS
accessibility, MCP, or screen scraping. GPUI paints the whole window with
Metal, so the OS sees no UI structure; the app reports what it painted itself.

- `crates/control` holds the protocol (newline-delimited JSON over a Unix
  socket, one response per request) and the `edctl` binary. It has no GPUI
  dependency, so any agent or shell script can drive the app.
- The server lives in the app (`ed::control_server`). It only runs when the
  app starts with `ED_CONTROL` (socket `$TMPDIR/ed-control-<pid>.sock`) or
  `ED_CONTROL_SOCKET=<path>`; otherwise nothing is recorded or opened.

## Development workflow

- Verify new features and UI changes in the running app with `edctl`
  (`launch --fresh`, drive, then check `tree`/`state`/`screenshot`), not only
  by building.
- When a feature can't be tested this way (missing command, element or state
  not exposed, unreliable settling, etc.), extend the control protocol, server,
  or GPUI recording as part of that work rather than skipping the check, and
  update this spec.

## Behaviour

- `edctl launch [--fresh]` starts the `ed` next to it with automation enabled
  and returns once a window exists. `--fresh` uses a new data directory so
  tests never touch the user's session; it also holds the instance's state
  (single-instance lock and log, `platform.md`), so a fresh release build runs
  beside the user's own release build. `launch` prints the pid, socket, data
  directory and log file. Other
  commands find the socket via `--socket`, `$ED_CONTROL_SOCKET`, or the only
  live `ed-control-*.sock` (stale ones are removed).
- `tree` lists, from the last frame, every element that has an id and takes
  mouse input or focus, with its visible bounds (logical px, window-relative),
  whether it is clickable, focusable, or focused, and the text lines painted
  inside it. Ids are the `/`-joined element id path without view and
  focus-handle ids, and component type paths are shortened to their last
  segment. Text too small to read (e.g. the minimap) is left out. The
  terminal paints same-styled text on a line as one run, spaces included, so
  `wait --text` can match a phrase of its output.
- `state` reports the window's bounds and its display's visible area,
  workspace roots, panes and items, and the active editor's text and
  selections. `screenshot` renders the last frame offscreen at device
  resolution, so the window may be hidden or covered. It waits for the window
  to settle first (no redraw and no animation frame pending); `--no-settle` captures the current frame, to see an
  animation mid-flight.
- `action <name>` dispatches the action's argument-free form (`action.md`,
  "Action values and names"); it takes no arguments, so an action that needs
  input is driven with `keys`.
- `action`, `keys` (keymap syntax), `type`, `click`, `mouse`, and `scroll`
  inject input as the platform would: keystrokes hide the cursor and injected
  mouse/scroll events show it again, so hover features (e.g. cmd+hover links),
  which ignore a hidden cursor, behave as with real input. Each event is dispatched in its own
  update and followed by a draw, so the next event sees the new focus and key
  contexts. Mutating commands return once the window has stayed clean for a
  few frames (at most 1s). `click`/`scroll` target `--id`, `--text`, or `--at`;
  ambiguous matches fail and list candidates for `--nth`.
- `resize <width> <height>` sets the window's content size (logical px) and
  returns once it has settled, to test layout and presentation across sizes
  without accessibility scripting.
- `bindings [keystrokes]` reports the key contexts from the window root to the
  focused element and, for the keystrokes, every binding in the keymap with
  its context predicate and whether it matches those contexts, latest in the
  keymap first (of the matching ones the deepest context wins, then the
  earliest listed). It replaces an in-app key context view: troubleshoot
  keybindings with it.
- There is no syntax tree or highlights inspection command; check a grammar
  by eye with `test/language_test` (`test.md`).
- `wait` polls `tree` for an element or text to appear or disappear, or for
  focus to move to an id.
- `state` lists the editor panes and, separately, the Git History and
  Terminal mode panes, each
  with whether it is the workspace's focused pane, the active pane of its
  group, and whether it holds keyboard focus, plus the current mode.
- GPUI only sends focus-in/out events while the window is active (frontmost),
  so checks that depend on a pane becoming active on focus need the app in
  front; a background window keeps keyboard focus but no pane activates.
- `state` lists the left, bottom and right docks: open or not, the visible
  panel's persistent name, and whether the dock holds keyboard focus.
- `state` also lists the project's language servers with the progress work
  each reports in flight. `wait-lsp`
  polls it until a (named) server exists and has reported no work for 1s,
  since servers go briefly quiet between phases (e.g. rust-analyzer's fetch
  then index). Use it instead of fixed sleeps before LSP-driven steps.
- `state` also counts the registered observers of each global, by type path
  (`App::global_observer_counts`). Names are only recorded while automation
  is on, so a global observed before it started shows as its `TypeId`. A
  count that keeps growing as views open and close means a view leaves its
  callback behind (a detached observer is only pruned when the global next
  changes, `model.md`).
- `perf-reset` / `perf` measure CPU cost between two points, to compare
  builds on a scripted workload. They report the process's CPU time,
  retired instructions and cycles (`proc_pid_rusage`; instructions are the
  low-noise number for A/B comparisons), the main thread's CPU time, and the
  window's drawn frames: count and total/mean/p50/p95/max of draw, build
  (render, layout, prepaint), paint, and present, plus lines shaped by the
  platform text system (line layout cache misses). Compare per-frame costs,
  since animations decide how many frames a workload draws. Measure release
  builds with the window visible: macOS throttles hidden windows.

## GPUI support

- `App::enable_ui_snapshots` turns on recording. Divs record themselves in
  paint; `ShapedLine`/`WrappedLine` record painted text with the current id
  path; custom elements that take input (the editor, id `editor`) call
  `Window::record_ui_element`. Recording is part of the paint range, so cached
  views replay their entries.
- `Window::reset_frame_stats` starts per-window frame timing; nothing is
  timed or stored before it is called.
- `PlatformWindow::render_to_image` (Metal readback on macOS) backs
  `Window::capture_image`.
