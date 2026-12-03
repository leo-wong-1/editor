use std::fmt::Debug;
use std::mem;
use std::ops;
use std::slice;
use std::time::Instant;

use editor::CursorLayout;
use editor::HighlightedRange;
use editor::HighlightedRangeLine;
use editor::MATCH_BOX_CORNER_RADIUS;
use editor::MATCH_BOX_INSET;
use gpui::AbsoluteLength;
use gpui::AnyElement;
use gpui::App;
use gpui::Bounds;
use gpui::ContentMask;
use gpui::DispatchPhase;
use gpui::Element;
use gpui::ElementId;
use gpui::Entity;
use gpui::FocusHandle;
use gpui::Font;
use gpui::FontFeatures;
use gpui::FontStyle;
use gpui::FontWeight;
use gpui::GlobalElementId;
use gpui::HighlightStyle;
use gpui::Hitbox;
use gpui::Hsla;
use gpui::InputHandler;
use gpui::InteractiveElement;
use gpui::Interactivity;
use gpui::IntoElement;
use gpui::LayoutId;
use gpui::ModifiersChangedEvent;
use gpui::MouseButton;
use gpui::MouseMoveEvent;
use gpui::Pixels;
use gpui::Point as GpuiPoint;
use gpui::StatefulInteractiveElement;
use gpui::StrikethroughStyle;
use gpui::Styled as _;
use gpui::TextRun;
use gpui::TextStyle;
use gpui::UTF16Selection;
use gpui::UnderlineStyle;
use gpui::WeakEntity;
use gpui::WhiteSpace;
use gpui::Window;
use gpui::div;
use gpui::fill;
use gpui::point;
use gpui::px;
use gpui::relative;
use gpui::size;
use gpui_util::ResultExt as _;
use itertools::Itertools as _;
use language::CursorShape as EditorCursorShape;
use rustc_hash::FxHashMap;
use terminal::Cell;
use terminal::Color;
use terminal::Content;
use terminal::CursorShape;
use terminal::IndexedCell;
use terminal::Modes;
use terminal::NamedColor;
use terminal::Point;
use terminal::Range;
use terminal::Terminal;
use terminal::TerminalBounds;
use terminal::is_app_chosen_exact_color as terminal_is_app_chosen_exact_color;
use terminal::is_default_background_color;
use terminal::terminal_settings::TerminalSettings;
use theme::Theme;
use theme::contrast::ensure_minimum_contrast;
use ui::Tooltip;
use ui::font;
use ui::utils::SPOTLIGHT_DIM;
use workspace::Workspace;

use crate::TerminalView;

/// The information generated during layout that is necessary for painting.
pub(crate) struct LayoutState {
    hitbox: Hitbox,
    batched_text_runs: Vec<BatchedTextRun>,
    block_element_rects: Vec<BlockElementLayoutRect>,
    rects: Vec<LayoutRect>,
    relative_highlighted_ranges: Vec<(Range, Hsla, HighlightKind)>,
    cursor: Option<CursorLayout>,
    ime_cursor_bounds: Option<Bounds<Pixels>>,
    background_color: Hsla,
    dimensions: TerminalBounds,
    display_offset: usize,
    hyperlink_tooltip: Option<AnyElement>,
    base_text_style: TextStyle,
}

/// Helper struct for converting terminal cursor points to displayed cursor points.
#[derive(Copy, Clone)]
struct DisplayCursor {
    line: i32,
    col: usize,
}

impl DisplayCursor {
    const fn from(cursor_point: Point, display_offset: usize) -> Self {
        Self { line: cursor_point.line + (display_offset as u32).cast_signed(), col: cursor_point.column }
    }

    const fn line(&self) -> i32 {
        self.line
    }

    const fn col(&self) -> usize {
        self.col
    }
}

#[derive(Copy, Clone, Debug, Default)]
struct LayoutPoint {
    line: i32,
    column: i32,
}

impl LayoutPoint {
    const fn new(line: i32, column: i32) -> Self {
        Self { line, column }
    }
}

/// A batched text run that combines multiple adjacent cells with the same style.
#[derive(Debug)]
struct BatchedTextRun {
    start_point: LayoutPoint,
    text: String,
    cell_count: usize,
    style: TextRun,
    font_size: AbsoluteLength,
}

impl BatchedTextRun {
    fn new_from_char(start_point: LayoutPoint, c: char, style: TextRun, font_size: AbsoluteLength) -> Self {
        let mut text = String::with_capacity(100); // Pre-allocate for typical line length
        text.push(c);
        BatchedTextRun { start_point, text, cell_count: 1, style, font_size }
    }

    fn can_append(&self, other_style: &TextRun) -> bool {
        self.style.font == other_style.font
            && self.style.color == other_style.color
            && self.style.background_color == other_style.background_color
            && self.style.underline == other_style.underline
            && self.style.strikethrough == other_style.strikethrough
    }

    fn append_char(&mut self, c: char) {
        self.append_char_internal(c, true);
    }

    /// Whether blank cells can sit inside this run unchanged on screen: they carry no
    /// underline, strikethrough or background, so neither may the run.
    const fn can_bridge_blanks(&self) -> bool {
        self.style.underline.is_none() && self.style.strikethrough.is_none() && self.style.background_color.is_none()
    }

    /// The column right after this run's last cell.
    const fn end_column(&self) -> i32 {
        self.start_point.column + (self.cell_count as u32).cast_signed()
    }

    fn append_zero_width_chars(&mut self, chars: &[char]) {
        for &c in chars {
            self.append_char_internal(c, false);
        }
    }

    fn append_char_internal(&mut self, c: char, counts_cell: bool) {
        self.text.push(c);
        if counts_cell {
            self.cell_count += 1;
        }
        self.style.len += c.len_utf8();
    }

    fn paint(&self, origin: GpuiPoint<Pixels>, dimensions: &TerminalBounds, window: &mut Window, cx: &mut App) {
        let pos = GpuiPoint::new(
            origin.x + self.start_point.column as f32 * dimensions.cell_width,
            origin.y + self.start_point.line as f32 * dimensions.line_height,
        );

        window
            .text_system()
            .shape_line(
                self.text.as_str().into(),
                self.font_size.to_pixels(window.rem_size()),
                slice::from_ref(&self.style),
                Some(dimensions.cell_width),
            )
            .paint(pos, dimensions.line_height, gpui::TextAlign::Left, None, window, cx)
            .log_err();
    }
}

/// Block element glyphs are painted on a subcell grid: each terminal cell is
/// divided into 8 columns (for eighth blocks) and 24 lines (LCM of the 8-way
/// splits of eighth blocks and the 3-way splits of sextants).
const BLOCK_SUBCELL_COLUMNS: i32 = 8;
const BLOCK_SUBCELL_LINES: i32 = 24;

#[derive(Clone, Debug)]
struct BlockElementLayoutRect {
    point: LayoutPoint,
    num_of_columns: usize,
    num_of_lines: usize,
    color: Hsla,
}

impl BlockElementLayoutRect {
    const fn new(point: LayoutPoint, num_of_columns: usize, num_of_lines: usize, color: Hsla) -> Self {
        Self { point, num_of_columns, num_of_lines, color }
    }

    fn paint(&self, origin: GpuiPoint<Pixels>, dimensions: &TerminalBounds, window: &mut Window) {
        let subcell_width = dimensions.cell_width / BLOCK_SUBCELL_COLUMNS as f32;
        let subcell_height = dimensions.line_height / BLOCK_SUBCELL_LINES as f32;
        let position = point(
            origin.x + self.point.column as f32 * subcell_width,
            origin.y + self.point.line as f32 * subcell_height,
        );
        let size = size(subcell_width * self.num_of_columns as f32, subcell_height * self.num_of_lines as f32);

        window.paint_quad(fill(Bounds::new(position, size), self.color));
    }
}

