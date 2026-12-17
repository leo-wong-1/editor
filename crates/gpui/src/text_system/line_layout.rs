use std::borrow::Borrow;
use std::cell::Cell;
use std::cell::RefCell;
use std::hash::Hash;
use std::hash::Hasher;
use std::mem;
use std::num::NonZeroUsize;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use lru::LruCache;
use rustc_hash::FxBuildHasher;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::LineWrapper;
use crate::FontId;
use crate::GlyphId;
use crate::Pixels;
// lint: expect(module_cycle)
use crate::PlatformTextSystem;
use crate::Point;
use crate::SharedString;
use crate::Size;
use crate::point;
use crate::px;

/// A laid out and styled line of text.
#[derive(Default, Debug)]
pub struct LineLayout {
    /// The font size for this line.
    pub font_size: Pixels,
    /// The width of the line.
    pub width: Pixels,
    /// The ascent of the line.
    pub ascent: Pixels,
    /// The descent of the line.
    pub descent: Pixels,
    /// The shaped runs that make up this line.
    pub runs: Vec<ShapedRun>,
    /// The length of the line in utf-8 bytes.
    pub len: usize,
}

/// A run of text that has been shaped .
#[derive(Debug, Clone)]
pub struct ShapedRun {
    /// The font id for this run.
    pub font_id: FontId,
    /// The glyphs that make up this run.
    pub glyphs: Vec<ShapedGlyph>,
}

/// A single glyph, ready to paint.
#[derive(Clone, Debug)]
pub struct ShapedGlyph {
    /// The ID for this glyph, as determined by the text system.
    pub id: GlyphId,

    /// The position of this glyph in its containing line.
    pub position: Point<Pixels>,

    /// The index of this glyph in the original text.
    pub index: usize,

    /// Whether this glyph is an emoji.
    pub is_emoji: bool,
}

impl LineLayout {
    /// The index for the character at the given x coordinate.
    pub fn index_for_x(&self, x: Pixels) -> Option<usize> {
        if x >= self.width {
            None
        } else {
            for run in self.runs.iter().rev() {
                for glyph in run.glyphs.iter().rev() {
                    if glyph.position.x <= x {
                        return Some(glyph.index);
                    }
                }
            }
            Some(0)
        }
    }

    /// closest_index_for_x returns the character boundary closest to the given x coordinate
    /// (e.g. to handle aligning up/down arrow keys).
    pub fn closest_index_for_x(&self, x: Pixels) -> usize {
        let mut prev_index = 0;
        let mut prev_x = px(0.);

        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.position.x >= x {
                    if glyph.position.x - x < x - prev_x {
                        return glyph.index;
                    }
                    return prev_index;
                }
                prev_index = glyph.index;
                prev_x = glyph.position.x;
            }
        }

        if self.len == 1 {
            if x > self.width / 2. {
                return 1;
            }
            return 0;
        }

        self.len
    }

    /// The x position of the character at the given index.
    pub fn x_for_index(&self, index: usize) -> Pixels {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return glyph.position.x;
                }
            }
        }
        self.width
    }

    /// The corresponding Font at the given index.
    pub fn font_id_for_index(&self, index: usize) -> Option<FontId> {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return Some(run.font_id);
                }
            }
        }
        None
    }

    fn compute_wrap_boundaries(
        &self,
        text: &str,
        wrap_width: Pixels,
        max_lines: Option<usize>,
    ) -> SmallVec<[WrapBoundary; 1]> {
        let mut boundaries = SmallVec::new();
        let mut first_non_whitespace_ix = None;
        let mut last_candidate_ix = None;
        let mut last_candidate_x = px(0.);
        let mut last_boundary = WrapBoundary { run_ix: 0, glyph_ix: 0 };
        let mut last_boundary_x = px(0.);
        let mut prev_ch = '\0';
        let mut glyphs = self
            .runs
            .iter()
            .enumerate()
            .flat_map(move |(run_ix, run)| {
                run.glyphs.iter().enumerate().map(move |(glyph_ix, glyph)| {
                    let character = text[glyph.index..].chars().next().expect("glyph index is a char boundary in text");
                    (WrapBoundary { run_ix, glyph_ix }, character, glyph.position.x)
                })
            })
            .peekable();

        while let Some((boundary, ch, x)) = glyphs.next() {
            if ch == '\n' {
                continue;
            }

            // Here is very similar to `LineWrapper::wrap_line` to determine text wrapping,
            // but there are some differences, so we have to duplicate the code here.
            if LineWrapper::is_word_char(ch) {
                if prev_ch == ' ' && ch != ' ' && first_non_whitespace_ix.is_some() {
                    last_candidate_ix = Some(boundary);
                    last_candidate_x = x;
                }
            } else if ch != ' ' && first_non_whitespace_ix.is_some() {
                last_candidate_ix = Some(boundary);
                last_candidate_x = x;
            }

            if ch != ' ' && first_non_whitespace_ix.is_none() {
                first_non_whitespace_ix = Some(boundary);
            }

            let next_x = glyphs.peek().map_or(self.width, |(_, _, x)| *x);
            let width = next_x - last_boundary_x;

            if width > wrap_width && boundary > last_boundary {
                // When used line_clamp, we should limit the number of lines.
                if let Some(max_lines) = max_lines
                    && boundaries.len() >= max_lines.saturating_sub(1)
                {
                    break;
                }

                if let Some(last_candidate_ix) = last_candidate_ix.take() {
                    last_boundary = last_candidate_ix;
                    last_boundary_x = last_candidate_x;
                } else {
                    last_boundary = boundary;
                    last_boundary_x = x;
                }
                boundaries.push(last_boundary);
            }
            prev_ch = ch;
        }

        boundaries
    }
}

