# Upstream sync

## Decision

The fork is a squashed snapshot of Zed (upstream `7dc397b61b`, v1.25.0) with
no shared git history, and it diverges further every pass. Upstream is a
source of ideas and fixes, not something to stay in sync with.

- Changes are ported by reading the upstream change and re-applying its
  intent against the fork's code. No merges, rebases, cherry-picks or
  `git apply`. Vendored crates are owned code too and are never re-synced.
- Reviews go by subsystem, not by commit: decide whether the subsystem a
  change touches still exists in the fork and is worth taking from, and skip
  everything else without recording it. There's no per-commit ledger of
  declined changes.
- Take correctness and performance fixes in subsystems the fork keeps. Take
  features only when they're asked for. Take refactors that make the fork's
  code simpler, more efficient or easier to read, adapted to the fork's
  version of that code. Skip renames, version bumps, refactors that only
  move code around or prepare for upstream's next feature, and churn that
  only makes sense for upstream's direction.
- If the fork already solves a problem another way, port only the
  user-visible behaviour, not upstream's structure.
- Often only the idea is worth taking. Treat an upstream change as a pointer:
  if the idea is good, implement it the fork's way across the fork's code,
  which may reach well beyond upstream's diff (e.g. #67612's "don't take a
  second snapshot" became a sweep of the whole editor crate). Such a commit
  is the fork's own: its own subject, with "Idea from upstream #12345" in the
  body and no cherry-pick trailer.
- A noisy diff is fine. Reformatting, lint fixes and cleanups in passing are
  welcome. Warning cleanup must preserve runtime behaviour (truncation,
  overflow, branch order, rendering) and must not add clamping, panics or
  fallback values.
- The app version stays at the snapshot's version unless it's deliberately
  bumped.

## Sources

There are two upstreams, each reviewed in its own pass with its own marker in
Status:

- `upstream` (`zed-industries/zed`): the editor, and gpui up to the move.
- `gpui` (`zed-industries/gpui`): gpui and the crates that moved with it
  (`gpui_macros`, `refineable`, `sum_tree`, the platform crates), since Zed
  #68052. Zed now takes them by git revision, so gpui changes no longer show
  in Zed's log; a pin bump there is a version bump and is skipped.

The fork's gpui stays its own diverged copy and is never replaced by the
repository's crates. gpui changes are ported under the same rules as the rest.

- The gpui repository's history is a rewrite of Zed's: the same changes
  under different hashes, with Zed's PR numbers in the subjects. Its first
  own commit follows `72729192ef` (`gpui/import/gpui`).
- Its own PR numbers restart from 1 and collide with old Zed numbers. A port
  from it writes `(gpui#286)` in the subject and "Idea from gpui #286" in
  the body. A bare `#12345` always means Zed.
- Crate names differ: the fork's `gpui_macos` is upstream's
  `gpui_platform_macos` with `gpui_platform_apple`. Upstream's
  `gpui_scheduler`, `gpui_util`, `gpui_shared_string`, `http_client` and
  the other platform and renderer crates have no fork counterpart.
- Skip packaging there too: crates.io metadata and renames, release notes,
  docs, website, CI and agent skills.

## Subsystems

Skip upstream changes that only touch areas the fork removed. The current
crate list (`ls crates`) is the source of truth. The major removals:

- Agent/ACP, language models, collab, livekit, organization accounts,
  extensions and Wasm/managed Node.
- Windows, Linux, iOS, web, wgpu and OpenHarmony platforms.
- Debugger, vim/helix, sidebar, multi-workspace windows and project groups,
  git hosting providers, docs site, CI, crates.io client tooling.

Directions the fork deliberately doesn't follow, even in kept crates:

- Context menu submenus: no further submenu features (embedded views,
  persistent refresh, side placement, custom triggers, keyboard handling) or
  UI built on them. Nested menus are cumbersome; prefer flat menus or pickers.
  Only the language server button still nests (one submenu per server); a
  submenu holds its parent menu weakly, since the parent holds the open submenu.
