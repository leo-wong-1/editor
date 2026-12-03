//! `LineLayoutCache` over the real CoreText shaper: what a frame reuses, what the
//! recent lines keep, and what a font database change clears.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use gpui::FontId;
use gpui::FontRun;
use gpui::LineLayout;
use gpui::LineLayoutCache;
use gpui::PlatformTextSystem as _;
use gpui::RECENT_LINES_CAPACITY;
use gpui::WrappedLineLayout;
use gpui::font;
use gpui::px;
use gpui_macos::AppleTextSystem;

struct Cache {
    cache: LineLayoutCache,
    font_id: FontId,
    font_generation: Arc<AtomicUsize>,
}

impl Cache {
    fn new() -> Self {
        let text_system = Arc::new(AppleTextSystem::new());
        let font_id = text_system.font_id(&font("Menlo")).expect("Menlo ships with macOS");
        let font_generation = Arc::new(AtomicUsize::new(0));
        Self { cache: LineLayoutCache::new(text_system, Arc::clone(&font_generation)), font_id, font_generation }
    }

    fn layout(&self, text: &str) -> Arc<LineLayout> {
        self.cache.layout_line(text, px(16.), &[FontRun { len: text.len(), font_id: self.font_id }], None)
    }

    fn wrapped_layout(&self, text: &str) -> Arc<WrappedLineLayout> {
        self.clamped_layout(text, None)
    }

    fn clamped_layout(&self, text: &str, max_lines: Option<usize>) -> Arc<WrappedLineLayout> {
        self.cache.layout_wrapped_line(
            text,
            px(16.),
            &[FontRun { len: text.len(), font_id: self.font_id }],
            Some(px(50.)),
            max_lines,
        )
    }

    fn finish_frames(&self, frames: usize) {
        for _ in 0..frames {
            self.cache.finish_frame();
        }
    }
}

#[test]
fn layout_line_reuses_current_and_previous_frame() {
    let cache = Cache::new();
    let first = cache.layout("hello");
    assert!(Arc::ptr_eq(&first, &cache.layout("hello")));

    cache.finish_frames(1);
    assert!(Arc::ptr_eq(&first, &cache.layout("hello")));
    assert_eq!(cache.cache.shaped_line_count(), 1);
}

#[test]
fn layout_line_keeps_lines_that_left_both_frames() {
    let cache = Cache::new();
    let first = cache.layout("hello");
    cache.finish_frames(5);

    let index = cache.cache.layout_index();
    assert!(Arc::ptr_eq(&first, &cache.layout("hello")));
    assert_eq!(cache.cache.shaped_line_count(), 1);
    // A recent line is used by this frame again, like a frame map hit.
    assert_eq!(cache.cache.layout_index().lines_index, index.lines_index + 1);

    cache.finish_frames(1);
    assert!(Arc::ptr_eq(&first, &cache.layout("hello")));
    assert_eq!(cache.cache.shaped_line_count(), 1);
}

#[test]
fn recent_lines_evict_least_recently_used() {
    let cache = Cache::new();
    let oldest = cache.layout("oldest");
    cache.finish_frames(2);

    let newer: Vec<String> = (0..RECENT_LINES_CAPACITY.get()).map(|ix| format!("line {ix}")).collect();
    let first_newer = cache.layout(&newer[0]);
    for text in &newer[1..] {
        cache.layout(text);
    }
    cache.finish_frames(2);
    let shaped = cache.cache.shaped_line_count();

    assert!(Arc::ptr_eq(&first_newer, &cache.layout(&newer[0])));
    assert_eq!(cache.cache.shaped_line_count(), shaped);
    assert!(!Arc::ptr_eq(&oldest, &cache.layout("oldest")));
    assert_eq!(cache.cache.shaped_line_count(), shaped + 1);
}

#[test]
fn shaped_line_count_counts_only_cache_misses() {
    let cache = Cache::new();
    cache.layout("hello");
    cache.layout("hello");
    cache.wrapped_layout("world");
    assert_eq!(cache.cache.shaped_line_count(), 2);

    cache.finish_frames(1);
    cache.layout("hello");
    cache.wrapped_layout("world");
    assert_eq!(cache.cache.shaped_line_count(), 2);

    cache.layout("new");
    assert_eq!(cache.cache.shaped_line_count(), 3);
}

