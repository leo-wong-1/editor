//! Laid-out rows kept between frames, for the editor and its minimap alike.

use std::ops::Range;
use std::rc::Rc;

use gpui::App;
use gpui::HighlightStyle;
use gpui::Hsla;
use gpui::PaintRecording;
use gpui::Pixels;
use gpui::Point;
use gpui::TextStyle;
use gpui::Window;
use gpui::point;
use rustc_hash::FxHashMap;
use theme::SyntaxTheme;

use super::EditorElement;
use super::EditorLayout;
use super::line::LineContent;
use super::line::LineWithInvisibles;
use crate::DisplayPoint;
use crate::DisplayRow;
use crate::DisplaySnapshot;
use crate::EditorSnapshot;
use crate::EditorStyle;

/// Rows kept around the visible ones, as a multiple of the visible row count.
const ROW_CACHE_MARGIN: u32 = 2;

type BgSegments = Vec<(Range<usize>, Hsla)>;

/// Laid-out rows by display row.
struct RowCache<L> {
    rows: FxHashMap<u32, L>,
}

impl<L> Default for RowCache<L> {
    fn default() -> RowCache<L> {
        RowCache { rows: FxHashMap::default() }
    }
}

impl<L> RowCache<L> {
    /// Contiguous runs of `rows` without a cached row that `usable` accepts.
    fn missing(&self, rows: Range<u32>, usable: impl Fn(u32, &L) -> bool) -> Vec<Range<u32>> {
        let mut missing: Vec<Range<u32>> = Vec::new();
        for row in rows {
            if self.rows.get(&row).is_some_and(|cached| usable(row, cached)) {
                continue;
            }
            match missing.last_mut() {
                Some(run) if run.end == row => run.end += 1,
                _ => missing.push(row..row + 1),
            }
        }
        missing
    }

    /// Drop rows more than `margin` rows away from `rows`.
    fn retain_near(&mut self, rows: Range<u32>, margin: u32) {
        let keep = rows.start.saturating_sub(margin)..rows.end.saturating_add(margin);
        self.rows.retain(|row, _| keep.contains(row));
    }
}

/// The parts of an [`EditorStyle`] a laid-out row depends on, besides the
/// theme's status colors: the editor drops its cache when the theme changes.
struct LineStyle {
    text: TextStyle,
    font_size: Pixels,
    inlay_hints: HighlightStyle,
    background: Hsla,
    unnecessary_code_fade: f32,
    show_underlines: bool,
    syntax: &'static SyntaxTheme,
    spotlight: Option<Hsla>,
}

impl LineStyle {
    fn new(style: &EditorStyle, font_size: Pixels, spotlight: Option<Hsla>) -> LineStyle {
        LineStyle {
            text: style.text.clone(),
            font_size,
            inlay_hints: style.inlay_hints_style,
            background: style.background,
            unnecessary_code_fade: style.unnecessary_code_fade,
            show_underlines: style.show_underlines,
            syntax: style.syntax,
            spotlight,
        }
    }

    fn matches(&self, style: &EditorStyle, font_size: Pixels, spotlight: Option<Hsla>) -> bool {
        self.font_size == font_size
            && self.spotlight == spotlight
            && self.background == style.background
            && self.inlay_hints == style.inlay_hints_style
            && self.unnecessary_code_fade == style.unnecessary_code_fade
            && self.show_underlines == style.show_underlines
            && std::ptr::eq(self.syntax, style.syntax)
            && self.text == style.text
    }
}

struct CachedLine {
    content: Rc<LineContent>,
    /// The highlight fills the row's text colors were adjusted against.
    bg_segments: BgSegments,
    painted: Option<PaintedLine>,
}

/// The row's text as painted at `origin`.
struct PaintedLine {
    recording: PaintRecording,
    origin: Point<Pixels>,
    line_height: Pixels,
}

/// How far to move text painted at `painted_origin` to draw its row at
/// `origin`, if moving it gives what painting it there would.
fn painted_offset(
    painted_origin: Point<Pixels>,
    painted_line_height: Pixels,
    origin: Point<Pixels>,
    line_height: Pixels,
) -> Option<Point<Pixels>> {
    (painted_origin.x == origin.x && painted_line_height == line_height)
        .then(|| point(Pixels::ZERO, origin.y - painted_origin.y))
}