#[derive(Clone, Debug, Default)]
struct LayoutRect {
    point: LayoutPoint,
    num_of_cells: usize,
    color: Hsla,
}

impl LayoutRect {
    const fn new(point: LayoutPoint, num_of_cells: usize, color: Hsla) -> LayoutRect {
        LayoutRect { point, num_of_cells, color }
    }

    fn paint(&self, origin: GpuiPoint<Pixels>, dimensions: &TerminalBounds, window: &mut Window) {
        let position = {
            let layout_point = self.point;
            point(
                (origin.x + layout_point.column as f32 * dimensions.cell_width).floor(),
                origin.y + layout_point.line as f32 * dimensions.line_height,
            )
        };
        let size = point((dimensions.cell_width * self.num_of_cells as f32).ceil(), dimensions.line_height).into();

        window.paint_quad(fill(Bounds::new(position, size), self.color));
    }
}

/// Represents a rectangular region with a specific color on a logical grid.
#[derive(Debug, Clone)]
struct BackgroundRegion {
    start_line: i32,
    start_col: i32,
    end_line: i32,
    end_col: i32,
    color: Hsla,
}

impl BackgroundRegion {
    const fn new(line: i32, col: i32, color: Hsla) -> Self {
        BackgroundRegion { start_line: line, start_col: col, end_line: line, end_col: col, color }
    }

    const fn with_extents(start_line: i32, start_col: i32, end_line: i32, end_col: i32, color: Hsla) -> Self {
        BackgroundRegion { start_line, start_col, end_line, end_col, color }
    }

    /// Check if this region can be merged with another region.
    fn can_merge_with(&self, other: &BackgroundRegion) -> bool {
        if self.color != other.color {
            return false;
        }

        // Check if regions are adjacent horizontally
        if self.start_line == other.start_line && self.end_line == other.end_line {
            return self.end_col + 1 == other.start_col || other.end_col + 1 == self.start_col;
        }

        // Check if regions are adjacent vertically with same column span
        if self.start_col == other.start_col && self.end_col == other.end_col {
            return self.end_line + 1 == other.start_line || other.end_line + 1 == self.start_line;
        }

        false
    }

    /// Merge this region with another region.
    fn merge_with(&mut self, other: &BackgroundRegion) {
        self.start_line = self.start_line.min(other.start_line);
        self.start_col = self.start_col.min(other.start_col);
        self.end_line = self.end_line.max(other.end_line);
        self.end_col = self.end_col.max(other.end_col);
    }
}

trait TerminalLayoutCell {
    fn point(&self) -> Point;
    fn cell(&self) -> &Cell;
}

impl TerminalLayoutCell for IndexedCell {
    fn point(&self) -> Point {
        self.point
    }

    fn cell(&self) -> &Cell {
        &self.cell
    }
}

impl TerminalLayoutCell for &IndexedCell {
    fn point(&self) -> Point {
        self.point
    }

    fn cell(&self) -> &Cell {
        &self.cell
    }
}

/// Merge grid regions to minimize the number of rectangles.
fn merge_background_regions(regions: Vec<BackgroundRegion>) -> Vec<BackgroundRegion> {
    if regions.is_empty() {
        return regions;
    }

    let mut merged = regions;
    let mut changed = true;

    // Keep merging until no more merges are possible
    while changed {
        changed = false;
        let mut i = 0;

        while i < merged.len() {
            let mut j = i + 1;
            while j < merged.len() {
                if merged[i].can_merge_with(&merged[j]) {
                    let other = merged.remove(j);
                    merged[i].merge_with(&other);
                    changed = true;
                } else {
                    j += 1;
                }
            }
            i += 1;
        }
    }

    merged
}

/// The GPUI element that paints the terminal.
/// We need to keep a reference to the model for mouse events, do we need it for any other terminal stuff, or can we move that to connection?
pub(crate) struct TerminalElement {
    terminal: Entity<Terminal>,
    terminal_view: Entity<TerminalView>,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    focused: bool,
    cursor_visible: bool,
    interactivity: Interactivity,
}

impl InteractiveElement for TerminalElement {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl StatefulInteractiveElement for TerminalElement {}

impl TerminalElement {
    pub(crate) fn new(
        terminal: Entity<Terminal>,
        terminal_view: Entity<TerminalView>,
        workspace: WeakEntity<Workspace>,
        focus: FocusHandle,
        focused: bool,
        cursor_visible: bool,
    ) -> TerminalElement {
        TerminalElement {
            terminal,
            terminal_view,
            workspace,
            focused,
            focus: focus.clone(),
            cursor_visible,
            interactivity: Interactivity::default(),
        }
        .track_focus(&focus)
    }

