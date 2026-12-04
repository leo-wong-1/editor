# zgui: is a retained GUI design worth moving to? (2026-12-04)

Question: zgui (https://github.com/zortax/zgui) is a fully retained Rust GUI
framework whose README argues GPUI's update model is coarse. For this editor
(code view, terminal, diff, git, file tree), is a retained design a good
direction, and should a future GPUI rework follow zgui?

Answer: **no move. The part of a frame a retained framework would remove is
the part this fork has already mostly removed with cached views, and the part
that is left is editor code that zgui's own editor writes the same way.** A
few of its ideas are worth borrowing inside GPUI; they are listed at the end.

Read at commit `b985e192` (2026-11-29), plus `zortax/zgui-editor` and
`zortax/zgui-terminal`. Nothing was built or run; every zgui number below is
from its own `docs/performance.md` (headless, their machine), so none of them
is comparable with ours.

## What zgui is

A browser engine pipeline with a Leptos front end:

```text
signals (reactive_graph)  component functions run once; a signal write
        │                 wakes only the closures that read it
retained document         node tree, mutated in place
        │
Stylo cascade             real CSS; only nodes that owe a restyle are visited
        │
cephal layout + Parley    own incremental layout; dirty regions are patched
        │
paint recordings          one per fragment; unchanged ones are replayed
        │
wgpu renderer + Vello     composes into a kept target; only damage
                          rectangles are redrawn and presented
```

- Every stage keeps its output and is handed a set of obligations (restyle,
  relayout, repaint), so no stage walks the whole tree. Their gates are
  counts, not times: a hover may emit at most 200 primitives, a scroll
  translation may relayout 0 nodes.
- Scrolling moves a retained content space and draws only the band that came
  into view (their figure: 23 µs per translation frame, 243 µs when a
  virtualised row is recycled).
- Custom content goes through `CustomElement` (`layout` + `paint` with a
  `ScenePainter`). Its output is recorded and replayed until the owner calls
  `repaint()` on its handle.
- Size: about 447k lines of Rust under `crates/` without tests (157k more in
  tests), over 60 crates, 611 packages in `Cargo.lock`. Our `gpui` + `gpui_macos`
  are about 46k lines. macOS goes through winit and wgpu, not a native
  backend. Version 0.1, marked experimental.

## What the README says about GPUI, and how much applies here

It states up front that the comparison is about architecture and is not a
benchmark (the author's separate benchmark is covered below). The claim is that
GPUI's unit of update is the notified view: its whole element subtree is
rebuilt, flex relations can widen that, and cache boundaries are placed by
hand.

That is accurate for upstream. For this fork:

| zgui's point | State here |
|---|---|
| A dirty view re-renders everything inside it | Fixed: nested cached views are reused (`spec/gpui/rendering.md`) |
| Layout is rebuilt for the tree | Taffy nodes are kept; a clean tree is skipped whole |
| Text is reshaped | Line layout cache + 4096-line LRU |
| Chrome re-renders with the editor | Status bar, tab bar, panels, panes are cached views |
| Animations re-render views | Spinners are scene sprites; cursor and scroll animations still re-render the editor |
| Boundaries are manual | Still true. It is a handful of call sites in `workspace`, not a recurring cost |
| The whole scene is encoded and the whole window drawn every frame | Still true |

So two real gaps remain: a dirty view is rebuilt whole (no finer unit than a
view), and there is no damage tracking on the GPU side.

## The editor and terminal case

This is the deciding part, and zgui's own crates answer it.

- **zgui-editor is one `CustomElement`.** Its doc comment: "One element …
  painting only the visible lines", and every state change is followed by a
  `repaint()`. `EditorShared::paint` walks the visible lines and emits
  backgrounds, selections, glyph runs and carets, with a per-line cache
  stamped by buffer revision, highlight version and theme version. That is
  the same shape as our `EditorElement` with the line layout cache. On a
  keystroke or a scroll the framework's retention does not reach inside the
  text area; the element repaints all visible lines.
- **zgui-terminal is one retained element per row.** A cursor move repaints
  two rows; a full-screen program repaints what it rewrote. This is the one
  place where retention reaches content. Our terminal rebuilds the grid's
  runs each frame, but `terminal_rendering.md` measured the shaping side at
  0.5 ms per frame at most while output streams, with cached lines.
- **File tree, git panel, diff list** are virtual lists in both designs.
  With retention a hover or selection change restyles one row instead of
  rebuilding the visible rows. Our lists rebuild 30–60 rows, inside a cached
  view that is only dirty when the panel itself changed.

So for the content that dominates this app, a retained framework gives:
chrome that is not touched (already the case here through cached views) and
GPU work limited to damage. It does not remove display-map, highlight,
wrap, shaping or per-line paint work; that belongs to the editor in either
design, and `performance.md` already found that the larger costs were there
or outside rendering entirely (the runnables query, 12.5 frames per
keystroke from uncoalesced notifies).

## How much is there to gain

From `performance.md` (M5 Max, 5K window, release):

- A drawn frame costs about 1.8 ms build + 0.4 ms paint + 0.1–0.2 ms
  present, against a 10 ms interval at 100 Hz. Idle draws nothing.
- GPU power while typing was about +240 mW over idle; scrolling was within
  noise. Damage-limited drawing can only save part of that.
- Before the cached-view work the text area was ~16% of a typing frame and
  chrome about half. That half is what a retained design removes, and most
  of it is gone already.

What a retained design could still remove, at best: the remaining chrome on
the dirty path (`Workspace::render`, pane and dock containers), full scene
encode, and the full-window GPU pass. Roughly a few tenths of a millisecond
per frame; not measured. No user-visible difference, a small energy one.

The one workload where the designs really differ is **scrolling**: zgui
translates retained content and builds only the exposed rows, while every
scroll frame here rebuilds the editor element (2.74 ms build + 0.69 ms paint
in the last measurement). But zgui-editor does not use that path either: it
is a custom element that repaints its visible lines on scroll.

## The author's benchmark

https://blog.zortax.de/posts/benchmarking-gui-frameworks (2026-12-01). Read
the post only; the apps in `zortax/gui-bench` were not inspected.

- One dashboard app (sidebar, top bar, metric cards, a table of small styled
  boxes and short text) written nine times by the zgui author. Linux,
  i9-13900K, RTX 3080 Ti, 1280×800 at 1x, 144 Hz, under a headless Wayland
  compositor with real input events.
- Metric: time from the input event to the GPU finishing the frame that
  reacts to it (p95), and missed refreshes while scrolling. The table is
  grown from hundreds to 33k elements to find where each framework leaves
  the frame budget. No CPU-per-frame or power numbers.
- GPUI is tested three ways: plain (through gpui-component), with the
  sidebar, top bar, cards and table as cached views, and `gpui-fast`
  (Longbridge's fork that keeps more between frames). The GPUI revision is
  not given, and none of them is this fork.

What it shows:

| Probe | GPUI | GPUI cached | gpui-fast | zgui |
|---|---|---|---|---|
| Hover a table row, 3.5k elements | 11.7 ms | – | 6.4 ms | 0.8 ms |
| Hover a table row, 33k elements | 118.9 ms | 118.9 ms | 55.5 ms | 1.7 ms |
| Hover a sidebar item, 33k elements | 118.9 ms | 6.0 ms | 4.9 ms | – |
| Hover cost per 1k elements | 3.57 ms | – | 1.64 ms | 0.03 ms |
| Sort, 33k | 122 ms | – | – | 16 ms |
| Resize, 3k rows | 206 ms | – | – | 43 ms |
| Page switch, 3.5k (there / back) | 11 / 12 ms | – | – | 24 / 26 ms |
| Search, 33k (hide all / restore all) | 8 / 143 ms | – | – | 36 / 239 ms |
| 1M-row virtual list, hover | all frameworks 0.7–2.8 ms, no missed scroll frames | | | |

Reading it for this editor:

- **It measures GPUI's known weak spot and confirms it.** A change inside a
  view costs in proportion to the elements in that view, about 3.6 ms per
  1k on their machine. The test makes that view arbitrarily large by not
  virtualising the table. zgui's cost stays flat, which is what its design
  promises.
- **Our views never get that large.** Every long thing here (editor lines,
  project panel, git list, pickers, terminal rows) is bounded by the
  viewport. The post's own virtual-list row shows all frameworks level once
  that is true. Extrapolating their slope to a window of a few hundred
  elements gives 1–2 ms, the same order as the 1.8 ms we measured.
- **Cached views do what we rely on them for.** Hovering the sidebar went
  from 118.9 to 6.0 ms once the table was a separate cached view. The fork's
  nested reuse goes further than what was tested.
- **Structural changes favour GPUI.** Switching a page and hiding or
  restoring thousands of rows were about twice as fast in GPUI as in zgui:
  building and tearing down retained nodes, styles and boxes costs more
  than building throwaway elements. Opening a file, switching tabs and
  opening a picker are that kind of change.
- **Nothing in it is an editor, a code view or a terminal.** The post says
  Zed's editor is a custom element that bypasses the measured path, and
  does not benchmark it.
- The stock GPUI scroll result (half the refreshes missed at 144 Hz with a
  300-row table) is for a non-virtual list inside one view. Our editor
  scroll frame is about 3.4 ms on the M5 Max, inside the budget; sustained
  trackpad scrolling at display rate is still unmeasured here
  (`performance.md` caveats).
- Author-stated limits: one machine, one GPU vendor, one app shape, written
  and run by the author of one contender, 0.5–1 ms noise.

So the benchmark supports the README's claim and does not change the answer:
it is a statement about wide views, and the remedy inside GPUI is the one
already taken (virtualise, and cut views so a change dirties a small one).
`gpui-fast` gets about half of GPUI's per-element cost back without leaving
the GPUI model; it is a closer reference than zgui if view rebuild cost ever
shows up, and has not been read.

## Cost of moving

- **Programming model.** Signals and owners replace `Entity`, `Context`,
  `cx.notify()` and `Render`. Every UI crate here is written against the
  latter; this is a rewrite of the application, not of the framework.
- **Invalidation becomes the app's correctness problem.** A missed
  `repaint()` or a wrong damage rectangle shows stale pixels instead of
  costing time. zgui carries a present-verify mode, damage tests and count
  gates to hold that line. This is the opposite of the trade this repo
  prefers: more bookkeeping to save work that is already cheap.
- **Size and dependencies.** Stylo (a CSS engine), Parley, Vello, wgpu,
  winit. Ten times the code of our GPUI for features an editor does not need
  (cascade, selectors, media queries, web target).
- **Platform.** We would give up the native Metal renderer and the
  IOSurface swap chain from `metal_rendering.md` for wgpu and winit.
- **Memory.** Document, computed styles, box tree, paragraphs and paint
  recordings are all kept. Not measured.
- **Maturity.** 0.1, one main author, API marked unstable.

## Recommendation

Stay on the hybrid design. GPUI's model (rebuild a dirty view, reuse clean
ones) fits an app whose expensive content is a few custom elements and whose
chrome is small. The retained design pays off for wide, deep, flex-heavy
interfaces with many independently changing widgets, which is what zgui's
README says it targets.

Ideas worth taking, in the order I would try them, each only after a
measurement shows it matters:

1. **Count gates in `edctl perf`.** Assert design properties rather than
   times: views re-rendered per keystroke, lines shaped per scroll frame,
   frames per keystroke. Cheap, and it would have caught the regressions
   `performance.md` found by profiling.
2. **Damage-limited present.** The window already draws into surfaces we
   own. Track the union of re-rendered views' bounds per frame, scissor the
   Metal pass to it and hand Core Animation the dirty rectangle. Needs a
   check that the surface rotation can carry content over (zgui's "image
   debt" bookkeeping is the reference). GPU-side saving only.
3. **Row damage in the terminal.** `alacritty_terminal` reports damaged
   lines; `layout_grid` could keep runs for undamaged rows. Worth it only if
   streaming output is ever shown to be a cost.
4. **Scroll as translation** for the editor (keep per-line scene ranges,
   shift them, build only exposed lines). The largest possible win and the
   largest change; zgui's own editor did not find it necessary.

Not worth taking: signals, CSS, a retained document or box tree.
