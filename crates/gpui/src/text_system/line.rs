use std::ops::Range;
use std::sync::Arc;

use derive_more::Deref;
use derive_more::DerefMut;
use gpui_shared_string::SharedString;
use smallvec::SmallVec;

// lint: expect(module_cycle)
use crate::App;
use crate::Bounds;
use crate::Half as _;
use crate::Hsla;
use crate::LineLayout;
use crate::Pixels;
use crate::Point;
use crate::Result;
// lint: expect(module_cycle)
use crate::StrikethroughStyle;
// lint: expect(module_cycle)
use crate::TextAlign;
// lint: expect(module_cycle)
use crate::UnderlineStyle;
// lint: expect(module_cycle)
use crate::Window;
use crate::WrapBoundary;
use crate::WrappedLineLayout;
use crate::black;
// lint: expect(module_cycle)
use crate::fill;
use crate::point;
use crate::px;
use crate::size;
use crate::underline_y_offset;

/// Set the text decoration for a run of text.
#[derive(Debug, Clone)]
pub struct DecorationRun {
    /// The length of the run in utf-8 bytes.
    pub(crate) len: u32,

    /// The color for this run.
    pub(crate) color: Hsla,

    /// The background color for this run.
    pub(crate) background_color: Option<Hsla>,

    /// The underline style for this run.
    // lint: expect(module_cycle)
    pub(crate) underline: Option<UnderlineStyle>,

    /// The strikethrough style for this run.
    // lint: expect(module_cycle)
    pub(crate) strikethrough: Option<StrikethroughStyle>,
}

/// A line of text that has been shaped and decorated.
#[derive(Clone, Default, Debug, Deref, DerefMut)]
pub struct ShapedLine {
    #[deref]
    #[deref_mut]
    pub(crate) layout: Arc<LineLayout>,
    /// The text that was shaped for this line.
    pub text: SharedString,
    pub(crate) decoration_runs: SmallVec<[DecorationRun; 32]>,
}

