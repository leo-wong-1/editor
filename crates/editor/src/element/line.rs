use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::iter::Peekable;
use std::mem;
use std::ops::Deref;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::AnyElement;
use gpui::App;
use gpui::AvailableSpace;
use gpui::Bounds;
use gpui::Font;
use gpui::FontId;
use gpui::HighlightStyle;
use gpui::Hsla;
use gpui::Pixels;
use gpui::ScaledPixels;
use gpui::ShapedGlyph;
use gpui::ShapedLine;
use gpui::SharedString;
use gpui::Size;
use gpui::TextAlign;
use gpui::TextRun;
use gpui::TextStyle;
use gpui::UnderlineStyle;
use gpui::Window;
use gpui::point;
use gpui::px;
use gpui::size;
use gpui::underline_y_offset;
use smallvec::SmallVec;
use smallvec::smallvec;
use ui::utils::ensure_highlight_contrast;
use ui::utils::spotlight_highlights;

use super::EditorLayout;
use super::MINIMAP_BLOCK_HEIGHT;
use super::MINIMAP_BLOCK_OPACITY;
use crate::ChunkRendererContext;
use crate::ChunkReplacement;
use crate::DisplayPoint;
use crate::DisplayRow;
use crate::EditorMode;
use crate::EditorStyle;
use crate::RowExt as _;
use crate::display_map::ChunkRendererId;
use crate::display_map::HighlightedChunk;
use crate::scroll::ScrollOffset;
use crate::scroll::ScrollPixelOffset;

/// What a row is laid out to from its chunks and style alone. Shared with the
/// row cache ([`super::line_cache::LineCache`]), so nothing here changes after layout.
#[derive(Debug)]
pub(crate) struct LineContent {
    pub(super) fragments: SmallVec<[LineFragment; 1]>,
    invisibles: Vec<Invisible>,
    diagnostic_underline_severity_ranges: Vec<(Range<usize>, lsp_types::DiagnosticSeverity)>,
    pub(super) len: usize,
    pub(crate) width: Pixels,
    pub(super) font_size: Pixels,
}

/// A laid-out row with what one frame adds to it.
pub(crate) struct LineWithInvisibles {
    content: Rc<LineContent>,
    /// The rendered elements of the `Element` fragments, in order; prepaint takes them.
    elements: SmallVec<[AnyElement; 1]>,
    point_diagnostics: Vec<PointDiagnostic>,
}

impl Deref for LineWithInvisibles {
    type Target = LineContent;

    fn deref(&self) -> &LineContent {
        &self.content
    }
}

impl fmt::Debug for LineWithInvisibles {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.content.fmt(f)
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "Text is the common variant; boxing it would allocate per line per frame"
)]
pub(super) enum LineFragment {
    Text(ShapedLine),
    Element { id: ChunkRendererId, size: Size<Pixels>, len: usize },
}

impl fmt::Debug for LineFragment {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            LineFragment::Text(line) => f.debug_tuple("Text").field(line).finish(),
            LineFragment::Element { size, len, .. } => {
                f.debug_struct("Element").field("size", size).field("len", len).finish()
            }
        }
    }
}

/// Minimap text is too small to read, so it's laid out on a monospace grid
/// without shaping and painted as blocks (see `LineWithInvisibles::draw`).
fn shape_editor_line(
    text: SharedString,
    font_size: Pixels,
    runs: &[TextRun],
    editor_mode: &EditorMode,
    window: &Window,
) -> ShapedLine {
    if editor_mode.is_minimap() {
        window.text_system().layout_monospace_line(text, font_size, runs)
    } else {
        window.text_system().shape_line(text, font_size, runs, None)
    }
}

/// Text over a highlight fill keeps its contrast; with `spotlight` highlighted text takes that color
/// while the rest fades.
fn line_text_runs<'a>(
    styles: &'a [TextRun],
    segments: &[(Range<usize>, Hsla)],
    start: usize,
    spotlight: Option<Hsla>,
) -> Cow<'a, [TextRun]> {
    let min_contrast = theme::contrast::MINIMUM_CONTRAST;
    if let Some(color) = spotlight {
        Cow::Owned(spotlight_highlights(styles, segments, color, min_contrast, start))
    } else if segments.is_empty() {
        Cow::Borrowed(styles)
    } else {
        Cow::Owned(ensure_highlight_contrast(styles, segments, min_contrast, start))
    }
}

/// Same as `text_style.clone().highlight(highlight).to_run(len)` without cloning the style per chunk.
fn highlighted_run(text_style: &TextStyle, font: &Font, highlight: Option<HighlightStyle>, len: usize) -> TextRun {
    let mut run = TextRun {
        len,
        font: font.clone(),
        color: text_style.color,
        background_color: text_style.background_color,
        underline: text_style.underline,
        strikethrough: text_style.strikethrough,
    };
    let Some(highlight) = highlight else {
        return run;
    };
    if let Some(weight) = highlight.font_weight {
        run.font.weight = weight;
    }
    if let Some(style) = highlight.font_style {
        run.font.style = style;
    }
    if let Some(color) = highlight.color {
        run.color = run.color.blend(color);
    }
    if let Some(factor) = highlight.fade_out {
        run.color.fade_out(factor);
    }
    run.background_color = highlight.background_color.or(run.background_color);
    run.underline = highlight.underline.or(run.underline);
    run.strikethrough = highlight.strikethrough.or(run.strikethrough);
    run
}