- `gpui_macos` objc2 migration, `PathStyle`/`join_path` path refactors,
  Low Power Mode frame-pacing variants, thermal-state frame capping and
  Display P3.
- Large git panel modes and settings surfaces (branch-compare mode, date
  format settings) unless they're specifically asked for.
- Preludes and cross-crate re-exports (`gpui::prelude`, `ui::prelude`,
  `language::Point`, `project::Fs`, ...): an item is named in the crate that
  defines it, and a module re-exports only what is inside it
  (`foreign_reexport` lint). Ported code that imports through a facade is
  rewritten to the owning crate. The only exceptions are gpui's derive macros
  (`IntoElement`, `Render`) and `refineable`'s `Refineable` derive, which share
  a name with their trait.

## Porting

1. Each port is its own commit: the upstream subject with the `(#12345)` PR
   number, a short body saying what was adapted or dropped, and a
   `(cherry picked from commit <full hash>)` trailer. Idea-only commits follow
   the rule above instead. Search the fork's log by PR number to see if
   something was already ported or reused.
2. Drop changes to deleted files, removed-platform code, tests and
   test-support helpers. Add unit tests for the fork's changed functions.
   A commit that mostly touches removed crates is still checked file by
   file for the kept ones, and code the fork moved is found by name.
3. `cargo +nightly fmt --all`, and keep `cargo clippy --workspace
   --all-targets` warning-free.
4. Dependency bumps: `cargo update -p <crate> --precise <version>` per crate,
   revert unrelated transitive reselections in `Cargo.lock`, and confirm with
   `cargo check --locked -p ed`.
5. Update `/spec` where a port changes behaviour or sets a lasting rule.

## Status

- Last reviewed Zed commit: `ea378e1a6` (2026-12-19). The next pass
  starts at `git log --reverse ea378e1a6..upstream/main`.
- Last reviewed gpui commit: `0ca31732c` (2026-12-19). The next pass
  starts at `git log --reverse 0ca31732c..gpui/main`.
- Renderer series, partly taken: #66806 and #66807 are ported. Still open:
  #66809 (path rendering without MSAA or an intermediate texture) with
  #66811 (depth buffer to cut overdraw), the main Metal win; they trade
  2–8× stroke tessellation CPU and some ordering risk. #66810 (batching) and
  #66812 (shadow approximation) are optional on top.
- Layout series: #67222 (Taffy nodes kept between frames) is ported, adapted
  (`gpui/rendering.md`, "Layout nodes"). Upstream's follow-up for measured
  nodes (#67223, keyed measure functions) was compared, not ported: the fork
  has its own (`request_retained_measured_layout`, whole-tree skip), which
  already covers text, `list`, `uniform_list`, the scale factor reset and
  `max_lines` in the line cache key. From later changes to
  `crates/gpui/src/taffy.rs` (after `79af38b2`), take fixes to node matching
  and eviction only.
  Upstream's `PathHash` newtype and its window-level tests were not taken.
- Open candidates from earlier passes, worth taking if wanted: #57638
  (`./` and `../` relative paths in the open path prompt), #66103
  (open single files in the same window), #64624
  (UAX #14 line breaking) with its follow-up #66282 (grapheme-safe
  truncation), #61507 (solo diff follows the staged/unstaged section),
  #53089 (git auto fetch), #66284 (no worktree hooks
  in restricted mode), #66423 (drag git panel files to the terminal), #66296
  (mouse-wheel zoom in terminals and diffs), #66450 (hide the edit prediction
  status bar button), git UI polish (#66260, #66187, #66226), #63909, #65474,
  #66144, #66384, #66330/#66137 (JetBrains keymap), #57638 (`./` and `../`
  in the open-files prompt, relative to the active buffer), #67311 with its
  fixes in #67316 (`NativeView`: an `NSView` composited into the scene; only
  the `scroll_to_item` fix from it is ported).