impl ShapedLine {
    /// The length of the line in utf-8 bytes.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.layout.len
    }

    /// The width of the shaped line in pixels.
    ///
    /// This is the glyph advance width computed by the text shaping system and is useful for
    /// incrementally advancing a "pen" when painting multiple fragments on the same row.
    pub fn width(&self) -> Pixels {
        self.layout.width
    }

    /// Override the len, useful if you're rendering text a
    /// as text b (e.g. rendering invisibles).
    pub fn with_len(mut self, len: usize) -> Self {
        let layout = self.layout.as_ref();
        self.layout = Arc::new(LineLayout {
            font_size: layout.font_size,
            width: layout.width,
            ascent: layout.ascent,
            descent: layout.descent,
            runs: layout.runs.clone(),
            len,
        });
        self
    }

    /// Paint the line of text to the window.
    pub fn paint(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        // lint: expect(module_cycle)
        align: TextAlign,
        align_width: Option<Pixels>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    ) -> Result<()> {
        self.paint_with_underline_handler(
            origin,
            line_height,
            align,
            align_width,
            window,
            cx,
            // lint: expect(module_cycle)
            |_, origin, width, style, window| window.paint_underline(origin, width, style),
        )
    }

    /// Paint each run of non-whitespace characters as a solid block in its
    /// run's color, `height` tall from `origin`'s y. Meant for lines laid out
    /// with [`WindowTextSystem::layout_monospace_line`](crate::WindowTextSystem::layout_monospace_line).
    // lint: expect(module_cycle)
    pub fn paint_blocks(&self, origin: Point<Pixels>, height: Pixels, opacity: f32, window: &mut Window) {
        for (span, color) in self.block_spans() {
            let bounds = Bounds::new(point(origin.x + span.start, origin.y), size(span.end - span.start, height));
            // lint: expect(module_cycle)
            window.paint_quad(fill(bounds, color.opacity(opacity)));
        }
    }

    /// Horizontal extents and colors of the blocks [`ShapedLine::paint_blocks`] paints.
    fn block_spans(&self) -> SmallVec<[(Range<Pixels>, Hsla); 8]> {
        let mut spans = SmallVec::new();
        let mut glyphs = self.layout.runs.iter().flat_map(|run| &run.glyphs).peekable();
        let mut runs = self.decoration_runs.iter();
        let mut run_end = 0;
        let mut color = black();
        let mut open: Option<(Pixels, Hsla)> = None;
        for (index, character) in self.text.char_indices() {
            while glyphs.peek().is_some_and(|glyph| glyph.index < index) {
                glyphs.next();
            }
            let x = glyphs.peek().map_or(self.layout.width, |glyph| glyph.position.x);
            while index >= run_end
                && let Some(run) = runs.next()
            {
                run_end += run.len as usize;
                color = run.color;
            }
            let continues = !character.is_whitespace() && open.is_some_and(|(_, open_color)| open_color == color);
            if !continues {
                if let Some((start, open_color)) = open.take() {
                    spans.push((start..x, open_color));
                }
                if !character.is_whitespace() {
                    open = Some((x, color));
                }
            }
        }
        if let Some((start, open_color)) = open {
            spans.push((start..self.layout.width, open_color));
        }
        spans
    }

    /// Paint the line with a handler for each underline.
    pub fn paint_with_underline_handler(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        // lint: expect(module_cycle)
        align: TextAlign,
        align_width: Option<Pixels>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
        // lint: expect(module_cycle)
        mut paint_underline: impl FnMut(Range<usize>, Point<Pixels>, Pixels, &UnderlineStyle, &mut Window),
    ) -> Result<()> {
        // lint: expect(module_cycle)
        if cx.ui_snapshots_enabled() {
            // lint: expect(module_cycle)
            window.record_ui_text(
                &self.text,
                line_paint_bounds(origin, &self.layout, line_height, align, align_width, &[]),
            );
        }
        paint_line(
            origin,
            &self.layout,
            line_height,
            align,
            align_width,
            &self.decoration_runs,
            &[],
            window,
            cx,
            &mut paint_underline,
        )
    }

    /// Paint the background of the line to the window.
    pub fn paint_background(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        // lint: expect(module_cycle)
        align: TextAlign,
        align_width: Option<Pixels>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    ) -> Result<()> {
        paint_line_background(
            origin,
            &self.layout,
            line_height,
            align,
            align_width,
            &self.decoration_runs,
            &[],
            window,
            cx,
        )?;

        Ok(())
    }

    /// Split this shaped line at a byte index, returning `(prefix, suffix)`.
    ///
    /// - `prefix` contains glyphs for bytes `[0, byte_index)` with original positions.
    ///   Its width equals the x-advance up to the split point.
    /// - `suffix` contains glyphs for bytes `[byte_index, len)` with positions
    ///   shifted left so the first glyph starts at x=0, and byte indices rebased to 0.
    /// - Decoration runs are partitioned at the boundary; a run that straddles it is
    ///   split into two with adjusted lengths.
    /// - `font_size`, `ascent`, and `descent` are copied to both halves.
    pub fn split_at(&self, byte_index: usize) -> (ShapedLine, ShapedLine) {
        let (left_layout, right_layout) = self.layout.split_at(byte_index);

        // Partition decoration runs. A run straddling the boundary is split into two.
        let mut left_decorations = SmallVec::new();
        let mut right_decorations = SmallVec::new();
        let mut decoration_offset = 0_u32;
        let split_point = byte_index as u32;

        for decoration in &self.decoration_runs {
            let run_end = decoration_offset + decoration.len;

            if run_end <= split_point {
                left_decorations.push(decoration.clone());
            } else if decoration_offset >= split_point {
                right_decorations.push(decoration.clone());
            } else {
                let left_len = split_point - decoration_offset;
                let right_len = run_end - split_point;
                left_decorations.push(DecorationRun {
                    len: left_len,
                    color: decoration.color,
                    background_color: decoration.background_color,
                    underline: decoration.underline,
                    strikethrough: decoration.strikethrough,
                });
                right_decorations.push(DecorationRun {
                    len: right_len,
                    color: decoration.color,
                    background_color: decoration.background_color,
                    underline: decoration.underline,
                    strikethrough: decoration.strikethrough,
                });
            }

            decoration_offset = run_end;
        }

        // Split text
        let left_text =
            if byte_index == self.text.len() { self.text.clone() } else { SharedString::new(&self.text[..byte_index]) };
        let right_text = if byte_index == 0 { self.text.clone() } else { SharedString::new(&self.text[byte_index..]) };

        let left = ShapedLine { layout: Arc::new(left_layout), text: left_text, decoration_runs: left_decorations };

        let right = ShapedLine { layout: Arc::new(right_layout), text: right_text, decoration_runs: right_decorations };

        (left, right)
    }
}