fn shaped_text_width(
    text: &str,
    ellipsis: &SharedString,
    text_style: &TextStyle,
    font_size: Pixels,
    window: &Window,
) -> Pixels {
    let chunk = if text == ellipsis.as_ref() { ellipsis.clone() } else { SharedString::from(Arc::from(text)) };
    window.text_system().shape_line(chunk, font_size, &[text_style.to_run(text.len())], None).width
}

fn push_invisibles(
    invisibles: &mut Vec<Invisible>,
    line_chunk: &str,
    line_byte_offset: usize,
    is_tab: bool,
    is_soft_wrapped: bool,
    non_whitespace_added: &mut bool,
) {
    if is_tab {
        if *non_whitespace_added || !is_soft_wrapped {
            invisibles.push(Invisible::Tab {
                line_start_offset: line_byte_offset,
                line_end_offset: line_byte_offset + line_chunk.len(),
            });
        }
        return;
    }
    invisibles.extend(line_chunk.char_indices().filter_map(|(index, c)| {
        let is_whitespace = c.is_whitespace();
        *non_whitespace_added |= !is_whitespace;
        (is_whitespace && (*non_whitespace_added || !is_soft_wrapped)).then(|| Invisible::Whitespace {
            line_start_offset: line_byte_offset + index,
            line_end_offset: line_byte_offset + index + c.len_utf8(),
        })
    }));
}

impl LineContent {
    fn is_cacheable(&self) -> bool {
        self.fragments.iter().all(|fragment| matches!(fragment, LineFragment::Text(_)))
    }
}

impl LineWithInvisibles {
    pub(super) fn from_chunks<'a>(
        chunks: impl Iterator<Item = HighlightedChunk<'a>>,
        editor_style: &EditorStyle,
        max_line_len: usize,
        max_line_count: usize,
        editor_mode: &EditorMode,
        is_row_soft_wrapped: impl Copy + Fn(usize) -> bool,
        bg_segments_per_row: &[Vec<(Range<usize>, Hsla)>],
        spotlight: Option<Hsla>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Self> {
        let text_style = &editor_style.text;
        let mut layouts = Vec::with_capacity(max_line_count);
        let mut fragments: SmallVec<[LineFragment; 1]> = SmallVec::new();
        let mut elements: SmallVec<[AnyElement; 1]> = SmallVec::new();
        let mut line = String::new();
        // Unlike `line`, not cleared when flushing for mid-line inlays/replacements, so invisible marker offsets
        // stay correct.
        let mut line_byte_offset: usize = 0;
        let mut invisibles = Vec::new();
        let mut diagnostic_underline_severity_ranges = Vec::new();
        let mut width = Pixels::ZERO;
        let mut len = 0;
        let mut styles = Vec::new();
        let mut non_whitespace_added = false;
        let mut row = 0;
        let mut line_exceeded_max_len = false;
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let font = text_style.font();

        let ellipsis = SharedString::from("⋯");

        for highlighted_chunk in chunks.chain([HighlightedChunk {
            text: "\n",
            style: None,
            diagnostic_underline_severity: None,
            is_tab: false,
            is_inlay: false,
            replacement: None,
        }]) {
            if let Some(replacement) = highlighted_chunk.replacement {
                if line_exceeded_max_len {
                    continue;
                }

                if len + line.len() + highlighted_chunk.text.len() > max_line_len {
                    line_exceeded_max_len = true;
                    continue;
                }

                if !line.is_empty() {
                    let segments = bg_segments_per_row.get(row).map_or(&[][..], |v| &**v);
                    let text_runs = line_text_runs(&styles, segments, len, spotlight);
                    let shaped_line =
                        shape_editor_line(line.as_str().into(), font_size, &text_runs, editor_mode, window);
                    width += shaped_line.width;
                    len += shaped_line.len;

                    fragments.push(LineFragment::Text(shaped_line));
                    line.clear();
                    styles.clear();
                }

                match replacement {
                    ChunkReplacement::Renderer(renderer) => {
                        let available_width = if renderer.constrain_width {
                            AvailableSpace::Definite(shaped_text_width(
                                highlighted_chunk.text,
                                &ellipsis,
                                text_style,
                                font_size,
                                window,
                            ))
                        } else {
                            AvailableSpace::MinContent
                        };

                        let mut element = (renderer.render)(&mut ChunkRendererContext { context: cx });
                        let line_height = text_style.line_height_in_pixels(window.rem_size());
                        let size = element.layout_as_root(
                            size(available_width, AvailableSpace::Definite(line_height)),
                            window,
                            cx,
                        );

                        width += size.width;
                        len += highlighted_chunk.text.len();
                        line_byte_offset += highlighted_chunk.text.len();
                        fragments.push(LineFragment::Element {
                            id: renderer.id,
                            size,
                            len: highlighted_chunk.text.len(),
                        });
                        elements.push(element);
                    }
                    ChunkReplacement::Str(x) => {
                        let run = highlighted_run(text_style, &font, highlighted_chunk.style, x.len());

                        let line_layout = shape_editor_line(x, font_size, &[run], editor_mode, window)
                            .with_len(highlighted_chunk.text.len());

                        if let Some(severity) = highlighted_chunk.diagnostic_underline_severity {
                            diagnostic_underline_severity_ranges
                                .push((line_byte_offset..line_byte_offset + highlighted_chunk.text.len(), severity));
                        }
                        width += line_layout.width;
                        len += highlighted_chunk.text.len();
                        line_byte_offset += highlighted_chunk.text.len();
                        fragments.push(LineFragment::Text(line_layout));
                    }
                }
            } else {
                for (ix, mut line_chunk) in highlighted_chunk.text.split('\n').enumerate() {
                    if ix > 0 {
                        let segments = bg_segments_per_row.get(row).map_or(&[][..], |v| &**v);
                        let text_runs = line_text_runs(&styles, segments, len, spotlight);
                        let shaped_line =
                            shape_editor_line(line.as_str().into(), font_size, &text_runs, editor_mode, window);
                        width += shaped_line.width;
                        len += shaped_line.len;

                        fragments.push(LineFragment::Text(shaped_line));
                        layouts.push(Self {
                            content: Rc::new(LineContent {
                                width: mem::take(&mut width),
                                len: mem::take(&mut len),
                                fragments: mem::take(&mut fragments),
                                invisibles: mem::take(&mut invisibles),
                                diagnostic_underline_severity_ranges: mem::take(
                                    &mut diagnostic_underline_severity_ranges,
                                ),
                                font_size,
                            }),
                            elements: mem::take(&mut elements),
                            point_diagnostics: Vec::new(),
                        });

                        line.clear();
                        line_byte_offset = 0;
                        styles.clear();
                        row += 1;
                        line_exceeded_max_len = false;
                        non_whitespace_added = false;
                    }
                    if ix > 0 && row == max_line_count {
                        return layouts;
                    }

                    if line_chunk.is_empty() || line_exceeded_max_len {
                        continue;
                    }
                    let current_line_len = len + line.len();
                    if current_line_len + line_chunk.len() > max_line_len {
                        line_chunk = &line_chunk[..line_chunk.floor_char_boundary(max_line_len - current_line_len)];
                        line_exceeded_max_len = true;
                    }

                    if line_chunk.is_empty() {
                        continue;
                    }

                    styles.push(highlighted_run(text_style, &font, highlighted_chunk.style, line_chunk.len()));

                    if let Some(severity) = highlighted_chunk.diagnostic_underline_severity {
                        diagnostic_underline_severity_ranges
                            .push((line_byte_offset..line_byte_offset + line_chunk.len(), severity));
                    }

                    if editor_mode.is_full() && !highlighted_chunk.is_inlay {
                        // Line wrap pads its contents with fake whitespaces,
                        // avoid printing them
                        push_invisibles(
                            &mut invisibles,
                            line_chunk,
                            line_byte_offset,
                            highlighted_chunk.is_tab,
                            is_row_soft_wrapped(row),
                            &mut non_whitespace_added,
                        );
                    }

                    line.push_str(line_chunk);
                    line_byte_offset += line_chunk.len();
                }
            }
        }

        layouts
    }