#[test]
fn layout_wrapped_line_reuses_current_and_previous_frame() {
    let cache = Cache::new();
    let first = cache.wrapped_layout("hello world");
    assert!(Arc::ptr_eq(&first, &cache.wrapped_layout("hello world")));

    cache.finish_frames(1);
    assert!(Arc::ptr_eq(&first, &cache.wrapped_layout("hello world")));

    assert_eq!(cache.cache.shaped_line_count(), 1);
}

#[test]
fn layout_wrapped_line_reuses_recent_unwrapped_line() {
    let cache = Cache::new();
    let first = cache.wrapped_layout("hello world");
    cache.finish_frames(3);

    let again = cache.wrapped_layout("hello world");
    assert!(!Arc::ptr_eq(&first, &again));
    assert!(Arc::ptr_eq(&first.unwrapped_layout, &again.unwrapped_layout));
    assert_eq!(cache.cache.shaped_line_count(), 1);
}

#[test]
fn retired_wrapped_line_keeps_unwrapped_line_recent() {
    let cache = Cache::new();
    let hot = cache.wrapped_layout("hot wrapped line");
    for ix in 0..=RECENT_LINES_CAPACITY.get() {
        cache.wrapped_layout("hot wrapped line");
        cache.layout(&format!("line {ix}"));
        cache.finish_frames(1);
    }
    cache.finish_frames(3);
    let shaped = cache.cache.shaped_line_count();

    let again = cache.wrapped_layout("hot wrapped line");
    assert!(Arc::ptr_eq(&hot.unwrapped_layout, &again.unwrapped_layout));
    assert_eq!(cache.cache.shaped_line_count(), shaped);
}

#[test]
fn layout_wrapped_line_keys_on_max_lines() {
    let cache = Cache::new();
    let unclamped = cache.clamped_layout("a b c d e f g h", None);
    let clamped = cache.clamped_layout("a b c d e f g h", Some(1));
    assert!(!Arc::ptr_eq(&unclamped, &clamped));
    assert!(Arc::ptr_eq(&unclamped.unwrapped_layout, &clamped.unwrapped_layout));

    cache.finish_frames(1);
    assert!(Arc::ptr_eq(&clamped, &cache.clamped_layout("a b c d e f g h", Some(1))));
    assert!(Arc::ptr_eq(&unclamped, &cache.clamped_layout("a b c d e f g h", None)));
    assert_eq!(cache.cache.shaped_line_count(), 1);
}

#[test]
fn reuse_layouts_carries_previous_frame_range() {
    let cache = Cache::new();
    let start = cache.cache.layout_index();
    let line = cache.layout("line");
    let wrapped = cache.wrapped_layout("wrapped line");
    let end = cache.cache.layout_index();
    cache.finish_frames(1);

    cache.cache.reuse_layouts(start..end);
    let index = cache.cache.layout_index();
    assert_eq!(index.lines_index, 2);
    assert_eq!(index.wrapped_lines_index, 1);
    cache.finish_frames(1);

    assert!(Arc::ptr_eq(&line, &cache.layout("line")));
    assert!(Arc::ptr_eq(&wrapped, &cache.wrapped_layout("wrapped line")));
}

#[test]
fn truncate_layouts_forgets_later_entries() {
    let cache = Cache::new();
    cache.layout("kept");
    let index = cache.cache.layout_index();
    cache.layout("dropped");
    cache.wrapped_layout("dropped wrapped");

    cache.cache.truncate_layouts(index);
    let index = cache.cache.layout_index();
    assert_eq!(index.lines_index, 1);
    assert_eq!(index.wrapped_lines_index, 0);
}

#[test]
fn font_generation_change_clears_cache() {
    let cache = Cache::new();
    let start = cache.cache.layout_index();
    let first = cache.layout("hello");
    let end = cache.cache.layout_index();

    cache.font_generation.fetch_add(1, Ordering::Release);
    let index = cache.cache.layout_index();
    assert_eq!(index.font_generation, 1);
    assert_eq!(index.lines_index, 0);
    assert!(!Arc::ptr_eq(&first, &cache.layout("hello")));

    // Indices from the old generation are ignored rather than indexing the new frames.
    cache.cache.reuse_layouts(start..end.clone());
    cache.cache.truncate_layouts(end);
    assert_eq!(cache.cache.layout_index().lines_index, 1);
}

#[test]
fn font_generation_change_clears_recent_lines() {
    let cache = Cache::new();
    let first = cache.layout("hello");
    cache.finish_frames(2);

    cache.font_generation.fetch_add(1, Ordering::Release);
    assert!(!Arc::ptr_eq(&first, &cache.layout("hello")));
    assert_eq!(cache.cache.shaped_line_count(), 2);
}