/// A line of text that has been wrapped to fit a given width.
#[derive(Default, Debug)]
pub struct WrappedLineLayout {
    /// The line layout, pre-wrapping.
    pub unwrapped_layout: Arc<LineLayout>,

    /// The boundaries at which the line was wrapped.
    pub(crate) wrap_boundaries: SmallVec<[WrapBoundary; 1]>,

    /// The width of the line, if it was wrapped.
    pub(crate) wrap_width: Option<Pixels>,
}

/// A boundary at which a line was wrapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WrapBoundary {
    /// The index in the run just before the line was wrapped.
    pub run_ix: usize,
    /// The index of the glyph just before the line was wrapped.
    pub glyph_ix: usize,
}

impl WrappedLineLayout {
    /// The length of the underlying text, in utf8 bytes.
    pub fn len(&self) -> usize {
        self.unwrapped_layout.len
    }

    /// The width of this line, in pixels, whether or not it was wrapped.
    fn width(&self) -> Pixels {
        self.wrap_width.unwrap_or(Pixels::MAX).min(self.unwrapped_layout.width)
    }

    /// The size of the whole wrapped text, for the given line_height.
    /// can span multiple lines if there are multiple wrap boundaries.
    pub fn size(&self, line_height: Pixels) -> Size<Pixels> {
        Size { width: self.width(), height: line_height * (self.wrap_boundaries.len() + 1) }
    }

    /// The wrap boundaries in this layout.
    pub fn wrap_boundaries(&self) -> &[WrapBoundary] {
        &self.wrap_boundaries
    }

    /// See also [`Self::closest_index_for_position`].
    pub(crate) fn index_for_position(&self, position: Point<Pixels>, line_height: Pixels) -> Result<usize, usize> {
        self.index_for_position_inner(position, line_height, false)
    }

    fn index_for_position_inner(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
        closest: bool,
    ) -> Result<usize, usize> {
        let wrapped_line_ix = (position.y / line_height) as usize;

        let (wrapped_line_start_index, wrapped_line_start_x) = if wrapped_line_ix > 0 {
            let Some(line_start_boundary) = self.wrap_boundaries.get(wrapped_line_ix - 1) else {
                return Err(0);
            };
            let run = &self.unwrapped_layout.runs[line_start_boundary.run_ix];
            let glyph = &run.glyphs[line_start_boundary.glyph_ix];
            (glyph.index, glyph.position.x)
        } else {
            (0, Pixels::ZERO)
        };

        let (wrapped_line_end_index, wrapped_line_end_x) = if wrapped_line_ix < self.wrap_boundaries.len() {
            let next_wrap_boundary_ix = wrapped_line_ix;
            let next_wrap_boundary = self.wrap_boundaries[next_wrap_boundary_ix];
            let run = &self.unwrapped_layout.runs[next_wrap_boundary.run_ix];
            let glyph = &run.glyphs[next_wrap_boundary.glyph_ix];
            (glyph.index, glyph.position.x)
        } else {
            (self.unwrapped_layout.len, self.unwrapped_layout.width)
        };

        let mut position_in_unwrapped_line = position;
        position_in_unwrapped_line.x += wrapped_line_start_x;
        if position_in_unwrapped_line.x < wrapped_line_start_x {
            Err(wrapped_line_start_index)
        } else if position_in_unwrapped_line.x >= wrapped_line_end_x {
            Err(wrapped_line_end_index)
        } else if closest {
            Ok(self.unwrapped_layout.closest_index_for_x(position_in_unwrapped_line.x))
        } else {
            // The shaper can place a trailing zero-width wrap boundary glyph slightly past
            // the line's width, so the row can extend past where `index_for_x` has glyphs.
            self.unwrapped_layout.index_for_x(position_in_unwrapped_line.x).ok_or(wrapped_line_end_index)
        }
    }