    fn layout_grid<T: TerminalLayoutCell>(
        grid: impl Iterator<Item = T>,
        start_line_offset: i32,
        text_style: &TextStyle,
        hyperlink: Option<(HighlightStyle, &Range)>,
        minimum_contrast: f32,
        spotlight: Option<&SearchSpotlight>,
    ) -> (Vec<LayoutRect>, Vec<BatchedTextRun>, Vec<BlockElementLayoutRect>) {
        let start_time = Instant::now();
        let theme = theme::theme();
        // A grid repeats few color pairs, and each contrast check costs several `powf` calls
        // (dozens when the color needs adjusting).
        let mut contrast_cache = FxHashMap::default();

        // Pre-allocate with estimated capacity to reduce reallocations
        let estimated_cells = grid.size_hint().0;
        let estimated_runs = estimated_cells / 10; // Estimate ~10 cells per run
        let estimated_regions = estimated_cells / 20; // Estimate ~20 cells per background region

        let mut batched_runs = Vec::with_capacity(estimated_runs);
        let mut block_element_regions = Vec::new();
        let mut cell_count = 0;

        // Collect background regions for efficient merging
        let mut background_regions: Vec<BackgroundRegion> = Vec::with_capacity(estimated_regions);
        let mut current_batch: Option<BatchedTextRun> = None;
        // Cells and matches both run in grid order, so one cursor walks the matches.
        let mut match_ix = 0;

        // First pass: collect all cells and their backgrounds
        let linegroups = grid.into_iter().chunk_by(|cell| cell.point().line);
        for (line_index, (_, line)) in linegroups.into_iter().enumerate() {
            let display_line = start_line_offset + (line_index as u32).cast_signed();

            // Flush any existing batch at line boundaries
            if let Some(batch) = current_batch.take() {
                batched_runs.push(batch);
            }

            let mut previous_cell_had_extras = false;
            // Blank cells right after `current_batch`, kept in it if the same style resumes, so
            // words separated by spaces stay one run (one shaped line, matched whole by edctl).
            let mut pending_blanks = 0;

            for cell in line {
                let point = cell.point();
                let cell = cell.cell();
                let mut fg = cell.foreground();
                let mut bg = cell.background();
                if cell.is_inverse() {
                    mem::swap(&mut fg, &mut bg);
                }

                // Collect background regions (skip default background)
                if !is_default_background_color(bg) {
                    let color = convert_color(bg, theme);
                    let col = (point.column as u32).cast_signed();

                    // Try to extend the last region if it's on the same line with the same color
                    if let Some(last_region) = background_regions.last_mut()
                        && last_region.color == color
                        && last_region.start_line == display_line
                        && last_region.end_line == display_line
                        && last_region.end_col + 1 == col
                    {
                        last_region.end_col = col;
                    } else {
                        background_regions.push(BackgroundRegion::new(display_line, col, color));
                    }
                }
                // Skip wide character spacers - they're just placeholders for the second cell of wide characters
                if cell.is_wide_char_spacer() {
                    continue;
                }
                // A tab leaves `\t` in the cell it starts from; shaped as text it advances to a tab stop
                // instead of by one cell.
                let character = match cell.character() {
                    '\t' => ' ',
                    character => character,
                };

                // Skip spaces that follow cells with extras (emoji variation sequences)
                if character == ' ' && previous_cell_had_extras {
                    previous_cell_had_extras = false;
                    continue;
                }
                // Update tracking for next iteration
                previous_cell_had_extras = matches!(cell.zerowidth(), Some(chars) if !chars.is_empty());

                //Layout current cell text
                {
                    if is_blank(cell) {
                        if let Some(batch) = &current_batch
                            && batch.can_bridge_blanks()
                            && batch.end_column() + pending_blanks == (point.column as u32).cast_signed()
                        {
                            pending_blanks += 1;
                        }
                    } else {
                        cell_count += 1;
                        let mut cell_style = TerminalElement::cell_style(
                            point,
                            cell,
                            fg,
                            bg,
                            theme,
                            text_style,
                            hyperlink,
                            minimum_contrast,
                            &mut contrast_cache,
                        );
                        if let Some(spotlight) = spotlight {
                            cell_style.color = spotlight.text_color(&mut match_ix, point, cell_style.color);
                        }

                        let cell_point = LayoutPoint::new(display_line, (point.column as u32).cast_signed());
                        if Self::collect_block_element_regions(
                            cell_point,
                            character,
                            cell_style.color,
                            &mut block_element_regions,
                        ) {
                            if let Some(batch) = current_batch.take() {
                                batched_runs.push(batch);
                            }
                            pending_blanks = 0;
                            continue;
                        }

                        let zero_width_chars = cell.zerowidth();

                        // Try to batch with existing run
                        if let Some(ref mut batch) = current_batch {
                            if batch.can_append(&cell_style)
                                && batch.start_point.line == cell_point.line
                                && batch.end_column() + pending_blanks == cell_point.column
                            {
                                for _ in 0..pending_blanks {
                                    batch.append_char(' ');
                                }
                                batch.append_char(character);
                                if let Some(chars) = zero_width_chars {
                                    batch.append_zero_width_chars(chars);
                                }
                            } else {
                                // Flush current batch and start new one
                                let old_batch = current_batch.take().expect("batch is set in this branch");
                                batched_runs.push(old_batch);
                                let mut new_batch = BatchedTextRun::new_from_char(
                                    cell_point,
                                    character,
                                    cell_style,
                                    text_style.font_size,
                                );
                                if let Some(chars) = zero_width_chars {
                                    new_batch.append_zero_width_chars(chars);
                                }
                                current_batch = Some(new_batch);
                            }
                        } else {
                            // Start new batch
                            let mut new_batch =
                                BatchedTextRun::new_from_char(cell_point, character, cell_style, text_style.font_size);
                            if let Some(chars) = zero_width_chars {
                                new_batch.append_zero_width_chars(chars);
                            }
                            current_batch = Some(new_batch);
                        }
                        pending_blanks = 0;
                    }
                }
            }
        }

        // Flush any remaining batch
        if let Some(batch) = current_batch {
            batched_runs.push(batch);
        }

        // Second pass: merge background regions and convert to layout rects
        let region_count = background_regions.len();
        let merged_regions = merge_background_regions(background_regions);
        let mut rects = Vec::with_capacity(merged_regions.len() * 2); // Estimate 2 rects per merged region

        // Convert merged regions to layout rects
        // Since LayoutRect only supports single-line rectangles, we need to split multi-line regions
        for region in merged_regions {
            for line in region.start_line..=region.end_line {
                rects.push(LayoutRect::new(
                    LayoutPoint::new(line, region.start_col),
                    (region.end_col - region.start_col + 1) as usize,
                    region.color,
                ));
            }
        }

        let block_element_region_count = block_element_regions.len();
        let block_element_rects = Self::block_element_regions_to_rects(block_element_regions);
        let layout_time = start_time.elapsed();

        log::debug!(
            "Terminal layout_grid: {} cells processed, \
            {} batched runs created, {} block element rects (from {} regions), {} rects (from {} merged regions), \
            layout took {:?}",
            cell_count,
            batched_runs.len(),
            block_element_rects.len(),
            block_element_region_count,
            rects.len(),
            region_count,
            layout_time
        );

        (rects, batched_runs, block_element_rects)
    }

    /// Computes the cursor position based on the cursor point and terminal dimensions.
    fn cursor_position(cursor_point: DisplayCursor, size: TerminalBounds) -> Option<GpuiPoint<Pixels>> {
        (cursor_point.line() < (size.num_lines() as u32).cast_signed()).then(|| {
            point(
                (cursor_point.col() as f32 * size.cell_width()).floor(),
                (cursor_point.line() as f32 * size.line_height()).floor(),
            )
        })
    }

    /// Checks if a character is a decorative block/box-like character that should
    /// preserve its exact colors without contrast adjustment.
    ///
    /// This specifically targets characters used as visual connectors, separators,
    /// and borders where color matching with adjacent backgrounds is critical.
    /// Regular icons (git, folders, etc.) are excluded as they need to remain readable.
    ///
    /// Fixes https://github.com/zed-industries/zed/issues/34234.
    const fn is_decorative_character(ch: char) -> bool {
        matches!(
            ch as u32,
            // Unicode Box Drawing and Block Elements
            0x2500..=0x257F // Box Drawing (└ ┐ ─ │ etc.)
            | 0x2580..=0x259F // Block Elements (▀ ▄ █ ░ ▒ ▓ etc.)
            | 0x25A0..=0x25FF // Geometric Shapes (■ ▶ ● etc. - includes triangular/circular separators)
            | 0x1FB00..=0x1FB3B // Symbols for Legacy Computing sextants used by terminal QR renderers

            // Private Use Area - Powerline separator symbols only
            | 0xE0B0..=0xE0B7 // Powerline separators: triangles (E0B0-E0B3) and half circles (E0B4-E0B7)
            | 0xE0B8..=0xE0BF // Powerline separators: corner triangles
            | 0xE0C0..=0xE0CA // Powerline separators: flames (E0C0-E0C3), pixelated (E0C4-E0C7), and ice (E0C8 & E0CA)
            | 0xE0CC..=0xE0D1 // Powerline separators: honeycombs (E0CC-E0CD) and lego (E0CE-E0D1)
            | 0xE0D2..=0xE0D7 // Powerline separators: trapezoid (E0D2 & E0D4) and inverted triangles (E0D6-E0D7)
        )
    }

    /// Whether the application explicitly picked this foreground color and does not
    /// want it adjusted for contrast: 24-bit true color (`\e[38;2;R;G;Bm`) or a
    /// specific entry in the 256-color palette (`\e[38;5;Nm`) where N >= 16 (the
    /// 6x6x6 cube at 16..=231 and the 24-step grayscale ramp at 232..=255).
    /// Indices 0..=15 still go through contrast adjustment since those map to
    /// theme-defined ANSI colors that can clash with the theme background.
    const fn is_app_chosen_exact_color(fg: Color) -> bool {
        terminal_is_app_chosen_exact_color(fg)
    }

    /// Returns the filled subcells of a sextant character as a bitmap, where
    /// bit `row * 2 + column` is set when that 2x3 subcell is filled.
    ///
    /// U+1FB00..=U+1FB3B enumerate all 2x3 fill combinations except the four
    /// that already exist as Block Elements (empty, `▌` = 0b010101,
    /// `▐` = 0b101010, and `█` = 0b111111), hence the gap adjustments.
    fn sextant_char_to_filled_bits(ch: char) -> Option<u8> {
        let offset = (ch as u32).checked_sub(0x1FB00)?;
        if offset > 0x3B {
            return None;
        }

        Some((offset + 1 + u32::from(offset >= 20) + u32::from(offset >= 40)) as u8)
    }

    /// Returns the filled quadrants of a quadrant character as a bitmap, where
    /// bit `row * 2 + column` is set when that 2x2 subcell is filled.
    const fn quadrant_char_to_filled_bits(ch: char) -> Option<u8> {
        Some(match ch {
            '▘' => 0b0001,
            '▝' => 0b0010,
            '▖' => 0b0100,
            '▗' => 0b1000,
            '▚' => 0b1001,
            '▞' => 0b0110,
            '▛' => 0b0111,
            '▜' => 0b1011,
            '▙' => 0b1101,
            '▟' => 0b1110,
            _ => return None,
        })
    }

