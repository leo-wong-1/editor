# Executors

- Tasks are `async_task` tasks dispatched straight to GCD. `gpui::executor`
  owns `Task`, `Priority`, and both executors; `PlatformDispatcher` is the only
  seam (main queue, global queues by priority, `dispatch_after`).
  There is no scheduler crate, scheduler trait, or test scheduler.
- Dropping a `Task` cancels it; `detach` lets it finish.
- A cancelled future stops at its pending `.await`, so code after that point never
  runs. Cleanup that must run anyway goes in a `gpui::defer` guard (or
  `AsyncApp::on_drop`), disarmed with `abort()` on the success path.
- Foreground tasks run in spawn order on the main thread and take no priority;
  only background spawns do. A foreground future polled or dropped off its spawning thread panics.
- A timer is a single task whose first schedule is the delayed dispatch.
- `gpui::block_on` / `ForegroundExecutor::block_with_timeout` park the calling thread; on timeout the
  unfinished future is handed back.
- No dedicated-thread executors and no fallible (cancel-as-`None`) tasks.
- Time is `std::time::Instant`; there is no fake clock.

# Async channels

No `postage`. Pick by shape:

| need | use |
|---|---|
| one reply / completion signal | `futures::channel::oneshot` |
| "done" barrier (fires when the sender drops) | `oneshot::Sender<()>`, never sent, just dropped; waiters ignore `Canceled` |
| bounded queue, one consumer | `futures::channel::mpsc` |
| queue with several competing consumers | `async_channel` |
| latest value / "something changed" | local `watch` crate |

## `watch` semantics

- Values coalesce: receivers see the latest value, not every send. Every
  `send` counts as a change, even an equal value.
- A receiver's initial value counts as seen (`Sender::receiver()`, clones,
  `channel()`). `changed()` only resolves after a later send. A loop that has
  to act on startup runs its body once before the first `changed()`
  (see `maintain_buffer_languages` and `maintain_workspace_config` in `lsp_store`).
- `borrow()` marks the current value as seen, so a send that races between
  `borrow()` and `changed()` is not lost. Wait for a condition with
  `while !*rx.borrow() { if rx.changed().await.is_err() { break } }`.
- The sender can't read the value back. Owners that need to read it keep a
  `(Sender, Receiver)` pair and borrow through the receiver.
- `changed()` returns `Err` once the sender is dropped, but a final unseen
  value is still delivered first. Waiters must treat `Err` as "give up"
  instead of looping.
- A live `borrow()` guard holds the lock and blocks `send`; don't hold it
  across an await or a send.
- `send` with no live receiver returns `Err` but still stores the value;
  callers ignore it (`.ok()`).
- `Receiver::borrow` can clash with `std::borrow::Borrow`; call
  `watch::Receiver::borrow(&mut rx)` when it does.

## Scan barriers

`Worktree::refresh_entries_for_paths` / `add_path_prefix_to_scan` return a
`oneshot::Receiver<()>` that resolves (with `Canceled`) once the scanner has
processed the request. Callers that don't wait `drop` it explicitly.

## Worktree scanner state

`BackgroundScanner.state` is a sync mutex shared by the scan workers and never
held across an await. A step reads what it needs from disk first (`.git`
probes above a path, a `.gitignore`'s contents, a repository's git
directories) and then takes the lock to apply it. `reload_entries_for_paths`
applies a whole batch under one lock, so a status update never publishes half
of a rename. Because the read and the apply are separate steps, the apply
re-checks the snapshot (e.g. the work directory is still indexed) rather than
trusting what was true during the read.

Refresh requests have one consumer at a time. The scanner's main loop takes
them when idle; while directory or ignore workers run, the scanner task itself
serves them beside the workers (`serve_scan_requests_during`), so a user refresh
stays ahead of a long scan and two refreshes never overlap. The workers never
take requests. A full rescan requested mid-scan is deferred, barrier included,
to the main loop, which runs it before any later request.
