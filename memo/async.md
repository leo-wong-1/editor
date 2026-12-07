# Async runtime architecture and optimization

Reviewed 2026-12-07 against `main`. Scope: macOS-native editor, GPUI task execution, asynchronous I/O and synchronization, whether to adopt Tokio, and whether to replace the remaining Smol-family crates.

## Conclusion

Keep GCD + async-task. The editor already has its own macOS-native async runtime architecture; it does not use the full Smol runtime. Tokio would primarily be valuable for its networking ecosystem, instrumentation and mature I/O abstractions, not as an automatic performance upgrade for a desktop editor.

If reducing dependencies, audit async-channel and async-lock first. If improving performance, measure scheduling latency, main-thread dispatch frequency, blocking-work contention and cancellation overhead first. Replacing async-task itself is a low-priority experiment, not a prerequisite for runtime independence.

No alternative implementations have been built or benchmarked for this review. Performance assessments are hypotheses, not measured speedups.

## Current architecture

The full Smol runtime was removed on 2026-11-16 (see [earlier runtime research](research/async_runtime.md)). The current execution pipeline is:

```text
GPUI application
  ForegroundExecutor              BackgroundExecutor
  non-Send futures                Send futures, priority
             \                     /
              async-task (Task / Runnable / Waker)
                        |
                 PlatformDispatcher
                        |
                   AppleDispatcher
                   /      |      \
             main queue  global   delayed dispatch
                         queues
                           |
                        libdispatch

async_macos (independent I/O futures)
  |-- read/write readiness: GCD dispatch sources
  |-- child exit: process dispatch source + waitpid
  |-- files and blocking work: GCD workers
  |-- Unix sockets: nonblocking descriptors
  |-- futures::io and oneshot/AtomicWaker
```

Relevant sources:

- [Workspace dependencies](../Cargo.toml) and [lockfile](../Cargo.lock).
- [GPUI executor](../crates/gpui/src/executor.rs), [dispatcher interface](../crates/gpui/src/platform.rs), [macOS dispatcher](../crates/gpui_macos/src/dispatcher.rs).
- [async_macos](../crates/async_macos/src/async_macos.rs), [GCD primitives](../crates/async_macos/src/gcd.rs), [processes](../crates/async_macos/src/command.rs), [filesystem](../crates/async_macos/src/fs.rs), [networking](../crates/async_macos/src/net.rs).
- [Async specification](../spec/async.md), [platform specification](../spec/platform.md), [watch channel](../crates/watch/src/watch.rs).

GPUI already supports main-thread-only tasks, multithreaded background execution, three background priorities mapped to GCD global queues, cancel-on-drop handles, detachment, scoped background tasks, delayed dispatch and thread-parking block_on. Cancellation is not preemption: an in-progress poll must return before its future can be destroyed. The current specification has no deterministic test scheduler or fake clock; preserve the dispatcher seam and existing test dispatchers.

## Remaining dependencies

Observed in Cargo.lock during the review:

| Crate | Version | Role |
|---|---|---|
| async-task | 4.7.1 (pinned Git revision) | Task allocation, polling, waking, cancellation, completion |
| async-channel | 2.5.0 | Async MPMC channels |
| async-lock | 3.5.0 | Async mutex, RW lock, semaphore |
| event-listener | 5.4.2 | Event notification |
| event-listener-strategy | 0.5.4 | Event waiting strategies |
| parking | 2.2.1 | Thread parking |
| concurrent-queue | 2.5.0 | Concurrent queue |
| futures | 0.3.34 | Combinators, streams, channels, async I/O traits, blocking executor utilities |
| dispatch2 | 0.3.1 | Native GCD bindings |

Direct users:

- async-task: gpui, gpui_macos (2). Workspace pins upstream revision `3aea7f5029bf9c2694842398351d770d87032ddf`. No external crate dependencies in the resolved lock entry.
- async-channel: command_palette, fs, git, git_ui, lsp, outline_panel, project, terminal, worktree (9).
- async-lock: languages, project, worktree (3).
- event-listener, event-listener-strategy, parking: transitive through async-channel/async-lock.
- concurrent-queue: async-channel and polling; polling remains through alacritty_terminal.
- futures: used throughout the application; independent of Smol. Its component crates include futures-core, futures-util, futures-channel, futures-io, futures-executor, futures-task, futures-sink and futures-macro. futures-executor is present and used for block_on in tests, but is not the application's task scheduler.
- dispatch2: native platform integration, not a competing Rust runtime.