- Sprite atlas: #67659 (atlas memory leaks) is taken in part: dedicated
  textures for large tiles and `drop_image` reaching the window being updated
  (`platform.md`). Not taken: eviction of unpainted frames of large
  animations (it saves one GPU copy of frames already decoded in memory, and
  needs replay tracking and deferred deallocation to be safe), the per-window
  LRU over inactive image tiles, `Weak<RenderImage>` reaping, deferred
  deallocation of packed tiles across in-flight frames and the image viewer's
  asset refcounting. From later atlas changes, take leak
  fixes only.
- `BoundsTree`: only the two insertion fixes from #67446 are taken (enlargement
  cost, splitting full nodes), in the fork's own tree. The paged SoA layout,
  size tiers and subsumption were not.
- Open candidates from the `e0c88ef2` pass: #67202 (Quick Look in the
  project panel), #67752 (hunk controls kept off the cursor line), #67329
  (reopen LSP buffers when a worktree root moves).
- Open candidates from the `0b8d056a5f` pass: the selectable mermaid code
  view from #67816 (only the copied-placeholder fix is ported).
- Ported from that pass's skipped items: #67843 (simpler `SumTree` use in
  `list`), without the uniform-height and readiness parts the fork doesn't
  have. #67865 (`h_full` in content-sized rows, `gpui/rendering.md`):
  upstream only fixed crates the fork removed. In the fork only
  `SplitButton`'s divider was affected (fixed with a new `self_stretch`);
  the git panel's commit editor buttons and the window header's drag strip
  were suspected but measured fine in the app.
- Not taken: #66285 (asynchronous `open_window`). It works around the
  active window being leased during a window update, which breaks cascade
  placement in `default_bounds`. Every fork caller already opens windows
  outside a window update (workspace from a spawned task, About and the
  startup error window at the top level), and async creation would need
  pending-request tracking for singleton windows. #66991 (managed
  resources): an npm/node download-permission system over crates the fork
  removed.
- Not applicable: #67779 (Markdown preview follows its own theme): the fork
  has one theme and no preview theme setting. #67878 (rebuild the view's
  display link on becoming visible): the fork already makes a new link each
  time a window becomes visible. Done in the fork's own code:
  #67732 (project search seed from the focused side of a split diff).
- From the `ce8287d2db` pass: #67876 and #67896 are ported. Not applicable:
  #67877 (list tasks once per refresh) and #67882 (Rust doc test query): the
  fork builds runnable tasks only on click and takes Rust runnables from
  rust-analyzer. Open candidate: #67744 (open terminal output or selection
  in an editor buffer).
- From the `278361180c` pass: #67907, #67908, #61894 and #67975 are ported.
  #67917 (per-window glyph and font caches) is taken in part: the glyph cache
  only, without upstream's atlas invalidation flag, since the fork's atlas
  never removes glyph tiles (`platform.md`). Measured on the fork's lookup
  path it saves about 6 ns a glyph, 40 µs on a 6,000-glyph frame; the locks
  are foreground-only, so there is no contention to remove. The font id and
  metrics caches were not taken. Not taken: #67754 (on-type formatting that strips
  the cursor line's indent): a Roslyn workaround, and the fork has no C#.
  #67920 (Merman themes): the fork has its own `mermaid` compiler. Ported
  though no fork caller reaches them: #67866 (`AnchoredPositionMode::Local`
  returns its position in window coordinates, so anchor switching keeps the
  parent origin) and #60933 (an editor line wider than the content starts at
  the content origin; the fork clamps right alignment too, upstream only
  centered). Open candidate: #67801 (preselected LSP completions).