    /// Returns the pixel position for the given byte index.
    pub(crate) fn position_for_index(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        let mut line_start_ix = 0;
        let line_end_indices = self
            .wrap_boundaries
            .iter()
            .map(|wrap_boundary| {
                let run = &self.unwrapped_layout.runs[wrap_boundary.run_ix];
                let glyph = &run.glyphs[wrap_boundary.glyph_ix];
                glyph.index
            })
            .chain([self.len()])
            .enumerate();
        for (ix, line_end_ix) in line_end_indices {
            let line_y = ix as f32 * line_height;
            if index < line_start_ix {
                break;
            } else if index > line_end_ix {
                line_start_ix = line_end_ix;
            } else {
                let line_start_x = self.unwrapped_layout.x_for_index(line_start_ix);
                let x = self.unwrapped_layout.x_for_index(index) - line_start_x;
                return Some(point(x, line_y));
            }
        }

        None
    }
}

// lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
pub struct LineLayoutCache {
    state: RefCell<LineLayoutCacheState>,
    // lint: expect(module_cycle)
    platform_text_system: Arc<dyn PlatformTextSystem>,
    /// Advances when [`TextSystem::add_fonts`] successfully changes the font database.
    font_generation: Arc<AtomicUsize>,
    /// Records the generation represented by both frame caches.
    cached_font_generation: Cell<usize>,
    /// Lines shaped by the platform (cache misses) since the cache was created.
    shaped_lines: Cell<usize>,
}

/// Unwrapped lines kept after leaving both frames, so scrolling back doesn't reshape them.
/// A count, not a byte budget: ~32 bytes per glyph, a few MB for typical code.
// lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
pub const RECENT_LINES_CAPACITY: NonZeroUsize = NonZeroUsize::new(4096).unwrap();

struct LineLayoutCacheState {
    previous_frame: FrameCache,
    current_frame: FrameCache,
    /// LRU fallback behind the frame maps, whose `used_lines` order cached views rely on.
    /// Wrapped lines aren't kept: their unwrapped line lands here when they retire.
    recent_lines: LruCache<Arc<CacheKey>, Arc<LineLayout>, FxBuildHasher>,
}

impl Default for LineLayoutCacheState {
    fn default() -> Self {
        Self {
            previous_frame: FrameCache::default(),
            current_frame: FrameCache::default(),
            recent_lines: LruCache::with_hasher(RECENT_LINES_CAPACITY, FxBuildHasher),
        }
    }
}

#[derive(Default)]
struct FrameCache {
    lines: FxHashMap<Arc<CacheKey>, Arc<LineLayout>>,
    wrapped_lines: FxHashMap<Arc<CacheKey>, Arc<WrappedLineLayout>>,
    used_lines: Vec<Arc<CacheKey>>,
    used_wrapped_lines: Vec<Arc<CacheKey>>,
}

#[derive(Clone, Copy, Default)]
// lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
pub struct LineLayoutIndex {
    pub font_generation: usize,
    pub lines_index: usize,
    pub wrapped_lines_index: usize,
}

impl LineLayoutCache {
    // lint: expect(module_cycle)
    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub fn new(platform_text_system: Arc<dyn PlatformTextSystem>, font_generation: Arc<AtomicUsize>) -> Self {
        let cached_font_generation = font_generation.load(Ordering::Acquire);
        Self {
            state: RefCell::default(),
            platform_text_system,
            font_generation,
            cached_font_generation: Cell::new(cached_font_generation),
            shaped_lines: Cell::new(0),
        }
    }

    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub fn layout_index(&self) -> LineLayoutIndex {
        let font_generation = self.clear_if_font_generation_changed();
        let state = self.state.borrow();
        LineLayoutIndex {
            font_generation,
            lines_index: state.current_frame.used_lines.len(),
            wrapped_lines_index: state.current_frame.used_wrapped_lines.len(),
        }
    }

    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub fn reuse_layouts(&self, range: Range<LineLayoutIndex>) {
        let font_generation = self.clear_if_font_generation_changed();
        if range.start.font_generation != font_generation || range.end.font_generation != font_generation {
            return;
        }
        let LineLayoutCacheState { previous_frame, current_frame, .. } = &mut *self.state.borrow_mut();

        for key in &previous_frame.used_lines[range.start.lines_index..range.end.lines_index] {
            if let Some((key, line)) = previous_frame.lines.remove_entry(key) {
                current_frame.lines.insert(key, line);
            }
            current_frame.used_lines.push(Arc::clone(key));
        }

        for key in &previous_frame.used_wrapped_lines[range.start.wrapped_lines_index..range.end.wrapped_lines_index] {
            if let Some((key, line)) = previous_frame.wrapped_lines.remove_entry(key) {
                current_frame.wrapped_lines.insert(key, line);
            }
            current_frame.used_wrapped_lines.push(Arc::clone(key));
        }
    }

    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub fn truncate_layouts(&self, index: LineLayoutIndex) {
        let font_generation = self.clear_if_font_generation_changed();
        if index.font_generation != font_generation {
            return;
        }
        let current_frame = &mut self.state.borrow_mut().current_frame;
        current_frame.used_lines.truncate(index.lines_index);
        current_frame.used_wrapped_lines.truncate(index.wrapped_lines_index);
    }