    /// Returns `(column, line, num_of_columns, num_of_lines)` in subcell units
    /// for block element characters that consist of a single rectangle.
    const fn block_char_to_rect(ch: char) -> Option<(i32, i32, i32, i32)> {
        let codepoint = ch as u32;
        Some(match codepoint {
            // ▀ upper half
            0x2580 => (0, 0, 8, 12),
            // ▁▂▃▄▅▆▇█ lower blocks of 1..=8 eighths
            0x2581..=0x2588 => {
                let eighths = (codepoint - 0x2580).cast_signed();
                (0, 24 - eighths * 3, 8, eighths * 3)
            }
            // ▉▊▋▌▍▎▏ left blocks of 7..=1 eighths
            0x2589..=0x258F => (0, 0, (0x2590 - codepoint).cast_signed(), 24),
            // ▐ right half
            0x2590 => (4, 0, 4, 24),
            // ▔ upper eighth
            0x2594 => (0, 0, 8, 3),
            // ▕ right eighth
            0x2595 => (7, 0, 1, 24),
            _ => return None,
        })
    }

    /// Approximates the shade characters `░▒▓` with the foreground color at
    /// reduced opacity instead of the stipple patterns fonts use, trading
    /// pattern fidelity for seamless cell coverage.
    const fn shade_char_to_opacity(ch: char) -> Option<f32> {
        match ch {
            '░' => Some(0.25),
            '▒' => Some(0.5),
            '▓' => Some(0.75),
            _ => None,
        }
    }

    fn collect_block_element_regions(
        point: LayoutPoint,
        ch: char,
        color: Hsla,
        regions: &mut Vec<BackgroundRegion>,
    ) -> bool {
        if let Some((column, line, num_of_columns, num_of_lines)) = Self::block_char_to_rect(ch) {
            Self::push_block_element_region(point, column, line, num_of_columns, num_of_lines, color, regions);
            return true;
        }

        if let Some(filled) = Self::quadrant_char_to_filled_bits(ch) {
            for row in 0..2 {
                for column in 0..2 {
                    if filled & (1 << (row * 2 + column)) != 0 {
                        Self::push_block_element_region(point, column * 4, row * 12, 4, 12, color, regions);
                    }
                }
            }
            return true;
        }

        if let Some(filled) = Self::sextant_char_to_filled_bits(ch) {
            for row in 0..3 {
                for column in 0..2 {
                    if filled & (1 << (row * 2 + column)) != 0 {
                        Self::push_block_element_region(point, column * 4, row * 8, 4, 8, color, regions);
                    }
                }
            }
            return true;
        }

        if let Some(opacity) = Self::shade_char_to_opacity(ch) {
            Self::push_block_element_region(point, 0, 0, 8, 24, color.opacity(opacity), regions);
            return true;
        }

        false
    }

    fn push_block_element_region(
        point: LayoutPoint,
        column: i32,
        line: i32,
        num_of_columns: i32,
        num_of_lines: i32,
        color: Hsla,
        regions: &mut Vec<BackgroundRegion>,
    ) {
        let start_line = point.line * BLOCK_SUBCELL_LINES + line;
        let start_col = point.column * BLOCK_SUBCELL_COLUMNS + column;
        let end_line = start_line + num_of_lines - 1;
        let end_col = start_col + num_of_columns - 1;

        // Extend the previous region when possible (e.g. runs of `█` in a QR
        // code) to keep the quadratic merge pass over a small input.
        if let Some(last_region) = regions.last_mut()
            && last_region.color == color
            && last_region.start_line == start_line
            && last_region.end_line == end_line
            && last_region.end_col + 1 == start_col
        {
            last_region.end_col = end_col;
            return;
        }

        regions.push(BackgroundRegion::with_extents(start_line, start_col, end_line, end_col, color));
    }

    fn block_element_regions_to_rects(regions: Vec<BackgroundRegion>) -> Vec<BlockElementLayoutRect> {
        merge_background_regions(regions)
            .into_iter()
            .map(|region| {
                BlockElementLayoutRect::new(
                    LayoutPoint::new(region.start_line, region.start_col),
                    (region.end_col - region.start_col + 1) as usize,
                    (region.end_line - region.start_line + 1) as usize,
                    region.color,
                )
            })
            .collect()
    }

    /// Converts the Alacritty cell styles to GPUI text styles and background color.
    fn cell_style(
        point: Point,
        cell: &Cell,
        fg: Color,
        bg: Color,
        colors: &Theme,
        text_style: &TextStyle,
        hyperlink: Option<(HighlightStyle, &Range)>,
        minimum_contrast: f32,
        contrast_cache: &mut FxHashMap<(Hsla, Hsla), Hsla>,
    ) -> TextRun {
        let skip_contrast = Self::is_app_chosen_exact_color(fg);
        let mut fg = convert_color(fg, colors);
        let bg = convert_color(bg, colors);

        if !skip_contrast && !Self::is_decorative_character(cell.character()) {
            fg = cached_minimum_contrast(contrast_cache, fg, bg, minimum_contrast);
        }

        // Use a dim multiplier that stays close to the existing Alacritty look.
        if cell.is_dim() {
            fg.a *= 0.7;
        }

        let underline = (cell.has_underline() || cell.hyperlink().is_some()).then(|| UnderlineStyle {
            color: Some(fg),
            thickness: Pixels::from(1.0),
            wavy: cell.has_undercurl(),
        });

        let strikethrough =
            cell.has_strikeout().then(|| StrikethroughStyle { color: Some(fg), thickness: Pixels::from(1.0) });

        let weight = if cell.is_bold() { FontWeight::BOLD } else { text_style.font_weight };

        let style = if cell.is_italic() { FontStyle::Italic } else { FontStyle::Normal };

        let mut result = TextRun {
            len: cell.character().len_utf8(),
            color: fg,
            background_color: None,
            font: Font { weight, style, ..text_style.font() },
            underline,
            strikethrough,
        };

        if let Some((style, range)) = hyperlink
            && range.contains(point)
        {
            if let Some(underline) = style.underline {
                result.underline = Some(underline);
            }

            if let Some(color) = style.color {
                result.color = color;
            }
        }

        result
    }

    fn register_mouse_listeners(&mut self, hitbox: &Hitbox, window: &mut Window) {
        let focus = self.focus.clone();
        let terminal = self.terminal.clone();
        self.interactivity.on_mouse_down(MouseButton::Left, {
            let terminal = terminal.clone();
            let focus = focus.clone();

            move |e, window, cx| {
                window.focus(&focus, cx);

                terminal.update(cx, |terminal, cx| {
                    terminal.mouse_down(e);
                    cx.notify();
                });
            }
        });

        window.on_mouse_event({
            let terminal = self.terminal.clone();
            let hitbox = hitbox.clone();
            let focus = focus.clone();
            move |e: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }

                if e.pressed_button.is_some() && !cx.has_active_drag() && focus.is_focused(window) {
                    let hovered = hitbox.is_hovered(window);

                    terminal.update(cx, |terminal, cx| {
                        if terminal.selection_started() || hovered {
                            terminal.mouse_drag(e, hitbox.bounds, cx);
                            cx.notify();
                        }
                    });
                }

                if hitbox.is_hovered(window) {
                    terminal.update(cx, |terminal, cx| {
                        terminal.mouse_move(e, cx);
                    });
                }
            }
        });