    /// A line of one shaped fragment, as the placeholder of an empty editor is.
    pub(super) fn from_shaped(line: ShapedLine, font_size: Pixels) -> LineWithInvisibles {
        Self::from_content(Rc::new(LineContent {
            width: line.width,
            len: line.len,
            fragments: smallvec![LineFragment::Text(line)],
            invisibles: Vec::new(),
            diagnostic_underline_severity_ranges: Vec::new(),
            font_size,
        }))
    }

    /// A line over content laid out earlier, which [`Self::cacheable_content`] gave: it holds no
    /// rendered elements.
    pub(super) fn from_content(content: Rc<LineContent>) -> LineWithInvisibles {
        LineWithInvisibles { content, elements: SmallVec::new(), point_diagnostics: Vec::new() }
    }

    /// Whether the line is laid out from this very content.
    pub(super) fn has_content(&self, content: &Rc<LineContent>) -> bool {
        Rc::ptr_eq(&self.content, content)
    }

    /// The content to keep for later frames, unless the line holds rendered
    /// elements: those are rendered anew in every frame.
    pub(super) fn cacheable_content(&self) -> Option<Rc<LineContent>> {
        self.content.is_cacheable().then(|| Rc::clone(&self.content))
    }

    pub(super) fn add_point_diagnostic(&mut self, point_diagnostic: PointDiagnostic) {
        if let Some(existing) =
            self.point_diagnostics.iter_mut().find(|existing| existing.column == point_diagnostic.column)
        {
            if point_diagnostic.severity < existing.severity {
                *existing = point_diagnostic;
            }
        } else {
            self.point_diagnostics.push(point_diagnostic);
        }
    }