The inspected lockfile has no smol, async-executor, async-io, async-process, async-fs, blocking, futures-lite or tokio package entries. A lockfile covers all resolved targets/features and does not prove that every package is linked into the macOS release binary. Use cargo tree for the actual target and feature set when evaluating footprint.

`async-task` is the only external engine used to turn application futures into independently scheduled GPUI tasks, not the only async dependency. It does not own a reactor, worker pool or scheduler queue. GCD owns scheduling.

## Tokio versus the current architecture

| Dimension | Smol (general-purpose stack) | Tokio | Current GCD + async-task |
|---|---|---|---|
| Scheduling | Rust executor | Current-thread or multithread work-stealing | Native GCD queues |
| Main-thread GUI integration | Custom | Custom | Already integrated |
| Task priorities | Custom | No general built-in task priorities | GCD global queue priorities |
| Cooperative scheduling | Explicit yields / library behavior | Cooperative budgets for participating operations | Explicit yields / GCD scheduling |
| File I/O | Blocking pool | Generally blocking pool | GCD workers |
| Network/process I/O | Async reactor abstractions | Mature reactor abstractions | Native dispatch sources, narrow APIs |
| Footprint | Typically small | Feature-dependent | Small Rust runtime layer; measure actual footprint |
| Networking ecosystem | Moderate | Extensive | Limited native implementation |
| Portability | Cross-platform | Cross-platform | macOS only |
| Maintenance | Upstream | Upstream | Custom I/O correctness burden |

Tokio provides local queues, work stealing, scheduling locality, LIFO optimizations and cooperative budgets for participating operations. These may help high-frequency small tasks waking each other, or large numbers of connections. They do not preempt arbitrary synchronous CPU-intensive Rust code.

Potential Tokio benefits:

- Compatibility with reqwest, hyper, tonic and other Tokio-centric networking libraries, especially if future AI streaming, WebSockets, remote development, distributed collaboration or RPC features require them.
- Runtime metrics and instrumentation for diagnosing queue latency and worker behavior.
- Mature process, networking and synchronization implementations with broad production exposure.
- A dedicated multithread runtime can offer more control over worker counts and blocking-work isolation.

Costs:

- Main-thread non-Send future polling/destruction and AppKit integration still require an appropriate executor/bridge.
- Tokio has no equivalent public API for handing every runnable to GCD. A replacement of GPUI task execution would require redesign; retaining GPUI and adding Tokio creates an additional scheduling domain.
- Tokio runtime context and driver lifetime must be handled where Tokio-specific I/O is created/used; some integrations can bridge with runtime handles.
- Existing futures::io-based LSP/process/file interfaces may need compatibility adapters.
- Additional worker threads, code and memory depend on runtime configuration and enabled features; do not assume a fixed overhead.
- Task drop semantics differ: dropping a Tokio JoinHandle detaches, whereas GPUI Task drops cancel. Preserve behavior explicitly.
- Moving filesystem operations to Tokio does not make regular file I/O inherently nonblocking or faster on macOS.

Expected benefit for normal editor operations (unmeasured):

| Workload | Expected improvement from switching to Tokio |
|---|---|
| Typing, cursor movement, rendering | Negligible without a separate scheduling bottleneck |
| Syntax highlighting | Low; primarily CPU work |
| Fuzzy search and project indexing | Low; scheduling, storage, CPU and workload isolation matter more |
| LSP, Git, terminal | Low under ordinary desktop workloads |
| High-concurrency networking | Potentially useful; benchmark against current implementation |

If Tokio becomes necessary, use a small, isolated runtime for the feature that requires it, with an explicit handle, lifecycle and cancellation boundary. Avoid a whole-executor rewrite without a measured bottleneck.

## What async-task actually provides

The current path is already direct:

```text
Future -> async-task Runnable -> AppleDispatcher
       -> raw pointer + C trampoline -> GCD -> Runnable::run()
```

