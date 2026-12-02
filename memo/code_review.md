# Code review

Reviewed the eight commits in `334fd3688..d12472226` on `main`. The two highest-priority findings are in `2754cde46`. Both can make a visible sprite show the wrong pixels.

## Findings

### P1 — Cached views can replay an evicted animation tile

Frame eviction records uses only in `paint_image`. A cached view replays a sprite directly into the scene, including its old texture ID and tile coordinates. If one view replays frame 0 of a large GIF while another paints frame 2 of the same image, the second view can evict frame 0. Metal can then reuse its texture slot for frame 2, so the first view can show frame 2 or disappear. Record image-frame uses during replay and evict after the window has assembled the full scene. A regression test should keep one copy cached while advancing the other. [Eviction](../crates/gpui/src/window/paint.rs#L639) · [Cached paint replay](../crates/gpui/src/window.rs#L2278) · [Texture slot reuse](../crates/gpui_macos/src/metal_atlas.rs#L108)

### P1 — Packed animation tiles can be overwritten while Metal still reads them

A 65-frame, 512 × 512 RGBA animation exceeds 64 MiB and uses shared atlas pages. At window frame N+2, eviction can free the rectangle used in frame N. A subsequent upload can reuse that rectangle while frame N is still sampling it. The renderer waits for command-buffer scheduling, and GPU completion can occur later. Defer reuse of packed rectangles until the last command buffer that reads them completes. A simpler alternative is to give evictable frames dedicated textures, at the cost of more texture allocations. [Eviction](../crates/gpui/src/window/paint.rs#L641) · [Packed tile deallocation](../crates/gpui_macos/src/metal_atlas.rs#L105) · [Metal submission](../crates/gpui_macos/src/metal_renderer.rs#L550)

### P2 — A deferred image drop can run twice on the same window

`App::drop_image(image, None)` immediately visits every available window, then saves the image in one app-wide queue. Suppose window A is updating and B is available. B drops the image immediately. If A then updates B and B paints the image again, B's update drains the same drop into its atlas, removing the tile it just painted. The inverse also occurs with `Some(B)` during a nested update, where A misses the drop entirely. Attach each deferred drop to the specific borrowed windows at the time of the call and consume it once when each returns. Use the same handling when popping a window during construction. [Drop dispatch](../crates/gpui/src/app.rs#L1511) · [Update return](../crates/gpui/src/app.rs#L1550) · [Window construction](../crates/gpui/src/app.rs#L659)

### P2 — Hiding a large animation leaves its last frames resident

Eviction visits only the image currently passed to `paint_image`. Scroll a large animation out of a Markdown preview that keeps its image cache alive, and later window frames never examine that image again. Its last tiles stay allocated until an explicit drop or another paint of that image. Repeating this with distinct GIFs accumulates GPU textures despite the two-frame retention rule in the spec. Expire tracked animation frames at the end of the window frame, using the paint and replay records above. This can be limited to large animations. [Per-image eviction](../crates/gpui/src/window/paint.rs#L639) · [Preview image cache](../crates/markdown_preview/src/markdown_preview_view.rs#L267) · [Retention rule](../spec/platform.md#L297)

### P2 — Every animated-image paint scans every decoded frame

`evicts_unpainted_frames` sums the lengths of all frame buffers on every paint, including paints of the same frame during a long GIF delay. The frame data is immutable after construction. Compute the threshold flag once in `RenderImage::new` so the paint path stays constant-time in the number of decoded frames. [Threshold calculation](../crates/gpui/src/assets.rs#L101) · [Paint caller](../crates/gpui/src/window/paint.rs#L639)

### P3 — A partly visible top row still triggers recentering

In `4991a8214`, a viewport starting at row 10.25 with a height of 20 rows treats row 10 as offscreen and row 30 as onscreen. Three quarters of row 10 are visible. A server placing the cursor there while the user types triggers `Autoscroll::center()` and jumps the viewport. Test each endpoint's row interval for intersection with the viewport, including fractional scroll positions and exact boundaries. [Visibility predicate](../crates/editor/src/items.rs#L1241) · [Autoscroll choice](../crates/editor/src/items.rs#L1290)

## Resolution

- Animation frame eviction is removed, which closes both P1s and the two P2s about hidden animations and the per-paint frame scan.
- P2 deferred drop running twice: accepted. It needs nested window updates with a repaint in between, and costs a re-upload or one blank frame.
- P3 partly visible top row: accepted. Worst case is one recenter.

## Verification and coverage

The existing frame-eviction and row-visibility unit tests passed in an isolated Rust harness using the committed helper functions. Two additional probes confirmed that a replayed tile is selected for eviction and that fractional scrolling excludes the partly visible top row. The GPU timing finding comes from tracing submission and tile reuse. Full GPUI and Metal tests require macOS, and this review ran on Linux.

The commit range also lacks focused regression tests for restart-time inlay replacement, delayed tooltips after scrolling, and retained auto-height measurement. The auto-height test should force a width change and check both the measured height and where the text actually wraps. [Repository test requirements](../spec/test.md#L3)