/// Rows laid out from one display snapshot, reused while later snapshots lay
/// out the same chunks ([`DisplaySnapshot::same_chunks_as`]) in the same
/// style. A frame then only lays out the rows that came into view or whose
/// highlight fills changed. Rows holding rendered elements are never kept.
#[derive(Default)]
pub(crate) struct LineCache {
    snapshot: Option<DisplaySnapshot>,
    style: Option<LineStyle>,
    rows: RowCache<CachedLine>,
}

fn row_segments(bg_segments_per_row: &[BgSegments], index: usize) -> &[(Range<usize>, Hsla)] {
    bg_segments_per_row.get(index).map_or(&[], |segments| segments.as_slice())
}

impl EditorElement {
    /// [`EditorElement::layout_lines`], reusing rows laid out in earlier frames.
    pub(super) fn layout_lines_cached(
        &self,
        rows: Range<DisplayRow>,
        snapshot: &EditorSnapshot,
        is_row_soft_wrapped: impl Copy + Fn(usize) -> bool,
        bg_segments_per_row: &[BgSegments],
        spotlight: Option<Hsla>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<LineWithInvisibles> {
        let layout = |run: Range<u32>, window: &mut Window, cx: &mut App| {
            let offset = (run.start - rows.start.0) as usize;
            Self::layout_lines(
                DisplayRow(run.start)..DisplayRow(run.end),
                snapshot,
                &self.style,
                move |row| is_row_soft_wrapped(row + offset),
                bg_segments_per_row.get(offset..).unwrap_or(&[]),
                spotlight,
                window,
                cx,
            )
        };
        let row_range = rows.start.0..rows.end.0;
        // The placeholder shown in an empty editor isn't laid out from chunks.
        if row_range.is_empty() || snapshot.is_empty() {
            return layout(row_range, window, cx);
        }

        let font_size = self.style.text.font_size.to_pixels(window.rem_size());
        let mut cache = self.editor.update(cx, |editor, _| std::mem::take(&mut editor.line_cache));
        let unchanged = cache.style.as_ref().is_some_and(|style| style.matches(&self.style, font_size, spotlight))
            && cache.snapshot.as_ref().is_some_and(|cached| snapshot.display_snapshot.same_chunks_as(cached));
        if !unchanged {
            cache = LineCache {
                snapshot: Some(snapshot.display_snapshot.clone()),
                style: Some(LineStyle::new(&self.style, font_size, spotlight)),
                rows: RowCache::default(),
            };
        }

        let missing = cache.rows.missing(row_range.clone(), |row, cached| {
            cached.bg_segments == row_segments(bg_segments_per_row, (row - row_range.start) as usize)
        });
        let mut fresh = Vec::new();
        for run in missing {
            let lines = layout(run.clone(), window, cx);
            if lines.len() != run.len() {
                // Callers index lines by row, so never hand back a gap.
                return layout(row_range, window, cx);
            }
            fresh.extend(run.zip(lines));
        }

        let mut fresh = fresh.into_iter().peekable();
        let mut lines = Vec::with_capacity(row_range.len());
        for row in row_range.clone() {
            if let Some((_, line)) = fresh.next_if(|(fresh_row, _)| *fresh_row == row) {
                match line.cacheable_content() {
                    Some(content) => {
                        let bg_segments = row_segments(bg_segments_per_row, (row - row_range.start) as usize).to_vec();
                        cache.rows.rows.insert(row, CachedLine { content, bg_segments, painted: None });
                    }
                    None => drop(cache.rows.rows.remove(&row)),
                }
                lines.push(line);
            } else if let Some(cached) = cache.rows.rows.get(&row) {
                lines.push(LineWithInvisibles::from_content(Rc::clone(&cached.content)));
            }
        }
        debug_assert_eq!(lines.len(), row_range.len());

        cache.rows.retain_near(row_range.clone(), row_range.len() as u32 * ROW_CACHE_MARGIN);
        self.editor.update(cx, |editor, _| editor.line_cache = cache);
        lines
    }

    /// Paint the text of every row, moving what an earlier frame painted for
    /// a row over painting it again where that gives the same pixels.
    pub(super) fn paint_lines_recorded(
        &self,
        invisible_display_ranges: &[Range<DisplayPoint>],
        layout: &EditorLayout,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut cache = self.editor.update(cx, |editor, _| std::mem::take(&mut editor.line_cache));
        let line_height = layout.position_map.line_height;
        for (ix, line) in layout.position_map.line_layouts.iter().enumerate() {
            let row = DisplayRow(layout.visible_display_row_range.start.0 + ix as u32);
            let cached = cache.rows.rows.get_mut(&row.0).filter(|cached| line.has_content(&cached.content));
            let Some(cached) = cached else {
                line.draw(layout, row, layout.content_origin, invisible_display_ranges, window, cx);
                continue;
            };
            if !line.draws_only_text(invisible_display_ranges, row) {
                cached.painted = None;
                line.draw(layout, row, layout.content_origin, invisible_display_ranges, window, cx);
                continue;
            }
            let origin = line.origin(layout, row, layout.content_origin, window);
            let replayed = cached.painted.as_ref().is_some_and(|painted| {
                painted_offset(painted.origin, painted.line_height, origin, line_height)
                    .is_some_and(|offset| window.replay_paint(&painted.recording, offset))
            });
            if !replayed {
                let recording = window.record_paint(|window| {
                    line.draw(layout, row, layout.content_origin, invisible_display_ranges, window, cx);
                });
                cached.painted = recording.map(|recording| PaintedLine { recording, origin, line_height });
            }
        }
        self.editor.update(cx, |editor, _| editor.line_cache = cache);
    }
}

#[cfg(test)]
mod tests {
    use gpui::point;
    use gpui::px;