impl LineLayout {
    /// Paint this layout to the window, using the given decoration runs to color
    /// glyphs and draw underlines and strikethroughs.
    ///
    /// This is a lower-level alternative to [`ShapedLine::paint`] for callers that
    /// hold a bare layout and track decorations themselves.
    pub fn paint(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        // lint: expect(module_cycle)
        align: TextAlign,
        align_width: Option<Pixels>,
        decoration_runs: &[DecorationRun],
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    ) -> Result<()> {
        paint_line(
            origin,
            self,
            line_height,
            align,
            align_width,
            decoration_runs,
            &[],
            window,
            cx,
            // lint: expect(module_cycle)
            &mut |_, origin, width, style, window| window.paint_underline(origin, width, style),
        )
    }

    /// Paint the background of this layout to the window, using the given
    /// decoration runs to determine background colors.
    ///
    /// This is a lower-level alternative to [`ShapedLine::paint_background`] for
    /// callers that hold a bare layout and track decorations themselves.
    pub fn paint_background(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        // lint: expect(module_cycle)
        align: TextAlign,
        align_width: Option<Pixels>,
        decoration_runs: &[DecorationRun],
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    ) -> Result<()> {
        paint_line_background(origin, self, line_height, align, align_width, decoration_runs, &[], window, cx)
    }
}

/// A line of text that has been shaped, decorated, and wrapped by the text layout system.
#[derive(Default, Debug, Deref, DerefMut)]
pub(crate) struct WrappedLine {
    #[deref]
    #[deref_mut]
    pub(crate) layout: Arc<WrappedLineLayout>,
    /// The text that was shaped for this line.
    pub(crate) text: SharedString,
    pub(crate) decoration_runs: Vec<DecorationRun>,
}

impl WrappedLine {
    /// The length of the underlying, unwrapped layout, in utf-8 bytes.
    #[allow(clippy::len_without_is_empty)]
    pub(crate) fn len(&self) -> usize {
        self.layout.len()
    }

    /// Paint this line of text to the window.
    pub(crate) fn paint(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        // lint: expect(module_cycle)
        align: TextAlign,
        bounds: Option<Bounds<Pixels>>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &App,
    ) -> Result<()> {
        let align_width = match bounds {
            Some(bounds) => Some(bounds.size.width),
            None => self.layout.wrap_width,
        };

        // lint: expect(module_cycle)
        if cx.ui_snapshots_enabled() {
            let bounds = line_paint_bounds(
                origin,
                &self.layout.unwrapped_layout,
                line_height,
                align,
                align_width,
                &self.wrap_boundaries,
            );
            // lint: expect(module_cycle)
            window.record_ui_text(&self.text, bounds);
        }
        paint_line(
            origin,
            &self.layout.unwrapped_layout,
            line_height,
            align,
            align_width,
            &self.decoration_runs,
            &self.wrap_boundaries,
            window,
            cx,
            // lint: expect(module_cycle)
            &mut |_, origin, width, style, window| window.paint_underline(origin, width, style),
        )?;

        Ok(())
    }