        for button in [MouseButton::Left, MouseButton::Middle, MouseButton::Right] {
            self.interactivity.on_mouse_up(button, {
                let terminal = terminal.clone();
                let focus = focus.clone();
                move |event, window, cx| {
                    if !focus.is_focused(window) {
                        return;
                    }
                    if button != MouseButton::Left && !terminal.read(cx).last_content.mode.intersects(Modes::MOUSE_MODE)
                    {
                        return;
                    }
                    terminal.update(cx, |terminal, cx| {
                        terminal.mouse_up(event, cx);
                        cx.notify();
                    });
                }
            });
        }
        for button in [MouseButton::Middle, MouseButton::Right] {
            self.interactivity.on_mouse_down(button, {
                let terminal = terminal.clone();
                let focus = focus.clone();
                move |event, window, cx| {
                    if button == MouseButton::Right
                        && !terminal.read(cx).last_content.mode.intersects(Modes::MOUSE_MODE)
                    {
                        return;
                    }
                    window.focus(&focus, cx);
                    terminal.update(cx, |terminal, cx| {
                        terminal.mouse_down(event);
                        cx.notify();
                    });
                }
            });
        }

        self.interactivity.on_scroll_wheel({
            let terminal_view = self.terminal_view.downgrade();
            move |e, _, cx| {
                terminal_view
                    .update(cx, |terminal_view, cx| {
                        terminal_view.scroll_wheel(e, cx);
                        cx.notify();
                    })
                    .ok();
            }
        });
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = LayoutState;

    fn id(&self) -> Option<ElementId> {
        self.interactivity.element_id.clone()
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout_id = self.interactivity.request_layout(global_id, window, cx, |mut style, window, cx| {
            style.size.width = relative(1.).into();
            style.size.height = relative(1.).into();

            window.request_layout(style, None, cx)
        });
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.interactivity.prepaint(global_id, bounds, bounds.size, window, cx, |_, _, hitbox, window, cx| {
            let hitbox = hitbox.expect("terminal element has a hitbox");

            let buffer_font_size = font::buffer_font_size(cx);

            let terminal_settings = TerminalSettings::get();
            let minimum_contrast = terminal_settings.minimum_contrast;

            let font_family = font::buffer_font().family.clone();
            let font_features = FontFeatures::disable_ligatures();
            let font_weight = FontWeight::NORMAL;
            let line_height = terminal_settings.line_height;
            let font_size = buffer_font_size;

            let theme = theme::theme();

            let link_style = HighlightStyle {
                color: Some(theme.colors().link_text_hover),
                font_weight: Some(font_weight),
                font_style: None,
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(theme.colors().link_text_hover),
                    wavy: false,
                }),
                strikethrough: None,
                fade_out: None,
            };

            let text_style = TextStyle {
                font_family,
                font_features,
                font_weight,
                font_size: font_size.into(),
                font_style: FontStyle::Normal,
                line_height: px(line_height).into(),
                background_color: Some(theme.colors().terminal_ansi_background),
                white_space: WhiteSpace::Normal,
                // These are going to be overridden per-cell
                color: theme.colors().terminal_foreground,
                ..Default::default()
            };

            let text_system = cx.text_system();
            let cursor_colors = theme.cursor_colors();
            let match_border_color = theme.colors().search_match_border;
            let active_match_color = theme.colors().search_active_match_background;
            let gutter;
            let (dimensions, line_height_px) = {
                let rem_size = window.rem_size();
                let font_pixels = text_style.font_size.to_pixels(rem_size);
                let mut line_height = f32::from(font_pixels) * line_height;
                let font_id = cx.text_system().resolve_font(&text_style.font());

                let cell_width =
                    text_system.advance(font_id, font_pixels, 'm').expect("font has an advance for 'm'").width;
                gutter = cell_width;

                let mut size = bounds.size;
                size.width -= gutter;
                let available_height = size.height;

                // https://github.com/zed-industries/zed/issues/2750
                // if the terminal is one column wide, rendering 🦀
                // causes alacritty to misbehave.
                if size.width < cell_width * 2.0 {
                    size.width = cell_width * 2.0;
                }

                let mut origin = bounds.origin;
                origin.x += gutter;

                let should_anchor_to_bottom = {
                    let content = self.terminal.read(cx).last_content();
                    content.mode.contains(Modes::ALT_SCREEN)
                        || (content.scrolled_to_bottom && content.bottom_row_occupied)
                };
                let scale_factor = window.scale_factor();
                let line_height_device_px = line_height_device_px(line_height, scale_factor);
                // Rows are counted in whole device pixels, so the grid must use the same line height.
                line_height = line_height_device_px as f32 / scale_factor.max(1.0);
                let available_height_device_px = (f32::from(available_height) * scale_factor).floor().max(0.0) as i32;

                let rows = ((available_height_device_px / line_height_device_px) as usize).max(1);
                let snapped_height_device_px = (rows as u32).cast_signed() * line_height_device_px;
                let padding_device_px = (available_height_device_px - snapped_height_device_px).max(0);

                let snapped_height = px(snapped_height_device_px as f32 / scale_factor.max(1.0));
                let padding = px(padding_device_px as f32 / scale_factor.max(1.0));

                size.height = snapped_height;
                if should_anchor_to_bottom {
                    origin.y += padding;
                }

                // Snap to device pixels to avoid subpixel jitter while resizing.
                // Terminal rendering is grid-based; allowing fractional origins can cause the
                // glyph rasterization to shift between frames, which looks like flicker.
                let scale_factor = window.scale_factor();
                let snap_px = |value: Pixels| Pixels::from((f32::from(value) * scale_factor).floor() / scale_factor);
                origin.x = snap_px(origin.x);
                origin.y = snap_px(origin.y);

                (TerminalBounds::new(px(line_height), cell_width, Bounds { origin, size }), line_height)
            };

            let search_matches = self.terminal.read(cx).matches.clone();

            let background_color = theme.colors().terminal_background;

            let (hover_tooltip, hover_match) = self.terminal.update(cx, |terminal, cx| {
                terminal.set_size(dimensions);
                terminal.sync(window, cx);

                if window.modifiers().secondary()
                    && bounds.contains(&window.mouse_position())
                    && let Some(registered_hover) = self.terminal_view.read(cx).hover.as_ref()
                {
                    if let Some(last_hovered_word) = terminal.last_content.last_hovered_word.as_ref()
                        && registered_hover.hovered_word.id == last_hovered_word.id
                    {
                        (Some(registered_hover.tooltip.clone()), Some(last_hovered_word.word_match))
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                }
            });

            let hyperlink_tooltip = hover_tooltip.map(|hover_tooltip| {
                let offset = dimensions.bounds.origin;
                let mut element =
                    div().size_full().id("terminal-element").tooltip(Tooltip::text(hover_tooltip)).into_any_element();
                element.prepaint_as_root(offset, bounds.size.into(), window, cx);
                element
            });

            let Content { cells, display_offset, cursor_char, selection, cursor, .. } =
                &self.terminal.read(cx).last_content;
            let display_offset = *display_offset;

            // searches, highlights to a single range representations
            // The active match is the selected one; it takes the active fill instead of the selection's.
            let selected_range = selection.map(|selection| selection.point_range());
            let active_match = selected_range.and_then(|selected| search_matches.binary_search(&selected).ok());
            let mut relative_highlighted_ranges = Vec::new();
            for (ix, search_match) in search_matches.iter().enumerate() {
                // The text around the matches is dimmed, so only the active one needs a fill.
                let (color, kind) = if active_match == Some(ix) {
                    (active_match_color, HighlightKind::ActiveMatch)
                } else {
                    (match_border_color, HighlightKind::Match)
                };
                relative_highlighted_ranges.push((*search_match, color, kind));
            }
            if let Some(selected) = selected_range
                && active_match.is_none()
            {
                relative_highlighted_ranges.push((selected, cursor_colors.selection, HighlightKind::Selection));
            }
            let spotlight = (!search_matches.is_empty()).then(|| SearchSpotlight {
                matches: &search_matches,
                active_match,
                match_text: theme.colors().terminal_foreground,
                active_fill: theme.colors().terminal_background.blend(active_match_color),
            });

            // then have that representation be converted to the appropriate highlight data structure

            // Calculate the intersection of the terminal's bounds with the current
            // content mask (the visible viewport after all parent clipping).
            // This allows us to only render cells that are actually visible, which is
            // critical for performance when the terminal is partially clipped.
            let content_bounds = dimensions.bounds;
            let visible_bounds = window.content_mask().bounds;
            let intersection = visible_bounds.intersect(&content_bounds);

            // If the terminal is entirely outside the viewport, skip all cell processing.
            // This handles the case where the terminal has been scrolled past (above or
            // below the viewport), similar to the editor fix in PR #45077 where start_row
            // could exceed max_row when the editor was positioned above the viewport.
            let (rects, batched_text_runs, block_element_rects) =
                if intersection.size.height <= px(0.) || intersection.size.width <= px(0.) {
                    (Vec::new(), Vec::new(), Vec::new())
                } else if intersection == content_bounds {
                    // Fast path: terminal fully visible, no clipping needed.
                    // Avoid grouping/allocation overhead by streaming cells directly.
                    TerminalElement::layout_grid(
                        cells.iter(),
                        0,
                        &text_style,
                        hover_match.as_ref().map(|hover_match| (link_style, hover_match)),
                        minimum_contrast,
                        spotlight.as_ref(),
                    )
                } else {
                    // Calculate which screen rows are visible based on pixel positions.
                    // We filter by screen position (enumerated line group index), not by the
                    // cell's internal line number (which can be negative for scrollback
                    // history).
                    let rows_above_viewport =
                        f32::from((intersection.top() - content_bounds.top()).max(px(0.)) / line_height_px) as usize;
                    let visible_row_count = f32::from((intersection.size.height / line_height_px).ceil()) as usize + 1;

                    TerminalElement::layout_grid(
                        // Group cells by line and filter to only the visible screen rows.
                        // skip() and take() work on enumerated line groups (screen position),
                        // making this work regardless of the actual cell.point.line values.
                        cells
                            .iter()
                            .chunk_by(|c| c.point.line)
                            .into_iter()
                            .skip(rows_above_viewport)
                            .take(visible_row_count)
                            .flat_map(|(_, line_cells)| line_cells),
                        (rows_above_viewport as u32).cast_signed(),
                        &text_style,
                        hover_match.as_ref().map(|hover_match| (link_style, hover_match)),
                        minimum_contrast,
                        spotlight.as_ref(),
                    )
                };

            // Layout cursor. Rectangle is used for IME, so we should lay it out even
            // if we don't end up showing it.
            let cursor_point = DisplayCursor::from(cursor.point, display_offset);
            let cursor_text = {
                let str_trxt = cursor_char.to_string();
                let len = str_trxt.len();
                window.text_system().shape_line(
                    str_trxt.into(),
                    text_style.font_size.to_pixels(window.rem_size()),
                    &[TextRun {
                        len,
                        font: text_style.font(),
                        color: theme.colors().terminal_ansi_background,
                        ..Default::default()
                    }],
                    None,
                )
            };

            // For whitespace, use cell width to avoid cursor stretching.
            // For other characters, use the larger of shaped width and cell width
            // to properly cover wide characters like emojis.
            let cursor_width = if cursor_char.is_whitespace() {
                dimensions.cell_width()
            } else {
                cursor_text.width.max(dimensions.cell_width())
            };

            let ime_cursor_bounds = TerminalElement::cursor_position(cursor_point, dimensions).map(|cursor_position| {
                Bounds { origin: cursor_position, size: size(cursor_width.ceil(), dimensions.line_height) }
            });

            let cursor = if cursor.shape == CursorShape::Hidden {
                None
            } else {
                let focused = self.focused;
                ime_cursor_bounds.map(move |bounds| {
                    let (shape, text) = match cursor.shape {
                        CursorShape::Block if !focused => (EditorCursorShape::Hollow, None),
                        CursorShape::Block => (EditorCursorShape::Block, Some(cursor_text)),
                        CursorShape::Underline if !focused => (EditorCursorShape::Hollow, None),
                        CursorShape::Underline => (EditorCursorShape::Underline, None),
                        CursorShape::Bar if !focused => (EditorCursorShape::Hollow, None),
                        CursorShape::Bar => (EditorCursorShape::Bar, None),
                        CursorShape::HollowBlock => (EditorCursorShape::Hollow, None),
                        CursorShape::Hidden => unreachable!(),
                    };

                    CursorLayout::new(
                        bounds.origin,
                        bounds.size.width,
                        bounds.size.height,
                        theme.cursor_colors().cursor,
                        shape,
                        text,
                    )
                })
            };

            LayoutState {
                hitbox,
                batched_text_runs,
                block_element_rects,
                cursor,
                ime_cursor_bounds,
                background_color,
                dimensions,
                rects,
                relative_highlighted_ranges,
                display_offset,
                hyperlink_tooltip,
                base_text_style: text_style,
            }
        })
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        layout: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let paint_start = Instant::now();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let origin = layout.dimensions.bounds.origin;
            let scale_factor = window.scale_factor();
            let snap_px = |value: Pixels| Pixels::from((f32::from(value) * scale_factor).floor() / scale_factor);
            let origin = point(snap_px(origin.x), snap_px(origin.y));