    /// Lines shaped by the platform text system so far, i.e. layout cache misses.
    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub const fn shaped_line_count(&self) -> usize {
        self.shaped_lines.get()
    }

    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub fn finish_frame(&self) {
        let _font_generation = self.clear_if_font_generation_changed();
        let LineLayoutCacheState { previous_frame, current_frame, recent_lines } = &mut *self.state.borrow_mut();
        // Wrapped hits never touch the unwrapped line, so it may have aged out of
        // the LRU while the wrapped layout stayed hot. Put it back on retirement.
        for (key, layout) in previous_frame.wrapped_lines.drain() {
            let unwrapped_key = &CacheKeyRef {
                text: &key.text,
                font_size: key.font_size,
                runs: &key.runs,
                wrap_width: None,
                force_width: None,
                max_lines: None,
            } as &dyn AsCacheKeyRef;
            if current_frame.lines.contains_key(unwrapped_key)
                || previous_frame.lines.contains_key(unwrapped_key)
                || recent_lines.get(unwrapped_key).is_some()
            {
                continue;
            }
            let unwrapped_key = Arc::new(CacheKey {
                text: key.text.clone(),
                font_size: key.font_size,
                runs: key.runs.clone(),
                wrap_width: None,
                force_width: None,
                max_lines: None,
            });
            recent_lines.put(unwrapped_key, Arc::clone(&layout.unwrapped_layout));
        }
        for (key, layout) in previous_frame.lines.drain() {
            recent_lines.put(key, layout);
        }
        mem::swap(previous_frame, current_frame);
        current_frame.lines.clear();
        current_frame.wrapped_lines.clear();
        current_frame.used_lines.clear();
        current_frame.used_wrapped_lines.clear();
    }

    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub fn layout_wrapped_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        wrap_width: Option<Pixels>,
        max_lines: Option<usize>,
    ) -> Arc<WrappedLineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let _font_generation = self.clear_if_font_generation_changed();
        let key = &CacheKeyRef { text: text.as_ref(), font_size, runs, wrap_width, force_width: None, max_lines }
            as &dyn AsCacheKeyRef;

        {
            let LineLayoutCacheState { previous_frame, current_frame, .. } = &mut *self.state.borrow_mut();
            if let Some(layout) = current_frame.wrapped_lines.get(key) {
                return Arc::clone(layout);
            }
            if let Some((key, layout)) = previous_frame.wrapped_lines.remove_entry(key) {
                current_frame.wrapped_lines.insert(Arc::clone(&key), Arc::clone(&layout));
                current_frame.used_wrapped_lines.push(key);
                return layout;
            }
        }

        // Release the borrow first: shaping goes back through `layout_line`.
        let text = SharedString::from(text);
        let unwrapped_layout = self.layout_line::<&SharedString>(&text, font_size, runs, None);
        let wrap_boundaries = if let Some(wrap_width) = wrap_width {
            unwrapped_layout.compute_wrap_boundaries(text.as_ref(), wrap_width, max_lines)
        } else {
            SmallVec::new()
        };
        let layout = Arc::new(WrappedLineLayout { unwrapped_layout, wrap_boundaries, wrap_width });
        let key = Arc::new(CacheKey {
            text,
            font_size,
            runs: SmallVec::from(runs),
            wrap_width,
            force_width: None,
            max_lines,
        });

        let current_frame = &mut self.state.borrow_mut().current_frame;
        current_frame.wrapped_lines.insert(Arc::clone(&key), Arc::clone(&layout));
        current_frame.used_wrapped_lines.push(key);
        layout
    }

    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub fn layout_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
    ) -> Arc<LineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let _font_generation = self.clear_if_font_generation_changed();
        let key = &CacheKeyRef { text: text.as_ref(), font_size, runs, wrap_width: None, force_width, max_lines: None }
            as &dyn AsCacheKeyRef;

        let LineLayoutCacheState { previous_frame, current_frame, recent_lines } = &mut *self.state.borrow_mut();
        if let Some(layout) = current_frame.lines.get(key) {
            return Arc::clone(layout);
        }
        if let Some((key, layout)) = previous_frame.lines.remove_entry(key).or_else(|| recent_lines.pop_entry(key)) {
            current_frame.lines.insert(Arc::clone(&key), Arc::clone(&layout));
            current_frame.used_lines.push(key);
            return layout;
        }

        let text = SharedString::from(text);
        // lint: expect(module_cycle)
        let mut layout = self.platform_text_system.layout_line(&text, font_size, runs);
        self.shaped_lines.set(self.shaped_lines.get() + 1);

        if let Some(force_width) = force_width {
            apply_force_width_to_layout(&mut layout, force_width);
        }

        let key = Arc::new(CacheKey {
            text,
            font_size,
            runs: SmallVec::from(runs),
            wrap_width: None,
            force_width,
            max_lines: None,
        });
        let layout = Arc::new(layout);
        current_frame.lines.insert(Arc::clone(&key), Arc::clone(&layout));
        current_frame.used_lines.push(key);
        layout
    }

    fn clear_if_font_generation_changed(&self) -> usize {
        let font_generation = self.font_generation.load(Ordering::Acquire);
        if self.cached_font_generation.get() != font_generation {
            *self.state.borrow_mut() = LineLayoutCacheState::default();
            self.cached_font_generation.set(font_generation);
        }
        font_generation
    }
}