    /// Paint the background of line of text to the window.
    pub(crate) fn paint_background(
        &self,
        origin: Point<Pixels>,
        line_height: Pixels,
        // lint: expect(module_cycle)
        align: TextAlign,
        bounds: Option<Bounds<Pixels>>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &App,
    ) -> Result<()> {
        let align_width = match bounds {
            Some(bounds) => Some(bounds.size.width),
            None => self.layout.wrap_width,
        };

        paint_line_background(
            origin,
            &self.layout.unwrapped_layout,
            line_height,
            align,
            align_width,
            &self.decoration_runs,
            &self.wrap_boundaries,
            window,
            cx,
        )?;

        Ok(())
    }
}

fn paint_line(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    // lint: expect(module_cycle)
    align: TextAlign,
    align_width: Option<Pixels>,
    decoration_runs: &[DecorationRun],
    wrap_boundaries: &[WrapBoundary],
    // lint: expect(module_cycle)
    window: &mut Window,
    // lint: expect(module_cycle)
    cx: &App,
    // lint: expect(module_cycle)
    paint_underline: &mut dyn FnMut(Range<usize>, Point<Pixels>, Pixels, &UnderlineStyle, &mut Window),
) -> Result<()> {
    let line_bounds = line_paint_bounds(origin, layout, line_height, align, align_width, wrap_boundaries);
    // lint: expect(module_cycle)
    window.paint_layer(line_bounds, |window| {
        let padding_top = (line_height - layout.ascent - layout.descent) / 2.;
        let baseline_offset = point(px(0.), padding_top + layout.ascent);
        let underline_y_offset = underline_y_offset(line_height, layout.ascent, layout.descent);
        let mut decoration_runs = decoration_runs.iter();
        let mut wraps = wrap_boundaries.iter().peekable();
        let mut run_end = 0;
        let mut color = black();
        // lint: expect(module_cycle)
        let mut current_underline: Option<(Point<Pixels>, UnderlineStyle, Range<usize>)> = None;
        // lint: expect(module_cycle)
        let mut current_strikethrough: Option<(Point<Pixels>, StrikethroughStyle)> = None;
        // lint: expect(module_cycle)
        let text_system = Arc::clone(cx.text_system());
        let mut glyph_origin = point(
            aligned_origin_x(origin, align_width.unwrap_or(layout.width), px(0.0), align, layout, wraps.peek()),
            origin.y,
        );
        // Each glyph is placed from an anchor, not by adding up the steps from the start of
        // the line: in f32 the sum drifts by whole pixels over thousands of glyphs.
        let mut anchor_x = glyph_origin.x;
        let mut anchor_position = px(0.);
        let mut max_glyph_size = size(px(0.), px(0.));
        let mut first_glyph_x = origin.x;
        for (run_ix, run) in layout.runs.iter().enumerate() {
            max_glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;

            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                glyph_origin.x = anchor_x + (glyph.position.x - anchor_position);
                if glyph_ix == 0 && run_ix == 0 {
                    first_glyph_x = glyph_origin.x;
                }

                if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                    wraps.next();
                    if let Some((underline_origin, underline_style, underline_range)) = current_underline.as_mut() {
                        if glyph_origin.x == underline_origin.x {
                            underline_origin.x -= max_glyph_size.width.half();
                        }
                        paint_underline(
                            underline_range.clone(),
                            *underline_origin,
                            glyph_origin.x - underline_origin.x,
                            underline_style,
                            window,
                        );
                        if glyph.index < run_end {
                            underline_origin.x = origin.x;
                            underline_origin.y += line_height;
                        } else {
                            current_underline = None;
                        }
                    }
                    if let Some((strikethrough_origin, strikethrough_style)) = current_strikethrough.as_mut() {
                        if glyph_origin.x == strikethrough_origin.x {
                            strikethrough_origin.x -= max_glyph_size.width.half();
                        }
                        // lint: expect(module_cycle)
                        window.paint_strikethrough(
                            *strikethrough_origin,
                            glyph_origin.x - strikethrough_origin.x,
                            strikethrough_style,
                        );
                        if glyph.index < run_end {
                            strikethrough_origin.x = origin.x;
                            strikethrough_origin.y += line_height;
                        } else {
                            current_strikethrough = None;
                        }
                    }

                    glyph_origin.x = aligned_origin_x(
                        origin,
                        align_width.unwrap_or(layout.width),
                        glyph.position.x,
                        align,
                        layout,
                        wraps.peek(),
                    );
                    glyph_origin.y += line_height;
                    anchor_x = glyph_origin.x;
                    anchor_position = glyph.position.x;
                }

                // lint: expect(module_cycle)
                let mut finished_underline: Option<(Point<Pixels>, UnderlineStyle, Range<usize>)> = None;
                // lint: expect(module_cycle)
                let mut finished_strikethrough: Option<(Point<Pixels>, StrikethroughStyle)> = None;
                if glyph.index >= run_end {
                    let mut style_run = decoration_runs.next();

                    // ignore style runs that apply to a partial glyph
                    while let Some(run) = style_run {
                        if glyph.index < run_end + (run.len as usize) {
                            break;
                        }
                        run_end += run.len as usize;
                        style_run = decoration_runs.next();
                    }

                    if let Some(style_run) = style_run {
                        let style_run_start = run_end;
                        if let Some((_, underline_style, underline_range)) = &mut current_underline {
                            if style_run.underline.as_ref() == Some(underline_style) {
                                underline_range.end = style_run_start + style_run.len as usize;
                            } else {
                                finished_underline = current_underline.take();
                            }
                        }
                        if let Some(run_underline) = style_run.underline.as_ref() {
                            current_underline.get_or_insert_with(|| {
                                (
                                    point(glyph_origin.x, glyph_origin.y + underline_y_offset),
                                    // lint: expect(module_cycle)
                                    UnderlineStyle {
                                        // lint: expect(module_cycle)
                                        color: Some(run_underline.color.unwrap_or(style_run.color)),
                                        // lint: expect(module_cycle)
                                        thickness: run_underline.thickness,
                                        // lint: expect(module_cycle)
                                        wavy: run_underline.wavy,
                                    },
                                    style_run_start..style_run_start + style_run.len as usize,
                                )
                            });
                        }
                        if let Some((_, strikethrough_style)) = &mut current_strikethrough
                            && style_run.strikethrough.as_ref() != Some(strikethrough_style)
                        {
                            finished_strikethrough = current_strikethrough.take();
                        }
                        if let Some(run_strikethrough) = style_run.strikethrough.as_ref() {
                            current_strikethrough.get_or_insert_with(|| {
                                (
                                    point(
                                        glyph_origin.x,
                                        glyph_origin.y + (((layout.ascent * 0.5) + baseline_offset.y) * 0.5),
                                    ),
                                    // lint: expect(module_cycle)
                                    StrikethroughStyle {
                                        // lint: expect(module_cycle)
                                        color: Some(run_strikethrough.color.unwrap_or(style_run.color)),
                                        // lint: expect(module_cycle)
                                        thickness: run_strikethrough.thickness,
                                    },
                                )
                            });
                        }

                        run_end += style_run.len as usize;
                        color = style_run.color;
                    } else {
                        run_end = layout.len;
                        finished_underline = current_underline.take();
                        finished_strikethrough = current_strikethrough.take();
                    }
                }

                if let Some((mut underline_origin, underline_style, underline_range)) = finished_underline {
                    if underline_origin.x == glyph_origin.x {
                        underline_origin.x -= max_glyph_size.width.half();
                    }
                    paint_underline(
                        underline_range,
                        underline_origin,
                        glyph_origin.x - underline_origin.x,
                        &underline_style,
                        window,
                    );
                }

                if let Some((mut strikethrough_origin, strikethrough_style)) = finished_strikethrough {
                    if strikethrough_origin.x == glyph_origin.x {
                        strikethrough_origin.x -= max_glyph_size.width.half();
                    }
                    // lint: expect(module_cycle)
                    window.paint_strikethrough(
                        strikethrough_origin,
                        glyph_origin.x - strikethrough_origin.x,
                        &strikethrough_style,
                    );
                }

                let max_glyph_bounds = Bounds { origin: glyph_origin, size: max_glyph_size };

                // lint: expect(module_cycle)
                let content_mask = window.content_mask();
                // lint: expect(module_cycle)
                if max_glyph_bounds.intersects(&content_mask.bounds) {
                    let vertical_offset = point(px(0.0), glyph.position.y);
                    if glyph.is_emoji {
                        // lint: expect(module_cycle)
                        window.paint_emoji(
                            glyph_origin + baseline_offset + vertical_offset,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                        )?;
                    } else {
                        // lint: expect(module_cycle)
                        window.paint_glyph(
                            glyph_origin + baseline_offset + vertical_offset,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                            color,
                        )?;
                    }
                }
            }
        }

        let mut last_line_end_x = first_glyph_x + layout.width;
        if let Some(boundary) = wrap_boundaries.last() {
            let run = &layout.runs[boundary.run_ix];
            let glyph = &run.glyphs[boundary.glyph_ix];
            last_line_end_x -= glyph.position.x;
        }

        if let Some((mut underline_start, underline_style, underline_range)) = current_underline.take() {
            if last_line_end_x == underline_start.x {
                underline_start.x -= max_glyph_size.width.half();
            }
            paint_underline(
                underline_range,
                underline_start,
                last_line_end_x - underline_start.x,
                &underline_style,
                window,
            );
        }

        if let Some((mut strikethrough_start, strikethrough_style)) = current_strikethrough.take() {
            if last_line_end_x == strikethrough_start.x {
                strikethrough_start.x -= max_glyph_size.width.half();
            }
            // lint: expect(module_cycle)
            window.paint_strikethrough(
                strikethrough_start,
                last_line_end_x - strikethrough_start.x,
                &strikethrough_style,
            );
        }

        Ok(())
    })
}