async-task implements task storage, scheduling callbacks, atomically coordinated state and references, RawWaker, wake coalescing, cancellation, output ownership and destruction. It is designed around a single primary task allocation with storage reused for the output. Its implementation is not another thread pool or queue.

Replacing it with a naive Arc<Mutex<...>> and Box<dyn Future> can introduce extra allocations, locking and dynamic dispatch. Dropping one dependency does not automatically reduce binary size, memory or CPU time; equivalent machinery still has to exist.

Possible areas for specialization:

| Optimization | Potential benefit | Difficulty |
|---|---|---|
| Remove unused functionality | Small (unused code may already be eliminated by LTO) | Low |
| Eliminate captured dispatcher state | Small per task/wake | Low-medium |
| Specialize main-thread task state | Small-moderate, workload-dependent | High |
| Batch GCD dispatch submissions | Potentially moderate in bursts | Medium-high |
| Integrate foreground scheduling with frame/event loop | Potentially useful for UI latency | High |
| Custom task allocator / arena | Workload-dependent | High |
| Cancellable native timers | Workload-dependent | Medium |

### Static scheduling callbacks

BackgroundExecutor currently captures an Arc<dyn PlatformDispatcher> and Priority in every scheduled future:

```rust
let dispatcher = Arc::clone(&self.dispatcher);
let (runnable, task) = async_task::spawn(future, move |runnable| {
    dispatcher.dispatch(runnable, priority)
});
runnable.schedule();
```

AppleDispatcher is a stateless unit struct. Experiment with zero-capture static functions for each priority and the main queue, or a statically dispatched platform path with an alternate injected test dispatcher. async-task already has specialized paths for zero-sized scheduling closures. This can avoid some per-task state, Arc reference traffic and dynamic dispatch while retaining async-task. Compare allocation size, generated code and wake latency; keep the abstraction if the gain is immaterial.

### Batch GCD submissions and protect UI latency

Today every newly scheduled runnable becomes a separate GCD submission. For bursts of foreground work, investigate:

```text
Current: task A -> GCD; task B -> GCD; task C -> GCD
Batch:   task A/B/C -> ready queue -> one GCD drain callback
```

Use a thread-safe ready queue and an atomic drain-scheduled flag. Only one drain should be outstanding. Drain in a bounded time/task budget, then re-enqueue if work remains. Handle enqueue-vs-drain-exit races (no stranded work), FIFO behavior, cancellation and cross-thread wake-ups. Return to AppKit rather than draining endlessly; preserve input and frame responsiveness. A queue adds its own synchronization overhead, and GCD already performs scheduling internally, so this is an experiment rather than a guaranteed improvement. Start with foreground work, not every priority/domain at once.

### Foreground specialization and allocation

Non-Send foreground futures are always polled and destroyed on the main thread. A local task arena might let some bookkeeping use non-atomic state, reduce allocations, or improve locality. However Waker is Send + Sync and may be invoked by GCD workers, LSP or I/O events. A separate thread-safe wake token (potentially generation-tagged) still needs safe lifetime management. Avoid use-after-free, ABA from recycled slots and off-main-thread future or output destruction. Retain the checked source-location diagnostics in the current executor.

A custom allocator is only justified if profiling shows task allocation traffic is substantial. Measure under actual typing, scrolling, search and indexing workloads.

### Cancellable timers

GPUI's timer is a task scheduled once via dispatch_after. Delayed dispatch cannot simply be unscheduled when a Task is dropped; queued callbacks may retain bookkeeping until the deadline. Audit long-lived and frequently replaced debounce timers. A GCD timer dispatch source, reusable debounce primitive, or a timer coordinator could improve cancellation and reduce retained work. Measure live delayed callbacks, retained memory and wakeups. Preserve zero-duration ready behavior and avoid introducing an always-running timer thread.

## Synchronization dependency reduction

### async-lock

Three identified uses:

| Location | Primitive |
|---|---|
| languages/src/typescript.rs | RwLock |
| worktree/src/worktree.rs | Mutex for BackgroundScannerState |
| project/src/git_store.rs | Semaphore |