// Combining marks are shaped at their base's x, so they must not advance the cell counter;
// a glyph counts as a new base only once shaped x is at least half a cell past the last one.
fn apply_force_width_to_layout(layout: &mut LineLayout, force_width: Pixels) {
    let mut glyph_pos: usize = 0;
    // NEG_INFINITY ensures the first glyph is always classified as a base.
    let mut last_base_shaped_x = px(f32::NEG_INFINITY);
    let mut last_base_actual_x = px(0.);

    for run in &mut layout.runs {
        for glyph in &mut run.glyphs {
            let shaped_x = glyph.position.x;

            if shaped_x > last_base_shaped_x + force_width * 0.5 {
                let forced_x = glyph_pos * force_width;
                if (shaped_x - forced_x).abs() > px(1.) {
                    glyph.position.x = forced_x;
                }
                last_base_shaped_x = shaped_x;
                last_base_actual_x = glyph.position.x;
                glyph_pos += 1;
            } else {
                glyph.position.x = last_base_actual_x + (shaped_x - last_base_shaped_x);
            }
        }
    }
}

/// A run of text with a single font.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct FontRun {
    pub len: usize,
    pub font_id: FontId,
}

trait AsCacheKeyRef {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_>;
}

#[derive(Clone, Debug, Eq)]
struct CacheKey {
    text: SharedString,
    font_size: Pixels,
    runs: SmallVec<[FontRun; 1]>,
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
    max_lines: Option<usize>,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash)]
struct CacheKeyRef<'a> {
    text: &'a str,
    font_size: Pixels,
    runs: &'a [FontRun],
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
    max_lines: Option<usize>,
}

impl PartialEq for dyn AsCacheKeyRef + '_ {
    fn eq(&self, other: &dyn AsCacheKeyRef) -> bool {
        self.as_cache_key_ref() == other.as_cache_key_ref()
    }
}

impl Eq for dyn AsCacheKeyRef + '_ {}

impl Hash for dyn AsCacheKeyRef + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state);
    }
}

impl AsCacheKeyRef for CacheKey {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        CacheKeyRef {
            text: &self.text,
            font_size: self.font_size,
            runs: self.runs.as_slice(),
            wrap_width: self.wrap_width,
            force_width: self.force_width,
            max_lines: self.max_lines,
        }
    }
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_cache_key_ref().eq(&other.as_cache_key_ref())
    }
}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state);
    }
}

impl<'a> Borrow<dyn AsCacheKeyRef + 'a> for Arc<CacheKey> {
    fn borrow(&self) -> &(dyn AsCacheKeyRef + 'a) {
        self.as_ref() as &dyn AsCacheKeyRef
    }
}

impl AsCacheKeyRef for CacheKeyRef<'_> {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        *self
    }
}