            let marked_text_cloned: Option<String> = {
                let ime_state = &self.terminal_view.read(cx).ime_state;
                ime_state.as_ref().map(|state| state.marked_text.clone())
            };

            let terminal_input_handler = TerminalInputHandler {
                terminal_view: self.terminal_view.clone(),
                cursor_bounds: layout.ime_cursor_bounds.map(|bounds| bounds + origin),
                workspace: self.workspace.clone(),
            };

            self.register_mouse_listeners(&layout.hitbox, window);
            if window.modifiers().secondary()
                && bounds.contains(&window.mouse_position())
                && self.terminal_view.read(cx).hover.is_some()
            {
                window.set_cursor_style(gpui::CursorStyle::PointingHand, &layout.hitbox);
            } else {
                window.set_cursor_style(gpui::CursorStyle::IBeam, &layout.hitbox);
            }

            let original_cursor = layout.cursor.take();
            let hyperlink_tooltip = layout.hyperlink_tooltip.take();
            self.interactivity.paint(global_id, bounds, Some(&layout.hitbox), window, cx, |_, window, cx| {
                window.handle_input(&self.focus, terminal_input_handler, cx);

                window.on_key_event({
                    let this = self.terminal.clone();
                    move |event: &ModifiersChangedEvent, phase, window, cx| {
                        if phase != DispatchPhase::Bubble {
                            return;
                        }

                        this.update(cx, |term, cx| term.try_modifiers_change(&event.modifiers, window, cx));
                    }
                });

                for rect in &layout.rects {
                    rect.paint(origin, &layout.dimensions, window);
                }

                for (relative_highlighted_range, color, kind) in &layout.relative_highlighted_ranges {
                    if let Some((start_y, highlighted_range_lines)) =
                        to_highlighted_range_lines(relative_highlighted_range, layout, origin)
                    {
                        // Matches (outlined, or filled when active) are boxes; a selection is not.
                        let is_match = *kind != HighlightKind::Selection;
                        let corner_radius =
                            if is_match { MATCH_BOX_CORNER_RADIUS } else { 0.15 } * layout.dimensions.line_height;
                        let mut hr = HighlightedRange {
                            start_y,
                            line_height: layout.dimensions.line_height,
                            lines: highlighted_range_lines,
                            color: *color,
                            corner_radius,
                        };
                        if is_match {
                            hr.inset_single_line(MATCH_BOX_INSET);
                        }
                        hr.paint(*kind != HighlightKind::Match, bounds, window);
                    }
                }

                // Paint batched text runs instead of individual cells
                let text_paint_start = Instant::now();
                for batch in &layout.batched_text_runs {
                    batch.paint(origin, &layout.dimensions, window, cx);
                }
                for block_element_rect in &layout.block_element_rects {
                    block_element_rect.paint(origin, &layout.dimensions, window);
                }
                let text_paint_time = text_paint_start.elapsed();

                if let Some(text_to_mark) = &marked_text_cloned
                    && !text_to_mark.is_empty()
                    && let Some(ime_bounds) = layout.ime_cursor_bounds
                {
                    let ime_position = (ime_bounds + origin).origin;
                    let mut ime_style = layout.base_text_style.clone();
                    ime_style.underline =
                        Some(UnderlineStyle { color: Some(ime_style.color), thickness: px(1.0), wavy: false });

                    let shaped_line = window.text_system().shape_line(
                        text_to_mark.clone().into(),
                        ime_style.font_size.to_pixels(window.rem_size()),
                        &[TextRun {
                            len: text_to_mark.len(),
                            font: ime_style.font(),
                            color: ime_style.color,
                            underline: ime_style.underline,
                            ..Default::default()
                        }],
                        None,
                    );

                    // Paint background to cover terminal text behind marked text
                    let ime_background_bounds =
                        Bounds::new(ime_position, size(shaped_line.width, layout.dimensions.line_height));
                    window.paint_quad(fill(ime_background_bounds, layout.background_color));

                    shaped_line
                        .paint(ime_position, layout.dimensions.line_height, gpui::TextAlign::Left, None, window, cx)
                        .log_err();
                }

                if self.cursor_visible
                    && marked_text_cloned.is_none()
                    && let Some(mut cursor) = original_cursor
                {
                    cursor.paint(origin, window, cx);
                }

                if let Some(mut element) = hyperlink_tooltip {
                    element.paint(window, cx);
                }

                log::debug!(
                    "Terminal paint: {} text runs, {} rects, \
                        text paint took {:?}, total paint took {total_paint_time:?}",
                    layout.batched_text_runs.len(),
                    layout.rects.len(),
                    text_paint_time,
                    total_paint_time = paint_start.elapsed()
                );
            });
        });
    }
}