Audit actual guard lifetimes, contention and semantics. Prefer short synchronous parking_lot critical sections when no guard crosses await and blocking is acceptable. For longer operations, consider single-owner state, snapshot/commit, message passing, or bounded worker concurrency instead of shared async locks. Do not replace async locks with blocking locks held across await; that can block GCD workers or deadlock the main thread. Preserve semaphore permit/cancellation semantics and any fairness requirements.

If true async synchronization remains necessary, keeping async-lock is safer than casually reimplementing its waiters.

### async-channel

Follow the existing [async specification](../spec/async.md):

| Communication shape | Preferred primitive |
|---|---|
| One result | futures::channel::oneshot |
| Completion barrier | oneshot sender dropped without sending |
| Bounded queue with one consumer | futures::channel::mpsc |
| Competing consumers | async_channel |
| Latest value, updates coalesce | local watch crate |

Audit the nine direct users for receiver cloning, multiple consumers, capacity/backpressure, closure, try_send and Stream behavior. Single-consumer candidates include LSP outbound pipelines, filesystem event delivery, and UI updates, but verify each before changing it. Some are unbounded or use capacity-one notifications; preserve semantics rather than blindly switching to bounded MPSC. Also inspect search worker queues and Git request pipelines, which may genuinely require competing receivers.

The local watch implementation is already purpose-built for latest-value notifications; it is not a substitute for queues where every event matters.

Removing both async-channel and async-lock could remove event-listener, event-listener-strategy and parking. concurrent-queue would still be present via polling/alacritty_terminal. Recheck cargo tree -i for each dependency and target, rather than assuming a fixed crate-count or binary-size reduction.

A home-grown MPMC queue or async lock is not automatically faster. Correct cancellation, wake-up registration, queue closure, fairness, bounded backpressure and waiter lifetime are subtle. Prefer eliminating the requirement or specializing a narrowly defined primitive over writing generic replacements.

### futures

futures is not part of Smol. Keep its useful traits and combinators unless a measured reason exists to simplify feature selection. Standard Future, Context, Poll and Waker are sufficient building blocks for narrow primitives, but the editor also uses Streams, async I/O extension traits, oneshot, MPSC and combinators. Audit enabled features and whether futures-executor is necessary outside tests, without sacrificing interoperability or complicating tests.

## I/O and workload isolation

The default GCD global queue is currently shared by medium-priority GPUI futures, async_macos::unblock work and dispatch-source handlers. The filesystem wrapper offloads std::fs operations onto GCD workers; there is no dedicated Rust blocking pool.

Potential improvement: separate latency-sensitive LSP/terminal/readiness work, CPU-intensive indexing/search/parsing, and potentially blocking filesystem/subprocess work. Experiment with appropriate GCD priorities/QoS, bounded concurrency or separate queues as warranted. Queue labels or separate queues alone do not guarantee separate worker pools or CPU isolation. GCD can compensate for blocked workers, but unbounded blocking work can increase thread count and contention. Avoid starving low-priority work and preserve user-visible deadlines.

### Correctness hardening in async_macos

Code-review observations, not reproduced failures:

- ProcessExit::on_exit in gcd.rs retries waitpid on EINTR but does not explicitly handle other waitpid failures before constructing ExitStatus from raw status. Distinguish successful reaping from failures and expose an appropriate error.
- Command::spawn in command.rs installs ProcessExit::watch after fallible nonblocking pipe setup. If a pipe conversion fails after successful spawn, the child may not reach its normal reaping path. Establish ownership/reaping immediately after spawn or use an error cleanup guard.
- Audit dispatch source suspend/resume/cancel ordering, descriptor lifetime, stale wakers, process registration races, PID reuse and cancellation of child-related operations.
- Test spawn/exit races, rapid cancellation, error paths, long-running children, EOF/partial I/O and heavy concurrent filesystem workloads.

A mature general-purpose runtime's correctness track record is a real benefit. The native implementation should earn its simplicity with targeted tests, especially around unsafe FFI.

## If implementing a replacement for async-task

The challenging part is concurrent task lifecycle, not scheduling (GCD already does scheduling).

A conceptual state machine is created -> scheduled -> running -> pending (wake -> scheduled) or completed; cancellation transitions safely to cleanup, and destruction only occurs once ownership and outstanding references permit it.

Required invariants:

