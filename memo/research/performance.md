# Where a frame's CPU goes (2026-12-04)

Re-measured after the cached-view, layout-node and frame-count work, to find
the current bottleneck. Short version: **chrome and layout are gone from the
profile; a frame is now the editor element, and the minimap is the largest
single part of it (about 40% of a typing frame, 30% of a scroll frame).**
Every view stays inside the frame budget on average; scrolling has the
thinnest margin.

## Setup

- MacBook Pro `Mac17,6`, Apple M5 Max, macOS 27.2.1. Release build of
  `b14db72a`.
- `edctl launch --fresh`, one window, 2560×1410 logical on the external 5K
  display at 100 Hz (10 ms per frame; the built-in display at 120 Hz allows
  8.3 ms).
- Project: a small cargo crate with a 3.1k-line Rust file (a copy of
  `gpui/src/geometry.rs`), ~120 other files for the project panel, a git
  history, rust-analyzer attached (the file has unresolved imports, so
  diagnostics are live), project panel open, minimap on.
- Numbers are `edctl perf-reset` / `perf` around scripted input, one event
  per `edctl` call. Profiles are `sample <pid> 10 1` on the main thread while
  the same script runs.

## Frame cost by view

Draw = build (render, layout, prepaint) + paint + present, per drawn frame.

| Workload | Frames | Draw mean (build + paint + present) | p95 | max |
|---|---|---|---|---|
| Idle 10 s, editor focused | 0 | – | – | – |
| Typing, 120 keys (3 runs) | 784–825, 6.5–6.9 per key | 1.96–2.00 ms (1.47–1.49 + 0.37 + 0.21) | 3.3–3.5 | 5.0–7.7 |
| Editor scroll, 80 steps (2 runs) | 169–273 | 2.75–3.19 ms (1.81–2.05 + 0.69–0.86 + 0.42–0.47) | 6.1–6.4 | 8.4–8.7 |
| Arrow down × 60 | 829, 13.8 per key | 1.92 ms (1.09 + 0.59 + 0.51) | 2.8 | 6.1 |
| Arrow right × 60 | 259, 4.3 per key | 2.31 ms (1.37 + 0.67 + 0.57) | 5.0 | 5.8 |
| Page down × 20 | 331, 16.5 per key | 2.88 ms (2.01 + 0.67 + 0.31) | 5.9 | 8.7 |
| Project panel, arrow down × 60 | 111 | 2.32 ms (1.21 + 0.75 + 0.43) | 3.1 | 3.9 |
| Project panel scroll / hover sweep | 184 / 49 | 2.28 / 2.54 ms | 2.9 / 3.1 | 4.2 / 3.2 |
| Terminal, 500 lines at 100 lines/s | 475 | 1.33 ms (0.62 + 0.54 + 0.33) | 1.6 | 2.0 |
| Terminal, `seq 1 300000` | 136 | 1.04 ms | 1.5 | 1.6 |
| Terminal typing / scrollback scroll | 60 / 177 | 1.33 / 0.89 ms | 1.7 / 1.2 | 1.8 / 2.1 |
| Git history, changed-files list scroll | 239 | 1.36 ms | 2.0 | 3.7 |
| Git history, open 10 commit file diffs | 50 | 3.43 ms | 8.3 | 10.5 |
| Commit split diff scroll | 162 | 3.75 ms (2.53 + 0.89 + 0.52) | 5.5 | 6.8 |
| Project diff ("Uncommitted Changes") scroll | 188 | 3.26 ms (2.12 + 0.83 + 0.37) | 5.1 | 6.0 |

- Idle is free: no frames, 2.6 ms of process CPU in 10 s.
- Typing used 20% of a core (main thread 15%), 36–37 G instructions per
  120 keys. On 2026-11-17 the same workload took 46.7 G and 3.6 s of
  main-thread CPU against 2.2–2.4 s now. The file is a newer copy and the
  runs are weeks apart, so read that as "somewhat cheaper", not a figure.
- The terminal is the cheapest view. Nothing there needs work.
- Scrolling any editor is the most expensive frame, and diffs more than a
  plain file. Maxima of 8.4–8.7 ms fit 100 Hz and miss 120 Hz. Scripted
  scrolling jumps 300 px per step; sustained trackpad scrolling at display
  rate is still unmeasured.
- Opening a commit's file diff has one 15 ms frame (the first one); that is
  a structural change and happens once per open.