    /// Takes text runs and non-overlapping left-to-right background ranges with color.
    /// Returns new text runs with adjusted contrast as per background ranges.
    pub(super) fn prepaint(
        &mut self,
        line_height: Pixels,
        scroll_position: gpui::Point<ScrollOffset>,
        scroll_pixel_position: gpui::Point<ScrollPixelOffset>,
        row: DisplayRow,
        content_origin: gpui::Point<Pixels>,
        text_align: TextAlign,
        content_width: Pixels,
        line_elements: &mut SmallVec<[AnyElement; 1]>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let line_y = f32::from(line_height) * Pixels::from(row.as_f64() - scroll_position.y);
        let mut fragment_origin = content_origin
            + point(self.alignment_offset(text_align, content_width) - Pixels::from(scroll_pixel_position.x), line_y);
        let mut elements = mem::take(&mut self.elements).into_iter();
        for fragment in &self.content.fragments {
            match fragment {
                LineFragment::Text(line) => {
                    fragment_origin.x += line.width;
                }
                LineFragment::Element { size, .. } => {
                    let mut element = elements.next().expect("you can't prepaint LineWithInvisibles twice");

                    // Center the element vertically within the line.
                    let mut element_origin = fragment_origin;
                    element_origin.y += (line_height - size.height) / 2.;
                    element.prepaint_at(element_origin, window, cx);
                    line_elements.push(element);

                    fragment_origin.x += size.width;
                }
            }
        }
    }

    /// Where the row's text starts. The row sits on a whole device pixel, as
    /// the quads around it do, so a painted row can be replayed after a scroll.
    pub(super) fn origin(
        &self,
        layout: &EditorLayout,
        row: DisplayRow,
        content_origin: gpui::Point<Pixels>,
        window: &Window,
    ) -> gpui::Point<Pixels> {
        let line_y = layout.position_map.line_height * (row.as_f64() - layout.position_map.scroll_position.y) as f32;
        point(
            content_origin.x + self.alignment_offset(layout.text_align, layout.content_width)
                - Pixels::from(layout.position_map.scroll_pixel_position.x),
            window.pixel_snap(content_origin.y + line_y),
        )
    }

    /// Whitespace is only drawn inside selections.
    fn draws_invisibles(&self, selection_ranges: &[Range<DisplayPoint>], row: DisplayRow) -> bool {
        !self.invisibles.is_empty() && row_in_ranges(selection_ranges, row)
    }

    /// Whether [`Self::draw`] paints nothing but the row's own text, which then
    /// depends only on the row's content, its origin and the line height.
    pub(super) fn draws_only_text(&self, selection_ranges: &[Range<DisplayPoint>], row: DisplayRow) -> bool {
        self.point_diagnostics.is_empty() && !self.draws_invisibles(selection_ranges, row)
    }

    pub(super) fn draw(
        &self,
        layout: &EditorLayout,
        row: DisplayRow,
        content_origin: gpui::Point<Pixels>,
        selection_ranges: &[Range<DisplayPoint>],
        window: &mut Window,
        cx: &mut App,
    ) {
        let line_height = layout.position_map.line_height;
        let line_origin = self.origin(layout, row, content_origin, window);
        let mut fragment_origin = line_origin;
        let mut points = self
            .point_diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.column as usize <= self.len)
            .collect::<SmallVec<[_; 4]>>();
        points.sort_unstable_by_key(|diagnostic| diagnostic.column);
        let has_points = !points.is_empty();
        let mut points = points.into_iter().peekable();
        let mut underlines = SmallVec::<[DiagnosticUnderline; 4]>::new();
        let mut diagnostic_ranges = self.diagnostic_underline_severity_ranges.iter().peekable();
        let mut fragment_start = 0;
        let mut end_underline_offset = layout.point_diagnostic_underline_offset;