- No simultaneous polls of the same future, no lost wake while polling, coalesce redundant wakes without losing required progress.
- Cancel-on-drop, detach, is_ready and awaiting results preserve GPUI semantics; running code is not preempted.
- Correct waker clone/wake/wake_by_ref/drop ownership even after task completion.
- Exactly-once future and output destruction, with correct thread affinity for non-Send values.
- Safe state transitions when wake, cancel, completion and last-reference release race.
- Pinning, memory ordering, panic/unwind behavior where applicable, and FFI raw pointer round-tripping remain sound.
- Scoped tasks must destroy borrowed futures before returning or unwinding; preserve the existing blocking scope cleanup guarantee.

If experimenting, first hide the external task type behind a small internal Task/Runnable interface and retain the proven implementation as a baseline. A minimal Send-only prototype is easier than replacing the full GPUI path. Compare against async-task before implementing local tasks and scoped lifetimes.

Use Loom for a model of concurrent state transitions, Miri for pure-Rust unsafe/pinning/lifetime tests, and native macOS stress tests for GCD and FFI integration (Miri cannot validate libdispatch itself). Include wake-during-poll, wake/cancel races, last-waker drop, detach, panic paths, local destruction affinity and scoped borrowed future tests.

Vendoring upstream async-task is an optional intermediate approach for source control or specialization. Keep upstream attribution/licenses, history or revision, and tests; document deviations and track upstream fixes. Vendoring alone does not improve efficiency. The workspace already pins an upstream revision, so source/version control is largely achieved today.

Upstream references: [async-task](https://github.com/smol-rs/async-task), [Tokio runtime](https://docs.rs/tokio/latest/tokio/runtime/), [Tokio cooperative scheduling](https://docs.rs/tokio/latest/tokio/task/coop/).

## Benchmark plan

Use release builds with the same features, same compiler and same Mac; compare baseline and one change at a time. Record repeat runs and distributions, especially p95/p99, not just averages.

| Metric | Importance |
|---|---|
| UI frame and input latency under indexing | Very high |
| Wake-to-poll latency, especially p99 | Very high |
| LSP/terminal latency under search and filesystem load | Very high |
| Idle RSS, thread count, energy use | High |
| Allocation rate / bytes per task | High for executor experiments |
| GCD submissions, queue depth, drain duration | High for batching experiments |
| Cancelled timer retention / wakeups | High for timer experiments |
| Throughput of task spawn/wake/cancel microbenchmarks | Diagnostic, not the primary goal |
| Clean/incremental build time, linked binary size | Useful for dependency minimization |

Use Instruments (Time Profiler, Allocations, System Trace, Energy tools where available), task counters and application frame timing. Include realistic large-project opening, search, rapid typing, LSP traffic, Git refresh, terminal output, and idle behavior. Compare cargo tree and release artifacts to quantify dependency removal. Reject changes that harm tail latency, fairness, cancellation correctness or maintainability even if a microbenchmark improves.

## Prioritized next steps

- [ ] Baseline editor frame/input latency, wake-to-poll, dispatch counts, idle memory/threads and allocation traffic.
- [ ] Harden process reaping and failure handling; expand GCD readiness/cancellation stress tests.
- [ ] Evaluate static zero-capture schedule callbacks while preserving test injection.
- [ ] Investigate workload isolation and bounded blocking/CPU concurrency.
- [ ] Prototype a budgeted foreground dispatch batch only if dispatch churn appears in profiles.
- [ ] Audit async-channel call sites; replace genuine single-consumer cases with appropriate futures channels or coalescing notifications.
- [ ] Audit async-lock guard lifetimes and eliminate unnecessary shared asynchronous locking.
- [ ] Measure and improve cancelled timer retention if relevant.
- [ ] Optionally vendor async-task for controlled specialization, with upstream tests and license.
- [ ] Consider a bespoke task lifecycle only if profiling demonstrates a material bottleneck that the existing engine cannot address.
- [ ] Introduce Tokio selectively if a future networking/AI feature actually needs its ecosystem.

The goal is a responsive and efficient macOS editor, not eliminating a dependency name for its own sake. Keep GCD as the scheduling foundation and optimize the layers that demonstrably affect user experience.