fn has_background(decoration_runs: &[DecorationRun]) -> bool {
    decoration_runs.iter().any(|run| run.background_color.is_some())
}

fn paint_line_background(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    // lint: expect(module_cycle)
    align: TextAlign,
    align_width: Option<Pixels>,
    decoration_runs: &[DecorationRun],
    wrap_boundaries: &[WrapBoundary],
    // lint: expect(module_cycle)
    window: &mut Window,
    // lint: expect(module_cycle)
    cx: &App,
) -> Result<()> {
    // Painting backgrounds walks every glyph and opens a layer, so skip it when there's nothing to paint.
    if !has_background(decoration_runs) {
        return Ok(());
    }
    let line_bounds = line_paint_bounds(origin, layout, line_height, align, align_width, wrap_boundaries);
    // lint: expect(module_cycle)
    window.paint_layer(line_bounds, |window| {
        let mut decoration_runs = decoration_runs.iter();
        let mut wraps = wrap_boundaries.iter().peekable();
        let mut run_end = 0;
        let mut current_background: Option<(Point<Pixels>, Hsla)> = None;
        // lint: expect(module_cycle)
        let text_system = Arc::clone(cx.text_system());
        let mut glyph_origin = point(
            aligned_origin_x(origin, align_width.unwrap_or(layout.width), px(0.0), align, layout, wraps.peek()),
            origin.y,
        );
        // Each glyph is placed from an anchor, not by adding up the steps from the start of
        // the line: in f32 the sum drifts by whole pixels over thousands of glyphs.
        let mut anchor_x = glyph_origin.x;
        let mut anchor_position = px(0.);
        let mut max_glyph_size = size(px(0.), px(0.));
        for (run_ix, run) in layout.runs.iter().enumerate() {
            max_glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;

            for (glyph_ix, glyph) in run.glyphs.iter().enumerate() {
                glyph_origin.x = anchor_x + (glyph.position.x - anchor_position);

                if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                    wraps.next();
                    if let Some((background_origin, background_color)) = current_background.as_mut() {
                        if glyph_origin.x == background_origin.x {
                            background_origin.x -= max_glyph_size.width.half();
                        }
                        // lint: expect(module_cycle)
                        window.paint_quad(fill(
                            Bounds {
                                origin: *background_origin,
                                size: size(glyph_origin.x - background_origin.x, line_height),
                            },
                            *background_color,
                        ));
                        if glyph.index < run_end {
                            background_origin.x = origin.x;
                            background_origin.y += line_height;
                        } else {
                            current_background = None;
                        }
                    }

                    glyph_origin.x = aligned_origin_x(
                        origin,
                        align_width.unwrap_or(layout.width),
                        glyph.position.x,
                        align,
                        layout,
                        wraps.peek(),
                    );
                    glyph_origin.y += line_height;
                    anchor_x = glyph_origin.x;
                    anchor_position = glyph.position.x;
                }

                let mut finished_background: Option<(Point<Pixels>, Hsla)> = None;
                if glyph.index >= run_end {
                    let mut style_run = decoration_runs.next();

                    // ignore style runs that apply to a partial glyph
                    while let Some(run) = style_run {
                        if glyph.index < run_end + (run.len as usize) {
                            break;
                        }
                        run_end += run.len as usize;
                        style_run = decoration_runs.next();
                    }

                    if let Some(style_run) = style_run {
                        if let Some((_, background_color)) = &mut current_background
                            && style_run.background_color.as_ref() != Some(background_color)
                        {
                            finished_background = current_background.take();
                        }
                        if let Some(run_background) = style_run.background_color {
                            current_background
                                .get_or_insert_with(|| (point(glyph_origin.x, glyph_origin.y), run_background));
                        }
                        run_end += style_run.len as usize;
                    } else {
                        run_end = layout.len;
                        finished_background = current_background.take();
                    }
                }

                if let Some((mut background_origin, background_color)) = finished_background {
                    let width = glyph_origin.x - background_origin.x;
                    if background_origin.x == glyph_origin.x {
                        background_origin.x -= max_glyph_size.width.half();
                    }
                    // lint: expect(module_cycle)
                    window.paint_quad(fill(
                        Bounds { origin: background_origin, size: size(width, line_height) },
                        background_color,
                    ));
                }
            }
        }

        let mut last_line_end_x = origin.x + layout.width;
        if let Some(boundary) = wrap_boundaries.last() {
            let run = &layout.runs[boundary.run_ix];
            let glyph = &run.glyphs[boundary.glyph_ix];
            last_line_end_x -= glyph.position.x;
        }

        if let Some((mut background_origin, background_color)) = current_background.take() {
            if last_line_end_x == background_origin.x {
                background_origin.x -= max_glyph_size.width.half();
            }
            // lint: expect(module_cycle)
            window.paint_quad(fill(
                Bounds { origin: background_origin, size: size(last_line_end_x - background_origin.x, line_height) },
                background_color,
            ));
        }

        Ok(())
    })
}