impl IntoElement for TerminalElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

struct TerminalInputHandler {
    terminal_view: Entity<TerminalView>,
    workspace: WeakEntity<Workspace>,
    cursor_bounds: Option<Bounds<Pixels>>,
}

impl InputHandler for TerminalInputHandler {
    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        // Always return a valid selection for IME positioning,
        // even in ALT_SCREEN mode (fullscreen TUI apps like opencode, vim, etc.)
        // The terminal still has a cursor position that should be used for IME candidate window placement.
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&mut self, _window: &mut Window, cx: &mut App) -> Option<ops::Range<usize>> {
        self.terminal_view.read(cx).marked_text_range()
    }

    fn text_for_range(
        &mut self,
        _: ops::Range<usize>,
        _: &mut Option<ops::Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        None
    }

    fn replace_text_in_range(
        &mut self,
        _replacement_range: Option<ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.terminal_view.update(cx, |view, view_cx| {
            view.clear_marked_text(view_cx);
            view.commit_text(text, view_cx);
        });

        self.workspace
            .update(cx, |this, cx| {
                window.invalidate_character_coordinates();
                let _project = this.project().read(cx);
            })
            .ok();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<ops::Range<usize>>,
        new_text: &str,
        _new_marked_range: Option<ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut App,
    ) {
        self.terminal_view.update(cx, |view, view_cx| {
            view.set_marked_text(new_text.to_owned(), view_cx);
        });
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut App) {
        self.terminal_view.update(cx, |view, view_cx| {
            view.clear_marked_text(view_cx);
        });
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: ops::Range<usize>,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let term_bounds = self.terminal_view.read(cx).terminal_bounds(cx);

        let mut bounds = self.cursor_bounds?;
        let offset_x = term_bounds.cell_width * range_utf16.start as f32;
        bounds.origin.x += offset_x;

        Some(bounds)
    }

    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }

    fn character_index_for_point(
        &mut self,
        _point: GpuiPoint<Pixels>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<usize> {
        None
    }
}

/// A terminal line's height in whole device pixels.
fn line_height_device_px(line_height: f32, scale_factor: f32) -> i32 {
    (line_height * scale_factor).round().max(1.0) as i32
}

fn is_blank(cell: &Cell) -> bool {
    if !matches!(cell.character(), ' ' | '\t') {
        return false;
    }

    if !is_default_background_color(cell.background()) {
        return false;
    }

    if cell.hyperlink().is_some() {
        return false;
    }

    if cell.has_visible_style_modifier() {
        return false;
    }

    true
}

fn to_highlighted_range_lines(
    range: &Range,
    layout: &LayoutState,
    origin: GpuiPoint<Pixels>,
) -> Option<(Pixels, Vec<HighlightedRangeLine>)> {
    // Step 1. Normalize the points to be viewport relative.
    // When display_offset = 1, here's how the grid is arranged:
    //-2,0 -2,1...
    //--- Viewport top
    //-1,0 -1,1...
    //--------- Terminal Top
    // 0,0  0,1...
    // 1,0  1,1...
    //--- Viewport Bottom
    // 2,0  2,1...
    //--------- Terminal Bottom

    // Normalize to viewport relative, from terminal relative.
    // lines are i32s, which are negative above the top left corner of the terminal
    // If the user has scrolled, we use the display_offset to tell us which offset
    // of the grid data we should be looking at. But for the rendering step, we don't
    // want negatives. We want things relative to the 'viewport' (the area of the grid
    // which is currently shown according to the display offset)
    let display_offset = i32::try_from(layout.display_offset).unwrap_or(i32::MAX);
    let unclamped_start_line = range.start().line.saturating_add(display_offset);
    let unclamped_start_column = range.start().column;
    let unclamped_end_line = range.end().line.saturating_add(display_offset);
    let unclamped_end_column = range.end().column;

    // Step 2. Clamp range to viewport, and return None if it doesn't overlap
    if unclamped_end_line < 0 || unclamped_start_line > (layout.dimensions.num_lines() as u32).cast_signed() {
        return None;
    }

    let clamped_start_line = unclamped_start_line.max(0) as usize;

    let clamped_end_line = unclamped_end_line.min((layout.dimensions.num_lines() as u32).cast_signed()) as usize;

    // Convert the start of the range to pixels
    let start_y = origin.y + clamped_start_line as f32 * layout.dimensions.line_height;

    // Step 3. Expand ranges that cross lines into a collection of single-line ranges.
    //  (also convert to pixels)
    let mut highlighted_range_lines = Vec::new();
    for line in clamped_start_line..=clamped_end_line {
        let mut line_start = 0;
        let mut line_end = layout.dimensions.num_columns();

        if line == clamped_start_line && unclamped_start_line >= 0 {
            line_start = unclamped_start_column;
        }
        if line == clamped_end_line && unclamped_end_line <= (layout.dimensions.num_lines() as u32).cast_signed() {
            line_end = unclamped_end_column + 1; // +1 for inclusive
        }

        highlighted_range_lines.push(HighlightedRangeLine {
            start_x: origin.x + line_start as f32 * layout.dimensions.cell_width,
            end_x: origin.x + line_end as f32 * layout.dimensions.cell_width,
        });
    }

    Some((start_y, highlighted_range_lines))
}