## Where a draw goes (sampling profile)

Share of main-thread samples inside `Window::draw`. This includes the draws
the automation server forces after each event, which run the same code. The
minimap is a second `EditorElement` nested in the first, so the split is by
nesting depth.

| | Typing (1119 samples) | Scroll (658) | Arrow down (1230) |
|---|---|---|---|
| Minimap: prepaint | 38% | 22% | 4% |
| Minimap: paint | 4% | 9% | 1% |
| Main editor: prepaint | 14% | 22% | 26% |
| Main editor: paint | 8% | 11% | 21% |
| Replaying cached views (`reuse_paint`) | 6% | 6% | 10% |
| `MacWindow::draw` (Metal encode, present) | 9% | 12% | 15% |
| Scene sort | 3% | 2% | 4% |
| Taffy | 2% | 2% | 3% |
| Workspace, status bar, tab bar, project panel | ~2% | ~2% | ~3% |

Cutting across those rows:

- `layout_lines` → `LineWithInvisibles::from_chunks` (walking the display
  map's chunk iterators and building line fragments): 32% of typing, 21% of
  scroll, 13% of arrow down. In typing 26 of the 32 points are the minimap.
- `memmove`: 14% / 13% / 8%. Mostly moving and cloning `LineWithInvisibles`
  in editor prepaint; the minimap's row cache accounts for a large part
  (`cacheable_clone`, and rehashing a map of whole lines).
- `BoundsTree::insert`: 6% / 6% / 9%, about half from replaying cached views
  and half from painting lines.
- CoreText shaping: 2% of typing; 22% of scroll, all of it lines seen for
  the first time (the first pass shaped 778 lines, later passes none).

Compared with 2026-11-17: Taffy was 25% and is 2%; status bar, tab bar and
project panel were 26% together and are about 2%. The work on cached views
and retained layout nodes did what it was meant to.

## Reading

1. **The minimap is the bottleneck.** Its font is 2 px, so it lays out
   several hundred rows where the editor lays out 56 (estimated from the
   font size and window height, not counted). Its row cache
   (`MinimapRowCache`) is dropped whenever `same_chunks_as` fails, and an
   edit, a reparse, new semantic tokens or new diagnostics each fail it. So
   one keystroke runs all minimap rows through the full chunk pipeline more
   than once. When scrolling, the cache holds but every cached row is cloned
   into the frame.
   With the minimap off, scroll cost 13.2–13.5 M instructions per frame
   against 20.1–21.0 M with it (−35%), which matches the profile. Those two
   runs were taken while the window was covered, so their times are not
   usable; a clean timing A/B is still to do.
2. **The main editor lays out every visible line on every frame**, including
   animation frames where nothing but the cursor moved. Shaping is cached;
   building the lines from chunks is not.
3. **Cursor movement draws many frames.** Arrow down drew 13.8 frames per
   key, page down 16.5 (cursor trail and smooth scroll, as designed). Each
   re-runs the editor element at about 1.9 ms.
4. **Replay is not free.** A cached view's primitives are inserted into the
   bounds tree again every frame, 6–10% of a frame.
5. **Present costs more than encode.** Inside `MacWindow::draw`,
   `waitUntilScheduled` is 4–5% of a frame and the Core Animation
   transaction commit about 4%.

## Row cache and minimap refresh (2026-12-04, same day)

Three changes, from candidates 1 and 2 below:

- One row cache per editor (`LineCache`), used by the editor and the minimap
  alike. A row's laid-out content is shared by reference, so nothing is
  cloned into a frame, and a frame lays out only rows that scrolled into
  view (`spec/editor.md`).
- Line layout no longer copies the whole text style for every syntax chunk
  (`highlighted_run`).
- The minimap draws changed text at most every 250 ms instead of on every
  snapshot change.

A/B against a build of the commit before, same project state, same script,
one run each (two for scroll). The screen was locked for these runs, so
nothing was presented and macOS throttled the window: times are 1.5–2×
the ones in the table above and only the ratios mean anything. Instruction
counts don't depend on that.

| Workload | Instructions per frame | Build per frame | Draw per frame |
|---|---|---|---|
| Typing, 120 keys | 42.9 M → 33.7 M (−21%) | 2.72 → 1.47 ms (−46%) | 3.76 → 2.47 ms (−34%) |
| Scroll, lines seen for the first time | 19.8 M → 16.0 M (−19%) | 3.09 → 2.21 ms (−29%) | 4.52 → 3.69 ms (−18%) |
| Scroll, lines seen before | 14.6 M → 11.2 M (−23%) | 2.16 → 1.41 ms (−35%) | 3.51 → 2.82 ms (−20%) |
| Arrow down × 60 | 11.7 M → 9.3 M (−21%) | 1.86 → 1.31 ms (−29%) | 3.15 → 2.64 ms (−16%) |
| Page down × 20 | 24.8 M → 22.0 M (−11%) | 4.38 → 3.52 ms (−20%) | 5.63 → 4.84 ms (−14%) |
| Project diff scroll | 25.2 M → 22.7 M (−10%) | 3.08 → 2.58 ms (−16%) | 4.53 → 4.07 ms (−10%) |

- Typing as a whole: 37.2 G → 31.7 G instructions (−15%), draw total 3.26 s
  → 2.32 s (−29%). It draws more frames now (866 → 940): each minimap
  refresh is a frame of its own. Without the refresh interval the first two
  changes alone gave typing −5% instructions and −20% build: the cache
  cannot help when every row is dropped, which is what an edit does.
- Paint is unchanged everywhere: rows are still painted one by one each
  frame.
- Cached rows were checked against freshly laid-out ones in the running app
  with a temporary hook (typing, undo, scrolling, selections, folds, expanded
  diff hunks, search, the project diff, a commit diff): 240k rows over two
  passes, no difference. The hook is not in the tree.
- Not measured: a visible window at display rate, so the frame-time table
  above is still the last trustworthy set of absolute numbers.

## Row paint replay (2026-12-04, same day)

The paint half of "scroll as translation": a row's painted primitives are
kept with its cached row and added again at the row's new position
(`Window::record_paint` / `replay_paint`, `paint_lines_recorded`).

Before the change paint was 20% of a scroll draw: 42% of it the minimap's
blocks, 37% the editor's glyphs, and about a third of both was already
`Scene::insert_primitive` and the bounds tree, which a replay still pays.

Interleaved A/B on a visible window (168–205 presented frames per scroll
pass), previous build → this one, per frame:

| Workload | Instructions | Paint | Build | Draw mean |
|---|---|---|---|---|
| Scroll, lines seen before (6 passes each) | 13.9–15.0 M → 12.0–12.6 M (−14%) | 0.68 → 0.58 ms (−16%) | 1.07 → 1.17 ms | 1.96 → 1.98 ms |
| Arrow down × 60 (4 runs each) | 9.3 M → 8.4 M (−10%) | 0.59 → 0.52 ms (−12%) | 0.78 → 0.82 ms | 1.60 → 1.58 ms |
| Page down × 20 (1 run) | 17.4 M → 15.1 M (−13%) | 0.74 → 0.56 ms | 1.34 → 1.44 ms | 2.29 → 2.23 ms |
| Project diff scroll (1 run) | 15.9 M → 14.5 M (−9%) | 0.75 → 0.63 ms | 1.47 → 1.54 ms | 2.46 → 2.41 ms |
| Typing, 120 keys (1 run) | 33.4 M → 33.4 M | 0.32 → 0.32 ms | 0.63 → 0.66 ms | 1.08 → 1.11 ms |

- Instructions and paint time go down 10–16%; draw time does not move
  outside run-to-run noise. Build reads 3–8% higher in every workload. The
  cause is not found; the recordings are an estimated 16 KB per row and are walked
  in every paint, so cache pressure on the next build is a guess.
- In a scroll pass about 85% of the rows painted are moved, the rest are
  rows laid out anew (they had left the cache's margin). In arrow down
  about 5 rows a frame are painted.
- Two things had to be fixed to get there. Clipping is tracked per axis,
  or every line wider than the view (most minimap rows) counted as
  unmovable. And a recording owns its primitives: tied to the previous
  frame's scene it went stale whenever the minimap's cached view skipped a
  frame, which is most frames.
- Replay against painting in the same build (a temporary flag): nine
  screenshots across scrolls by odd amounts, selections, typing, undo and
  the project diff; editor text and minimap identical in all of them.
  Against the previous build screenshots differ at odd scroll offsets, as
  intended: rows now start on a whole device pixel.

Why it is only this much: a replayed primitive is still cloned, clipped,
given a draw order and pushed into the scene twice (`paint_operations` and
its typed list), then sorted. Replay saves computing it (atlas lookup,
block spans), not adding it. Taking the rest needs the scene to hold a row
as one retained batch that the renderer draws at an offset, which is the
retained design in `zgui.md`, not an increment on this one.

## Candidates, largest first

1 and 2 are done as far as the sections above say; the rest is not started.
Each needs its own before/after.

1. **Minimap row invalidation.** Keep rows across snapshot changes and lay
   out only rows an edit or highlight change touched, or refresh the minimap
   behind a short debounce while typing. Share cached rows (`Rc`) instead of
   cloning them into each frame. Upper bound from the profile: ~40% of a
   typing frame, ~30% of a scroll frame. Trade-off for the debounce: the
   minimap trails the text by a few frames.
2. **Row cache for the main editor**, on the same key the minimap uses: an
   unchanged snapshot reuses all rows (cursor and scroll animation frames),
   a scroll lays out only the rows that came into view. Upper bound 6–13%
   of a frame. This is the first step of "scroll as translation" in
   `zgui.md`.
3. **Cursor animation without re-laying out the editor.** Paint the cursor
   trail as an overlay over the editor's recorded paint, so an animation
   frame replays instead of rebuilding. Larger change; follows from 2.
4. **Shape ahead of the viewport** when idle, so first-visit lines are not
   shaped inside a scroll frame. Targets the scroll p95 and max, not the
   mean.
5. **Cheaper replay**: keep a cached view's draw order instead of inserting
   every primitive into the bounds tree again. `gpui-fast` may have done
   this; not read. Row paint replay above pays the same cost, so this
   is where its remaining gain is: a recorded batch the scene keeps whole
   (one order, one clip test, one offset).
   Done 2026-12-19 for recordings (`spec/gpui/rendering.md`): a replay is one
   batch in the draw order and its primitives are copied in by kind. Before
   it, replaying rows was 8% of `Window::draw` in a scroll frame, replaying
   cached views 3%, the scene sort 4%. A/B, scroll over lines seen before,
   1400×800, screen locked (2 passes each): 8.19 M → 8.04 M instructions per
   frame (−2%), paint 0.63 → 0.58 ms (−9%), draw 2.12 → 2.04 ms (−4%).
   Screenshots at eight scroll positions are identical. Each primitive is
   still clipped and copied per frame and the scene sorted; the rest of the
   gain needs batches the renderer draws at an offset (`zgui.md`).
6. **`waitUntilScheduled`**: check whether the surface hand-off needs the
   blocking wait (`spec/platform.md`).

Not worth doing: more chrome caching, Taffy, terminal rendering, GPU-side
work.

## Caveats

- One machine, one session, scripted input at 5–15 events/s. Other apps were
  running.
- Power was not measured (needs `sudo powermetrics`). The 2026-11-17 reading
  stands: GPU power was small next to CPU-side frame building.
- Profile shares are from 650–1230 samples per workload and overlap where
  noted. Symbol nesting was used to tell the minimap from the main editor;
  inlined code is attributed to its caller.
- The file under test has unresolved imports, so each keystroke also brings
  diagnostics updates. A clean project would draw fewer frames per key.
- Automation was on (`ED_CONTROL`), which records painted elements and
  forces a draw after each event.

## History

Earlier findings, now fixed or recorded elsewhere:

- 2026-11-17: nested cached views never hit because a re-rendering cached
  view forced everything inside it to re-render; the status bar and tab bar
  were uncached. Fixed (`spec/gpui/rendering.md`).
- 2026-11-17: `Editor::refresh_runnables` ran a tree-sitter query over the
  whole buffer after every edit, 84% of background CPU while typing. Fixed:
  one source per language, visible rows only (`spec/tasks.md`). Process CPU
  for the typing workload went from 15.4 s to 7.5 s.
- 2026-11-17: 12.5 frames per keystroke, most from results landing on their
  own frames and from notifies with nothing changed. Notifying only on
  change and snapping the cursor on same-row single-character moves brought
  it to 6.8, where it still is.
- Layout nodes are kept between frames and clean trees skipped
  (`spec/gpui/rendering.md`); Taffy went from 25% of a frame to 2%.
- Window memory and presentation: `metal_rendering.md`. Terminal shaping:
  `terminal_rendering.md`.