fn line_paint_bounds(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    // lint: expect(module_cycle)
    align: TextAlign,
    align_width: Option<Pixels>,
    wrap_boundaries: &[WrapBoundary],
) -> Bounds<Pixels> {
    let mut bounds = Bounds::new(origin, size(layout.width, line_height * (wrap_boundaries.len() as f32 + 1.)));
    // lint: expect(module_cycle)
    if align == TextAlign::Left || layout.len == 0 {
        return bounds;
    }

    let align_width = align_width.unwrap_or(layout.width);
    let mut row_start = Pixels::ZERO;
    let row_ends = wrap_boundaries
        .iter()
        .map(|boundary| layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].position.x)
        .chain([layout.width]);
    for (row, row_end) in row_ends.enumerate() {
        let width = row_end - row_start;
        let offset = match align {
            // lint: expect(module_cycle)
            TextAlign::Left => Pixels::ZERO,
            // lint: expect(module_cycle)
            TextAlign::Center => (align_width - width) / 2.,
            // lint: expect(module_cycle)
            TextAlign::Right => align_width - width,
        };
        bounds = bounds.union(&Bounds::new(
            point(origin.x + offset, origin.y + line_height * row as f32),
            size(width, line_height),
        ));
        row_start = row_end;
    }
    bounds
}