/// Converts a 2, 8, or 24 bit color ANSI color to the GPUI equivalent.
fn convert_color(fg: Color, theme: &Theme) -> Hsla {
    let colors = theme.colors();
    match fg {
        // Named and theme defined colors
        Color::Named(color) => match color {
            NamedColor::Black => colors.terminal_ansi_black,
            NamedColor::Red => colors.terminal_ansi_red,
            NamedColor::Green => colors.terminal_ansi_green,
            NamedColor::Yellow => colors.terminal_ansi_yellow,
            NamedColor::Blue => colors.terminal_ansi_blue,
            NamedColor::Magenta => colors.terminal_ansi_magenta,
            NamedColor::Cyan => colors.terminal_ansi_cyan,
            NamedColor::White => colors.terminal_ansi_white,
            NamedColor::BrightBlack => colors.terminal_ansi_bright_black,
            NamedColor::BrightRed => colors.terminal_ansi_bright_red,
            NamedColor::BrightGreen => colors.terminal_ansi_bright_green,
            NamedColor::BrightYellow => colors.terminal_ansi_bright_yellow,
            NamedColor::BrightBlue => colors.terminal_ansi_bright_blue,
            NamedColor::BrightMagenta => colors.terminal_ansi_bright_magenta,
            NamedColor::BrightCyan => colors.terminal_ansi_bright_cyan,
            NamedColor::BrightWhite => colors.terminal_ansi_bright_white,
            NamedColor::Foreground => colors.terminal_foreground,
            NamedColor::Background => colors.terminal_ansi_background,
            NamedColor::Cursor => theme.cursor_colors().cursor,
            NamedColor::DimBlack => colors.terminal_ansi_dim_black,
            NamedColor::DimRed => colors.terminal_ansi_dim_red,
            NamedColor::DimGreen => colors.terminal_ansi_dim_green,
            NamedColor::DimYellow => colors.terminal_ansi_dim_yellow,
            NamedColor::DimBlue => colors.terminal_ansi_dim_blue,
            NamedColor::DimMagenta => colors.terminal_ansi_dim_magenta,
            NamedColor::DimCyan => colors.terminal_ansi_dim_cyan,
            NamedColor::DimWhite => colors.terminal_ansi_dim_white,
            NamedColor::BrightForeground => colors.terminal_bright_foreground,
            NamedColor::DimForeground => colors.terminal_dim_foreground,
        },
        // 'True' colors
        Color::Spec(rgb) => terminal::rgba_color(rgb.r, rgb.g, rgb.b),
        // 8 bit, indexed colors
        Color::Indexed(i) => terminal::get_color_at_index(i as usize, theme),
    }
}

/// `ensure_minimum_contrast`, computed once per color pair of a grid.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HighlightKind {
    Selection,
    /// Outlined.
    Match,
    /// Filled.
    ActiveMatch,
}

/// Search matches over the grid: text outside them fades so they stand out, and text in them
/// takes one color, kept readable against the active match's fill.
struct SearchSpotlight<'a> {
    /// In grid order.
    matches: &'a [Range],
    active_match: Option<usize>,
    match_text: Hsla,
    active_fill: Hsla,
}

impl SearchSpotlight<'_> {
    /// The color for text at `point`. `match_ix` is the caller's cursor into the matches;
    /// points must come in grid order.
    fn text_color(&self, match_ix: &mut usize, point: Point, color: Hsla) -> Hsla {
        while self.matches.get(*match_ix).is_some_and(|range| range.end() < point) {
            *match_ix += 1;
        }
        if !self.matches.get(*match_ix).is_some_and(|range| range.start() <= point) {
            color.opacity(SPOTLIGHT_DIM)
        } else if self.active_match == Some(*match_ix) {
            ensure_minimum_contrast(self.match_text, self.active_fill, theme::contrast::MINIMUM_CONTRAST)
        } else {
            self.match_text
        }
    }
}

fn cached_minimum_contrast(
    cache: &mut FxHashMap<(Hsla, Hsla), Hsla>,
    fg: Hsla,
    bg: Hsla,
    minimum_contrast: f32,
) -> Hsla {
    if minimum_contrast <= 0.0 {
        return fg;
    }
    *cache.entry((fg, bg)).or_insert_with(|| ensure_minimum_contrast(fg, bg, minimum_contrast))
}

#[cfg(test)]
mod tests {
    use gpui::hsla;

    use super::*;

    #[test]
    fn line_height_rounds_to_whole_device_pixels() {
        assert_eq!(line_height_device_px(17.3, 2.0), 35);
        assert_eq!(line_height_device_px(17.2, 1.0), 17);
        assert_eq!(line_height_device_px(0.1, 1.0), 1);
    }

    /// The text of each run `layout_grid` builds for `lines`, one grid line per string.
    fn run_texts(lines: &[&str]) -> Vec<String> {
        let cells = lines.iter().enumerate().flat_map(|(line, text)| {
            text.chars().enumerate().map(move |(column, c)| IndexedCell {
                point: Point::new((line as u32).cast_signed(), column),
                cell: Cell::from(c),
            })
        });
        let (_, runs, _) = TerminalElement::layout_grid(cells, 0, &TextStyle::default(), None, 0.0, None);
        runs.into_iter().map(|run| run.text).collect()
    }

    #[test]
    fn search_spotlight_dims_outside_matches_and_recolors_the_active_one() {
        let white = hsla(0., 0., 1., 1.);
        let gray = hsla(0., 0., 0.6, 1.);
        let range = |start: usize, end: usize| Range::new(Point::new(0, start), Point::new(0, end));
        let matches = [range(2, 3), range(6, 7)];
        let spotlight =
            SearchSpotlight { matches: &matches, active_match: Some(1), match_text: white, active_fill: white };
        let mut match_ix = 0;
        let colors: Vec<_> =
            (0..9).map(|column| spotlight.text_color(&mut match_ix, Point::new(0, column), gray)).collect();
        let dim = gray.opacity(SPOTLIGHT_DIM);
        assert_eq!(colors[..6], [dim, dim, white, white, dim, dim]);
        // White on the white active fill is unreadable, so it is recoloured.
        assert!(colors[6] != white && colors[6] != dim && colors[6] == colors[7]);
        assert_eq!(colors[8], dim);
    }

    #[test]
    fn layout_grid_draws_tab_cells_as_spaces() {
        assert_eq!(run_texts(&["\tab", "a\tb"]), ["ab", "a b"]);
    }

    #[test]
    fn layout_grid_keeps_spaced_words_in_one_run_per_line() {
        assert_eq!(run_texts(&["test result: ok.   ", "  next  line"]), ["test result: ok.", "next  line"]);
        assert_eq!(run_texts(&["     "]), Vec::<String>::new());
    }

    #[test]
    fn blanks_are_bridged_only_in_plain_runs() {
        let run = |style: TextRun| BatchedTextRun::new_from_char(LayoutPoint::new(0, 2), 'a', style, px(12.).into());
        let plain = run(TextRun::default());
        assert!(plain.can_bridge_blanks());
        assert_eq!(plain.end_column(), 3);
        assert!(!run(TextRun { underline: Some(UnderlineStyle::default()), ..TextRun::default() }).can_bridge_blanks());
        assert!(
            !run(TextRun { strikethrough: Some(StrikethroughStyle::default()), ..TextRun::default() })
                .can_bridge_blanks()
        );
        assert!(
            !run(TextRun { background_color: Some(hsla(0., 1., 0.5, 1.)), ..TextRun::default() }).can_bridge_blanks()
        );
    }

    #[test]
    fn cached_minimum_contrast_matches_uncached_per_color_pair() {
        let gray = hsla(0., 0., 0.35, 1.);
        let white = hsla(0., 0., 1., 1.);
        let black = hsla(0., 0., 0., 1.);
        let pairs = [(gray, black), (white, black), (gray, white), (black, black)];
        for minimum_contrast in [0.0, 45.0, 90.0] {
            let mut cache = FxHashMap::default();
            for (fg, bg) in pairs.iter().chain(pairs.iter().rev()) {
                let expected = ensure_minimum_contrast(*fg, *bg, minimum_contrast);
                assert_eq!(cached_minimum_contrast(&mut cache, *fg, *bg, minimum_contrast), expected);
                assert_eq!(cache.get(&(*fg, *bg)), (minimum_contrast > 0.0).then_some(&expected));
            }
        }
        // A hit returns the stored color without recomputing.
        let mut cache = FxHashMap::from_iter([((gray, black), white)]);
        assert_eq!(cached_minimum_contrast(&mut cache, gray, black, 45.0), white);
    }
}