    use super::LineStyle;
    use super::RowCache;
    use crate::EditorStyle;

    fn cache(rows: &[u32]) -> RowCache<u32> {
        let mut cache = RowCache::default();
        cache.rows.extend(rows.iter().map(|row| (*row, *row)));
        cache
    }

    #[test]
    fn missing_groups_uncached_rows_into_runs() {
        let any = |_: u32, _: &u32| true;
        assert_eq!(cache(&[]).missing(3..6, any), vec![3..6]);
        assert_eq!(cache(&[3, 4, 5]).missing(3..6, any), Vec::<std::ops::Range<u32>>::new());
        assert_eq!(cache(&[4, 7]).missing(2..9, any), vec![2..4, 5..7, 8..9]);
    }

    #[test]
    fn missing_counts_unusable_rows() {
        let odd = |row: u32, cached: &u32| {
            assert_eq!(row, *cached);
            row % 2 == 1
        };
        assert_eq!(cache(&[3, 4, 5, 6]).missing(3..7, odd), vec![4..5, 6..7]);
    }

    #[test]
    fn retain_near_drops_rows_beyond_the_margin() {
        let mut cache = cache(&[0, 5, 10, 20, 31, 40]);
        cache.retain_near(20..30, 10);
        let mut kept: Vec<u32> = cache.rows.keys().copied().collect();
        kept.sort_unstable();
        assert_eq!(kept, vec![10, 20, 31]);
    }

    #[test]
    fn painted_offset_is_vertical_only() {
        let offset = |from: (f32, f32), to: (f32, f32), line_height: f32| {
            super::painted_offset(point(px(from.0), px(from.1)), px(20.), point(px(to.0), px(to.1)), px(line_height))
        };
        assert_eq!(offset((10., 100.), (10., 100.), 20.), Some(point(px(0.), px(0.))));
        assert_eq!(offset((10., 100.), (10., 40.5), 20.), Some(point(px(0.), px(-59.5))));
        // A horizontal scroll changes which glyphs are clipped away.
        assert_eq!(offset((10., 100.), (4., 100.), 20.), None);
        assert_eq!(offset((10., 100.), (10., 100.), 22.), None);
    }

    #[test]
    fn line_style_matches_what_rows_are_laid_out_from() {
        let style = EditorStyle::default();
        let recorded = LineStyle::new(&style, px(14.), None);
        assert!(recorded.matches(&style, px(14.), None));
        assert!(!recorded.matches(&style, px(15.), None));
        assert!(!recorded.matches(&style, px(14.), Some(gpui::hsla(0., 1., 0.5, 1.))));

        let mut colored = style.clone();
        colored.text.color = gpui::hsla(0., 1., 0.5, 1.);
        assert!(!recorded.matches(&colored, px(14.), None));

        let mut underlined = style.clone();
        underlined.show_underlines = !style.show_underlines;
        assert!(!recorded.matches(&underlined, px(14.), None));

        // Colors that don't reach a laid-out row leave it valid.
        let mut bordered = style;
        bordered.border = gpui::hsla(0., 1., 0.5, 1.);
        assert!(recorded.matches(&bordered, px(14.), None));
    }
}