fn aligned_origin_x(
    origin: Point<Pixels>,
    align_width: Pixels,
    last_glyph_x: Pixels,
    // lint: expect(module_cycle)
    align: TextAlign,
    layout: &LineLayout,
    wrap_boundary: Option<&&WrapBoundary>,
) -> Pixels {
    let end_of_line = if let Some(WrapBoundary { run_ix, glyph_ix }) = wrap_boundary {
        layout.runs[*run_ix].glyphs[*glyph_ix].position.x
    } else {
        layout.width
    };

    let line_width = end_of_line - last_glyph_x;

    match align {
        // lint: expect(module_cycle)
        TextAlign::Left => origin.x,
        // lint: expect(module_cycle)
        TextAlign::Center => (origin.x * 2.0 + align_width - line_width) / 2.0,
        // lint: expect(module_cycle)
        TextAlign::Right => origin.x + align_width - line_width,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_shared_string::SharedString;

    use super::DecorationRun;
    use super::ShapedLine;
    use crate::FontId;
    use crate::Hsla;
    use crate::LineLayout;
    use crate::Pixels;
    use crate::ShapedRun;
    use crate::px;
    use crate::red;
    use crate::text_system::monospace_glyphs;
    use crate::white;

    #[test]
    fn has_background_only_when_a_run_has_one() {
        assert!(!super::has_background(&[]));
        assert!(!super::has_background(&[run(1, white()), run(2, red())]));
        let mut highlighted = run(2, red());
        highlighted.background_color = Some(white());
        assert!(super::has_background(&[run(1, white()), highlighted]));
    }

    fn run(len: u32, color: Hsla) -> DecorationRun {
        DecorationRun { len, color, background_color: None, underline: None, strikethrough: None }
    }

    fn monospace_line(text: &'static str, runs: Vec<DecorationRun>) -> ShapedLine {
        let (glyphs, width) = monospace_glyphs(text, px(2.));
        let layout = LineLayout {
            font_size: px(2.),
            width,
            ascent: px(1.6),
            descent: px(0.4),
            runs: vec![ShapedRun { font_id: FontId(0), glyphs }],
            len: text.len(),
        };
        ShapedLine { layout: Arc::new(layout), text: SharedString::new_static(text), decoration_runs: runs.into() }
    }

    fn spans(line: &ShapedLine) -> Vec<(f32, f32, Hsla)> {
        line.block_spans()
            .into_iter()
            .map(|(span, color)| (f32::from(span.start), f32::from(span.end), color))
            .collect()
    }

    #[test]
    fn monospace_glyphs_step_one_advance_per_character() {
        let (glyphs, width) = monospace_glyphs("aé b", px(3.));
        let positions: Vec<(usize, Pixels)> = glyphs.iter().map(|glyph| (glyph.index, glyph.position.x)).collect();
        assert_eq!(positions, vec![(0, px(0.)), (1, px(3.)), (3, px(6.)), (4, px(9.))]);
        assert_eq!(width, px(12.));
    }

    #[test]
    fn blocks_split_at_whitespace_and_color_changes() {
        let line = monospace_line("  let x=1;", vec![run(6, red()), run(4, white())]);
        assert_eq!(spans(&line), vec![(4., 10., red()), (12., 20., white())]);
        let line = monospace_line("ab cd", vec![run(1, red()), run(4, white())]);
        assert_eq!(spans(&line), vec![(0., 2., red()), (2., 4., white()), (6., 10., white())]);
    }

    #[test]
    fn blocks_merge_same_colored_runs_and_skip_blank_lines() {
        let line = monospace_line("ab", vec![run(1, red()), run(1, red())]);
        assert_eq!(spans(&line), vec![(0., 4., red())]);
        assert!(monospace_line("   ", vec![run(3, red())]).block_spans().is_empty());
        assert!(monospace_line("", Vec::new()).block_spans().is_empty());
    }
}