- From the `1ca4abb38f` pass: #68016 is ported (`Rope::push` returns early
  on empty text instead of copying the right spine of a shared tree). Open
  candidate: the local half of #68008 (image files must be
  regular files under a size cap; in the fork that is `ImageItem::open` and
  `reload` in `image_viewer`, which read the file whole through
  `Fs::load_bytes`; there are no remote images). Not applicable: #68028
  (Tailwind settings panic; the fork has no Tailwind adapter) and #68076
  (`chacha20` is not in the fork's lockfile).
- From the gpui `4ad1a2253d` pass (the first): nothing to take. Everything
  after the import is packaging, renames, docs, CI or Windows. Not taken:
  gpui#286 (macros expand to `::gpui::` paths, for applications that use
  gpui as a library; the fork owns every caller) and gpui#297 (`smol`
  removal; the fork has no `smol`).
- From the `42fb30949a` pass: #68085, #68179, #66511, #68170 and #68178 are
  ported. From #68123 only the commit search part (`--grep=<query>` as one
  argument); the rest of it, #68119 and #68130 guard collab guests and
  `zed://git/commit/` links, which the fork doesn't have.
- From the gpui `084c9de8a` pass: gpui#356, gpui#384, gpui#370, gpui#473,
  gpui#436 and gpui#291 are ported. gpui#403 is ported without tail-following
  (the fork's list has no follow state) and with one change: a reveal past
  unmeasured rows below the scroll top lands the row at the bottom of the
  viewport, not the top, so a picker revealing its selection right after a
  reset keeps the rows above it.
  - Not taken: gpui#482 (remove `BackgroundExecutor::scoped`). It is unsound
    only if the scoped future is polled and then forgotten, which no caller
    does, and owned inputs would add code: the fuzzy matchers borrow their
    candidates and cancel flag from 11 call sites, and the worktree scanner's
    workers borrow the scanner. gpui#304 (emoji test without `regex`: the
    fork uses `regex` elsewhere). gpui#310 (`Scene::replay`): the fork's
    layers insert their bounds up front. gpui#475 (executor API on
    `gpui_scheduler`). gpui#387 and gpui#467 (exhaustive matches, `pub`
    visibility).
  - Not applicable: gpui#333 (the fork's retained nodes hold their bounds),
    gpui#323 (no file drop input), gpui#313, gpui#380 and gpui#468 (no
    `add_fonts` or fallback lists), gpui#364 (nothing opens a maximized
    window), gpui#435 (wavy underlines are 1–2 px at 1x and 2x), gpui#478
    (no caller passes an offset with `ScrollStrategy::Bottom`).
  - Open candidates: `rem_size` in `ViewElementCacheKey` (gpui#345; masked
    while every rem-size change refreshes all windows). From gpui#309, hoisting
    the content mask and glyph dilation out of the per-glyph loop and skipping
    fully clipped lines; measure first. From gpui#305, top-left layer contents
    placement during resize. From gpui#386, per-glyph colour detection for
    fonts that mix colour and monochrome glyphs.
  - Watch its unmerged branch `gpui-text-merge-runs-at-spaces` (fewer shaping
    passes for decorated runs; large, and needs a font-table parser).
- From the `329ef4875` pass: nothing to take. Not applicable: #68189 (fonts
  without `m`: the fork doesn't load such fonts, and its em metrics can't
  fail), #68065 (no worktree trust). #68193 is the Zed side of gpui#482.