        for fragment in &self.fragments {
            let (fragment_len, fragment_width, line) = match fragment {
                LineFragment::Text(line) if layout.mode.is_minimap() => {
                    let block_top = fragment_origin.y + line_height * (1. - MINIMAP_BLOCK_HEIGHT) / 2.;
                    line.paint_blocks(
                        point(fragment_origin.x, block_top),
                        line_height * MINIMAP_BLOCK_HEIGHT,
                        MINIMAP_BLOCK_OPACITY,
                        window,
                    );
                    (line.len(), line.width, Some(line))
                }
                LineFragment::Text(line) if has_points => {
                    let mut glyphs = line.runs.iter().flat_map(|run| &run.glyphs).peekable();
                    let result = line.paint_with_underline_handler(
                        fragment_origin,
                        line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                        |range, origin, width, style, window| {
                            let bounds = window.underline_bounds(origin, width, style);
                            if bounds.is_empty() {
                                return;
                            }
                            let source_range = if line.text.len() == line.len() {
                                fragment_start + range.start..fragment_start + range.end
                            } else {
                                fragment_start..fragment_start + line.len()
                            };
                            if source_range.is_empty() {
                                window.paint_underline(origin, width, style);
                                return;
                            }
                            let mut start = source_range.start;
                            let mut span_start = bounds.left();
                            while start < source_range.end {
                                while diagnostic_ranges.peek().is_some_and(|(range, _)| range.end <= start) {
                                    diagnostic_ranges.next();
                                }
                                let (end, severity) = match diagnostic_ranges.peek().copied() {
                                    Some((range, severity)) if range.start <= start => {
                                        (range.end.min(source_range.end), Some(*severity))
                                    }
                                    Some((range, _)) => (range.start.min(source_range.end), None),
                                    None => (source_range.end, None),
                                };
                                let span_end = if end == source_range.end {
                                    bounds.right()
                                } else {
                                    let glyph = skip_glyphs_before(&mut glyphs, end - fragment_start);
                                    let x = fragment_origin.x + glyph.map_or(line.width, |glyph| glyph.position.x);
                                    window
                                        .underline_bounds(point(x, origin.y), Pixels::ZERO, style)
                                        .left()
                                        .clamp(span_start, bounds.right())
                                };
                                if span_start < span_end
                                    && let Some(severity) = severity
                                {
                                    underlines.push(DiagnosticUnderline {
                                        origin,
                                        width,
                                        style: *style,
                                        bounds,
                                        span: span_start..span_end,
                                        severity,
                                        is_point: false,
                                    });
                                } else if span_start < span_end {
                                    window.paint_underline_with_exclusions(
                                        origin,
                                        width,
                                        style,
                                        &[bounds.left()..span_start, span_end..bounds.right()],
                                    );
                                }
                                start = end;
                                span_start = span_end;
                            }
                        },
                    );
                    if let Err(error) = result {
                        log::error!("{error:#}");
                    }
                    (line.len(), line.width, Some(line))
                }
                LineFragment::Text(line) => {
                    if let Err(error) = line.paint(fragment_origin, line_height, TextAlign::Left, None, window, cx) {
                        log::error!("{error:#}");
                    }
                    (line.len(), line.width, Some(line))
                }
                LineFragment::Element { size, len, .. } => (*len, size.width, None),
            };
            let fragment_end = fragment_start + fragment_len;
            if has_points {
                let mut glyphs = line.into_iter().flat_map(|line| &line.runs).flat_map(|run| &run.glyphs).peekable();
                let has_glyphs = glyphs.peek().is_some();
                let underline_offset =
                    line.filter(|_| has_glyphs).map_or(layout.point_diagnostic_underline_offset, |line| {
                        underline_y_offset(line_height, line.ascent, line.descent)
                    });
                if fragment_len > 0 || fragment_width != Pixels::ZERO || has_glyphs {
                    end_underline_offset = underline_offset;
                }
                while points.peek().is_some_and(|diagnostic| (diagnostic.column as usize) < fragment_end) {
                    let Some(diagnostic) = points.next() else {
                        break;
                    };
                    let index = diagnostic.column as usize - fragment_start;
                    let index = if line.is_some_and(|line| line.text.len() != line.len()) { 0 } else { index };
                    let glyph = skip_glyphs_before(&mut glyphs, index);
                    let x = line.map_or(Pixels::ZERO, |line| glyph.map_or(line.width, |glyph| glyph.position.x));
                    underlines.push(DiagnosticUnderline::point(
                        diagnostic,
                        fragment_origin + point(x, underline_offset),
                        layout.position_map.em_advance,
                        window,
                    ));
                }
            }
            fragment_origin.x += fragment_width;
            fragment_start = fragment_end;
        }
        for diagnostic in points {
            underlines.push(DiagnosticUnderline::point(
                diagnostic,
                fragment_origin + point(Pixels::ZERO, end_underline_offset),
                layout.position_map.em_advance,
                window,
            ));
        }