- From the gpui `203c02633` pass: gpui#511, gpui#646 and gpui#574 are ported.
  - Not reviewed: gpui#519 (visual rows shared by text layout, painting and
    hit testing). A large rewrite that carries wrapping and truncation fixes;
    it needs its own look.
  - Open candidates, all small: gpui#526 (`ScaledPixels::cmp` orders
    `-0.0` below `0.0`), gpui#538 (`active_window` is `None` while the About
    panel is focused), gpui#639 (cull glyphs by their raster bounds, not the
    font's box; do it with gpui#309).
  - In the fork but unreachable today, cheap to harden: gpui#559 (a cached
    view prepainted but not painted under a hidden ancestor replays a stale
    paint range), gpui#556 (a subscription callback dropped while its
    registry is borrowed), gpui#518 (`.active()` without `.hover()` gets no
    hitbox), gpui#536 (Enter and Tab as menu shortcuts), gpui#587 and
    gpui#497 (menu items without an action, or disabled).
  - Not taken: gpui#588 (`f64` scroll offsets; `f32` only loses deltas past
    about 16.7M px), gpui#571 (SVG resources for app-registered fonts),
    gpui#591 (MIME image formats), gpui#551 (`Window::set_bounds`), gpui#434
    (`items_baseline`), gpui#541 (standalone modifier taps: the fork binds
    none).
  - Not applicable: gpui#300 (file URLs are already written), gpui#477 (no
    `add_fonts`), gpui#606 (every window has a transparent titlebar),
    gpui#594 and gpui#464 (no `InteractiveText`), gpui#592 (no
    `ScrollAnchor`), gpui#560 (no follow state), gpui#563 (no profiler),
    gpui#534 (no window control hit test on macOS), gpui#527 (integer scale
    factors), gpui#513 (upstream's paged `BoundsTree`), gpui#451 and gpui#521
    (already on those versions), gpui#411 (no nested deferred draw sits below
    an overlapping top-level one), gpui#535 (no `img` sets an aspect ratio).
- From the `ea378e1a6` pass: nothing to take. Not applicable: #68294 (a
  tree-sitter crash; the fork has no tree-sitter), #68221 (no
  `open_handle`), #68111 (no relative line numbers), #68309 (commands spawn
  through `std::process::Command`, not a `posix_spawnp` wrapper). Not taken:
  #61196 (a setting to keep focus in the project search query; the fork has
  its own Enter behaviour there).
- From the gpui `0ca31732c` pass: gpui#755, gpui#763, gpui#803 and gpui#689
  (with gpui#620) are ported. gpui#755 leaves `ScrollDelta::coalesce` for the
  editor, whose scroll listener still combines a frame's events that way: it
  ignores a zero result, but a reversal within one frame drops the movement
  before it.
  - Open candidates: gpui#792 (menu shortcuts resolved in the focused view;
    matters only if a menu action is bound differently in another focus
    context). From gpui#778, the inline base style and arena-backed
    refinements; measure first, the listener half needs gpui#648.
  - In the fork but unreachable today, cheap to harden: gpui#737 (a
    zero-duration animation divides by zero), gpui#808 (`Display` truncates
    fractional percentages), gpui#688 (a fully clipped image is still
    uploaded), gpui#717 (`ResizeLeftRight` and `ResizeUpDown` cursors; no
    caller uses them), gpui#761 (menu actions kept across rebuilds; menus
    are set once).
  - Not taken: gpui#648 (cached views as frame records; a rewrite that
    closes gpui#559 by construction, but the fork has six coarse cached
    views and nests them its own way; revisit with many small cached
    views). gpui#812 with #68387 (CSS gradient geometry and stop order; the
    only gradient, the project panel's sticky header shadow, is
    axis-aligned and renders the same; revisit for a diagonal gradient on a
    non-square box). gpui#705 (SVG display size stored in the atlas; a
    sub-pixel difference on non-square icons). gpui#741 (atlas owned by the
    renderer thread), gpui#766 and gpui#767 (bounded text caches; look
    again with wheel zoom, #66296), gpui#798 and gpui#810 (1–3% for large
    rewrites), gpui#590, gpui#770.
  - Not applicable: gpui#687, gpui#690, gpui#692, gpui#704 and gpui#329 (no
    per-window image tile cache, crops or SVG in `img`), gpui#728 and
    gpui#731 (the fork renders into its own surfaces), gpui#733 (no
    `is_maximized`), gpui#756 (no uniform height hint), gpui#739 (tasks are
    not double boxed), gpui#768 (`async_macos::unblock`), gpui#769 (already
    on it), gpui#771 and gpui#804 (`gpui_scheduler`), gpui#638 and gpui#751
    (no accessibility tree), gpui#783 and gpui#784 (no window hover or GPU
    specs), gpui#811 (no percentage padding on a scroll container).
- Watch: #66487 (parallel LSP loads), reverted upstream as #66517. Revisit
  if it lands again.