        self.draw_invisibles(selection_ranges, layout, line_origin, row, line_height, window, cx);
        DiagnosticUnderline::paint_all(&underlines, window);
    }

    pub(super) fn draw_background(
        &self,
        layout: &EditorLayout,
        row: DisplayRow,
        content_origin: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let line_height = layout.position_map.line_height;
        let line_y = line_height * (row.as_f64() - layout.position_map.scroll_position.y) as f32;

        let mut fragment_origin = content_origin
            + point(
                self.alignment_offset(layout.text_align, layout.content_width)
                    - Pixels::from(layout.position_map.scroll_pixel_position.x),
                line_y,
            );

        for fragment in &self.fragments {
            match fragment {
                LineFragment::Text(line) => {
                    if let Err(error) =
                        line.paint_background(fragment_origin, line_height, TextAlign::Left, None, window, cx)
                    {
                        log::error!("{error:#}");
                    }
                    fragment_origin.x += line.width;
                }
                LineFragment::Element { size, .. } => {
                    fragment_origin.x += size.width;
                }
            }
        }
    }

    fn draw_invisibles(
        &self,
        selection_ranges: &[Range<DisplayPoint>],
        layout: &EditorLayout,
        line_origin: gpui::Point<Pixels>,
        row: DisplayRow,
        line_height: Pixels,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.draws_invisibles(selection_ranges, row) {
            return;
        }
        for invisible in &self.invisibles {
            let (token_offset, token_end_offset, invisible_symbol) = match invisible {
                Invisible::Tab { line_start_offset, line_end_offset } => {
                    (*line_start_offset, *line_end_offset, &layout.tab_invisible)
                }
                Invisible::Whitespace { line_start_offset, line_end_offset } => {
                    (*line_start_offset, *line_end_offset, &layout.space_invisible)
                }
            };
            let invisible_point = DisplayPoint::new(row, token_offset as u32);
            if !selection_ranges.iter().any(|region| region.start <= invisible_point && invisible_point < region.end) {
                continue;
            }

            let token_x = self.x_for_index(token_offset);
            // Center the marker inside the actual glyph's width so it lines up with
            // proportional fonts instead of assuming a monospace `em_width` cell.
            let glyph_width = (self.x_for_index(token_end_offset) - token_x).max(Pixels::ZERO);
            let invisible_offset = (glyph_width - invisible_symbol.width).max(Pixels::ZERO) / 2.0;
            let origin = line_origin + point(token_x + invisible_offset, Pixels::ZERO);
            if let Err(error) = invisible_symbol.paint(origin, line_height, TextAlign::Left, None, window, cx) {
                log::error!("{error:#}");
            }
        }
    }

    pub(crate) fn x_for_index(&self, index: usize) -> Pixels {
        let mut fragment_start_x = Pixels::ZERO;
        let mut fragment_start_index = 0;

        for fragment in &self.fragments {
            match fragment {
                LineFragment::Text(shaped_line) => {
                    let fragment_end_index = fragment_start_index + shaped_line.len;
                    if index < fragment_end_index {
                        return fragment_start_x + shaped_line.x_for_index(index - fragment_start_index);
                    }
                    fragment_start_x += shaped_line.width;
                    fragment_start_index = fragment_end_index;
                }
                LineFragment::Element { len, size, .. } => {
                    let fragment_end_index = fragment_start_index + len;
                    if index < fragment_end_index {
                        return fragment_start_x;
                    }
                    fragment_start_x += size.width;
                    fragment_start_index = fragment_end_index;
                }
            }
        }

        fragment_start_x
    }

    pub(crate) fn index_for_x(&self, x: Pixels) -> Option<usize> {
        let mut fragment_start_x = Pixels::ZERO;
        let mut fragment_start_index = 0;

        for fragment in &self.fragments {
            match fragment {
                LineFragment::Text(shaped_line) => {
                    let fragment_end_x = fragment_start_x + shaped_line.width;
                    if x < fragment_end_x {
                        return Some(fragment_start_index + shaped_line.index_for_x(x - fragment_start_x)?);
                    }
                    fragment_start_x = fragment_end_x;
                    fragment_start_index += shaped_line.len;
                }
                LineFragment::Element { len, size, .. } => {
                    let fragment_end_x = fragment_start_x + size.width;
                    if x < fragment_end_x {
                        return Some(fragment_start_index);
                    }
                    fragment_start_index += len;
                    fragment_start_x = fragment_end_x;
                }
            }
        }

        None
    }

    pub(crate) fn font_id_for_index(&self, index: usize) -> Option<FontId> {
        let mut fragment_start_index = 0;

        for fragment in &self.fragments {
            match fragment {
                LineFragment::Text(shaped_line) => {
                    let fragment_end_index = fragment_start_index + shaped_line.len;
                    if index < fragment_end_index {
                        return shaped_line.font_id_for_index(index - fragment_start_index);
                    }
                    fragment_start_index = fragment_end_index;
                }
                LineFragment::Element { len, .. } => {
                    let fragment_end_index = fragment_start_index + len;
                    if index < fragment_end_index {
                        return None;
                    }
                    fragment_start_index = fragment_end_index;
                }
            }
        }

        None
    }

    pub(crate) fn alignment_offset(&self, text_align: TextAlign, content_width: Pixels) -> Pixels {
        let free_width = (content_width - self.width).max(Pixels::ZERO);
        match text_align {
            TextAlign::Left => px(0.0),
            TextAlign::Center => free_width / 2.0,
            TextAlign::Right => free_width,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Invisible {
    /// Rendered as spaces up to the next tab stop, so both offsets are needed for adjacency checks.
    Tab { line_start_offset: usize, line_end_offset: usize },
    /// Any Unicode whitespace; both offsets account for multi-byte characters such as U+00A0.
    Whitespace { line_start_offset: usize, line_end_offset: usize },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PointDiagnostic {
    pub(super) column: u32,
    pub(super) underline: UnderlineStyle,
    pub(super) severity: lsp_types::DiagnosticSeverity,
}

struct DiagnosticUnderline {
    origin: gpui::Point<Pixels>,
    width: Pixels,
    style: UnderlineStyle,
    bounds: Bounds<ScaledPixels>,
    span: Range<ScaledPixels>,
    severity: lsp_types::DiagnosticSeverity,
    is_point: bool,
}

impl DiagnosticUnderline {
    fn point(diagnostic: &PointDiagnostic, origin: gpui::Point<Pixels>, width: Pixels, window: &Window) -> Self {
        let bounds = window.underline_bounds(origin, width, &diagnostic.underline);
        Self {
            origin,
            width,
            style: diagnostic.underline,
            bounds,
            span: bounds.left()..bounds.right(),
            severity: diagnostic.severity,
            is_point: true,
        }
    }

    fn paint(&self, span: Range<ScaledPixels>, window: &mut Window) {
        window.paint_underline_with_exclusions(
            self.origin,
            self.width,
            &self.style,
            &[self.bounds.left()..span.start, span.end..self.bounds.right()],
        );
    }

    fn paint_all(underlines: &[Self], window: &mut Window) {
        if underlines.is_empty() {
            return;
        }
        let mask = window.content_mask().bounds;
        let scale = window.scale_factor();
        let left = ScaledPixels((f32::from(mask.left()) * scale).floor());
        let top = ScaledPixels((f32::from(mask.top()) * scale).floor());
        let right = ScaledPixels((f32::from(mask.right()) * scale).ceil()).max(left);
        let bottom = ScaledPixels((f32::from(mask.bottom()) * scale).ceil()).max(top);
        let mask = Bounds::from_corners(point(left, top), point(right, bottom));
        let mut events = SmallVec::<[_; 8]>::new();
        for (index, underline) in underlines.iter().enumerate() {
            let bounds = underline.bounds.intersect(&mask);
            let start = underline.span.start.max(bounds.left());
            let end = underline.span.end.min(bounds.right());
            if !bounds.is_empty() && start < end {
                events.push((start, true, index));
                events.push((end, false, index));
            }
        }
        events.sort_unstable();

        let mut active = BTreeSet::new();
        let mut previous = None;
        let mut visible: Option<(usize, Range<ScaledPixels>)> = None;
        for (position, is_start, index) in events {
            if let Some(start) = previous
                && start < position
                && let Some(&(_, _, winner)) = active.first()
            {
                if let Some((current, span)) = visible.as_mut()
                    && *current == winner
                    && span.end == start
                {
                    span.end = position;
                } else {
                    if let Some((current, span)) = visible.take() {
                        underlines[current].paint(span, window);
                    }
                    visible = Some((winner, start..position));
                }
            }
            let underline = &underlines[index];
            let key = (underline.severity, underline.is_point, index);
            if is_start {
                active.insert(key);
            } else {
                active.remove(&key);
            }
            previous = Some(position);
        }
        if let Some((winner, span)) = visible {
            underlines[winner].paint(span, window);
        }
    }
}

/// Advances past glyphs before byte `index` and returns the first glyph at or after it.
fn skip_glyphs_before<'a>(
    glyphs: &mut Peekable<impl Iterator<Item = &'a ShapedGlyph>>,
    index: usize,
) -> Option<&'a ShapedGlyph> {
    while glyphs.next_if(|glyph| glyph.index < index).is_some() {}
    glyphs.peek().copied()
}

/// Whether any of `ranges` touches `row`, so a line outside every selection skips its whitespace markers.
fn row_in_ranges(ranges: &[Range<DisplayPoint>], row: DisplayRow) -> bool {
    ranges.iter().any(|range| range.start.row() <= row && row <= range.end.row())
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::rc::Rc;

    use gpui::FontStyle;
    use gpui::FontWeight;
    use gpui::GlyphId;
    use gpui::HighlightStyle;
    use gpui::ShapedGlyph;
    use gpui::ShapedLine;
    use gpui::StrikethroughStyle;
    use gpui::TextAlign;
    use gpui::TextRun;
    use gpui::TextStyle;
    use gpui::UnderlineStyle;
    use gpui::font;
    use gpui::hsla;
    use gpui::point;
    use gpui::px;
    use gpui::size;
    use project::InlayId;
    use smallvec::SmallVec;
    use smallvec::smallvec;
    use ui::utils::SPOTLIGHT_DIM;

    use super::Invisible;
    use super::LineContent;
    use super::LineFragment;
    use super::LineWithInvisibles;
    use super::highlighted_run;
    use super::line_text_runs;
    use super::push_invisibles;
    use super::row_in_ranges;
    use super::skip_glyphs_before;
    use crate::DisplayPoint;
    use crate::DisplayRow;
    use crate::display_map::ChunkRendererId;

    #[test]
    fn shaped_line_content_is_cacheable_and_shared() {
        let line = LineWithInvisibles::from_shaped(ShapedLine::default(), px(14.));
        let content = line.cacheable_content().unwrap();
        assert!(line.has_content(&content));
        let again = LineWithInvisibles::from_content(Rc::clone(&content));
        assert!(again.has_content(&content));
        assert!(again.cacheable_content().is_some());
    }

    #[test]
    fn alignment_offset_starts_an_overflowing_line_at_the_content_origin() {
        let line = |width| LineWithInvisibles {
            content: Rc::new(LineContent {
                fragments: SmallVec::new(),
                invisibles: Vec::new(),
                diagnostic_underline_severity_ranges: Vec::new(),
                len: 0,
                width,
                font_size: px(14.),
            }),
            elements: SmallVec::new(),
            point_diagnostics: Vec::new(),
        };
        let content_width = px(100.);
        let offsets = |width| {
            [TextAlign::Left, TextAlign::Center, TextAlign::Right]
                .map(|align| line(width).alignment_offset(align, content_width))
        };
        assert_eq!(offsets(px(40.)), [px(0.), px(30.), px(60.)]);
        assert_eq!(offsets(px(100.)), [px(0.); 3]);
        assert_eq!(offsets(px(120.)), [px(0.); 3]);
    }

    #[test]
    fn line_with_a_rendered_element_is_not_cacheable() {
        let fragment = |id| LineFragment::Element { id, size: size(px(8.), px(14.)), len: 1 };
        let line = |fragments| LineWithInvisibles {
            content: Rc::new(LineContent {
                fragments,
                invisibles: Vec::new(),
                diagnostic_underline_severity_ranges: Vec::new(),
                len: 1,
                width: px(8.),
                font_size: px(14.),
            }),
            elements: SmallVec::new(),
            point_diagnostics: Vec::new(),
        };
        assert!(line(smallvec![fragment(ChunkRendererId::Inlay(InlayId::Hint(0)))]).cacheable_content().is_none());
        let mixed =
            smallvec![LineFragment::Text(ShapedLine::default()), fragment(ChunkRendererId::Inlay(InlayId::Color(1)))];
        assert!(line(mixed).cacheable_content().is_none());
    }

    #[test]
    fn highlighted_run_matches_a_highlighted_text_style() {
        let text_style = TextStyle {
            color: hsla(0.1, 0.5, 0.5, 1.),
            background_color: Some(hsla(0.2, 0.5, 0.5, 1.)),
            underline: Some(UnderlineStyle { thickness: px(1.), ..Default::default() }),
            ..Default::default()
        };
        let highlights = [
            HighlightStyle::default(),
            HighlightStyle { color: Some(hsla(0.6, 1., 0.5, 0.5)), ..Default::default() },
            HighlightStyle { color: Some(hsla(0.6, 1., 0.5, 1.)), fade_out: Some(0.4), ..Default::default() },
            HighlightStyle { fade_out: Some(0.4), ..Default::default() },
            HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                font_style: Some(FontStyle::Italic),
                background_color: Some(hsla(0.8, 1., 0.5, 1.)),
                underline: Some(UnderlineStyle { thickness: px(2.), wavy: true, ..Default::default() }),
                strikethrough: Some(StrikethroughStyle { thickness: px(1.), ..Default::default() }),
                ..Default::default()
            },
        ];
        let font = text_style.font();
        assert_eq!(highlighted_run(&text_style, &font, None, 3), text_style.to_run(3));
        for highlight in highlights {
            assert_eq!(
                highlighted_run(&text_style, &font, Some(highlight), 7),
                text_style.clone().highlight(highlight).to_run(7),
                "{highlight:?}"
            );
        }
    }

    #[test]
    fn row_in_ranges_matches_rows_a_selection_touches() {
        let ranges = [DisplayPoint::new(DisplayRow(2), 4)..DisplayPoint::new(DisplayRow(4), 1)];
        assert!(!row_in_ranges(&[], DisplayRow(0)));
        assert!(!row_in_ranges(&ranges, DisplayRow(1)));
        assert!(row_in_ranges(&ranges, DisplayRow(2)));
        assert!(row_in_ranges(&ranges, DisplayRow(3)));
        assert!(row_in_ranges(&ranges, DisplayRow(4)));
        assert!(!row_in_ranges(&ranges, DisplayRow(5)));
    }

    #[test]
    fn line_text_runs_spotlights_only_when_asked() {
        let text = hsla(0., 0., 0.9, 1.);
        let fill = hsla(0., 0., 0.2, 1.);
        let styles = [TextRun {
            len: 6,
            font: font("Helvetica"),
            color: text,
            background_color: None,
            underline: None,
            strikethrough: None,
        }];

        assert!(matches!(line_text_runs(&styles, &[], 0, None), Cow::Borrowed(_)));

        let colors = |runs: Cow<[TextRun]>| runs.iter().map(|run| (run.len, run.color)).collect::<Vec<_>>();
        assert_eq!(colors(line_text_runs(&styles, &[(2..4, fill)], 0, None)), [(2, text), (2, text), (2, text)]);
        let dim = text.opacity(SPOTLIGHT_DIM);
        let white = hsla(0., 0., 1., 1.);
        assert_eq!(colors(line_text_runs(&styles, &[(2..4, fill)], 0, Some(white))), [(2, dim), (2, white), (2, dim)]);
        assert_eq!(colors(line_text_runs(&styles, &[], 0, Some(white))), [(6, dim)]);
    }

    #[test]
    fn skip_glyphs_before_stops_at_first_glyph_at_or_after_index() {
        let glyphs = [0, 1, 3, 4].map(|index| ShapedGlyph {
            id: GlyphId(0),
            position: point(px(index as f32), px(0.)),
            index,
            is_emoji: false,
        });
        let mut iter = glyphs.iter().peekable();
        assert_eq!(skip_glyphs_before(&mut iter, 2).map(|glyph| glyph.index), Some(3));
        assert_eq!(skip_glyphs_before(&mut iter, 3).map(|glyph| glyph.index), Some(3));
        assert_eq!(skip_glyphs_before(&mut iter, 9).map(|glyph| glyph.index), None);
    }

    #[test]
    fn push_invisibles_skips_soft_wrap_padding() {
        let mut invisibles = Vec::new();
        let mut non_whitespace_added = false;
        push_invisibles(&mut invisibles, "  a\u{a0}", 4, false, true, &mut non_whitespace_added);
        assert!(non_whitespace_added);
        assert_eq!(invisibles, [Invisible::Whitespace { line_start_offset: 7, line_end_offset: 9 }]);

        invisibles.clear();
        push_invisibles(&mut invisibles, "\t", 2, true, true, &mut false);
        assert!(invisibles.is_empty());
        push_invisibles(&mut invisibles, "\t", 2, true, false, &mut false);
        assert_eq!(invisibles, [Invisible::Tab { line_start_offset: 2, line_end_offset: 3 }]);
    }
}
