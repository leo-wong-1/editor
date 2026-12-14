use std::borrow::Cow;
use std::cell::OnceCell;
use std::io;
use std::mem::MaybeUninit;
use std::ops::RangeInclusive;
use std::os::fd::AsRawFd as _;
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;

use alacritty_terminal::event::Event as AlacTermEvent;
use alacritty_terminal::event::EventListener;
use alacritty_terminal::event::Notify as _;
use alacritty_terminal::event::WindowSize;
use alacritty_terminal::event_loop::EventLoop;
use alacritty_terminal::event_loop::Msg;
use alacritty_terminal::event_loop::Notifier;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::grid::Grid;
use alacritty_terminal::grid::Scroll as AlacScroll;
use alacritty_terminal::index::Boundary;
use alacritty_terminal::index::Column;
use alacritty_terminal::index::Direction as AlacDirection;
use alacritty_terminal::index::Line;
use alacritty_terminal::index::Point as AlacPoint;
use alacritty_terminal::selection::Selection as AlacSelection;
use alacritty_terminal::selection::SelectionRange as AlacSelectionRange;
use alacritty_terminal::selection::SelectionType as AlacSelectionType;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::Config;
use alacritty_terminal::term::RenderableCursor;
use alacritty_terminal::term::SEMANTIC_ESCAPE_CHARS;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Cell as AlacCell;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::cell::Hyperlink as AlacHyperlink;
use alacritty_terminal::term::search::Match;
use alacritty_terminal::term::search::RegexIter;
use alacritty_terminal::term::search::RegexSearch;
use alacritty_terminal::tty;
use alacritty_terminal::vi_mode::ViModeCursor;
use alacritty_terminal::vi_mode::ViMotion as AlacViMotion;
use alacritty_terminal::vte::ansi::ClearMode;
use alacritty_terminal::vte::ansi::CursorShape as AlacCursorShape;
use alacritty_terminal::vte::ansi::CursorStyle as AlacCursorStyle;
use exception::Exception;
use exception::exception;
use futures::channel::mpsc::UnboundedSender;
use vte::ansi::Handler as _;

use crate::Cell;
use crate::Color;
use crate::Content;
use crate::Cursor;
use crate::CursorShape;
use crate::GridLinesChange;
use crate::HoveredWord;
use crate::Hyperlink;
use crate::IndexedCell;
use crate::Modes;
use crate::Point;
use crate::PtyEvent;
use crate::Range;
use crate::Scroll;
use crate::Search;
use crate::Selection;
use crate::SelectionRange;
use crate::SelectionSide;
use crate::SelectionType;
use crate::TerminalBackendEvent;
use crate::TerminalBounds;
use crate::ViMotion;
use crate::pty_info::ProcessIdGetter;
use crate::terminal_settings::CursorShape as SettingsCursorShape;

mod hyperlinks;

pub(super) use hyperlinks::HyperlinkMatch;
pub(super) use hyperlinks::RegexSearches;

pub(super) type AlacrittyPty = tty::Pty;
pub(super) type AlacrittyTerm = Term<ZedListener>;
pub(super) type AlacrittyTermConfig = Config;
pub(super) type AlacrittyTermLock = FairMutex<AlacrittyTerm>;
pub(super) type AlacrittyCell = AlacCell;
pub(super) type AlacrittyHyperlink = AlacHyperlink;

#[derive(Clone)]
pub(super) struct ZedListener {
    sender: UnboundedSender<PtyEvent>,
    generation: u64,
}

#[derive(Clone, Debug)]
pub(super) struct AlacrittySearch {
    search: RegexSearch,
}

impl From<&AlacrittyPty> for ProcessIdGetter {
    fn from(pty: &AlacrittyPty) -> Self {
        Self::new(pty.file().as_raw_fd(), pty.child().id())
    }
}

pub(super) struct PtySender {
    notifier: Notifier,
}

impl PtySender {
    pub(super) fn notify(&self, input: impl Into<Cow<'static, [u8]>>) {
        self.notifier.notify(input);
    }

    pub(super) fn resize(&self, bounds: TerminalBounds) {
        if let Err(error) = self.notifier.0.send(Msg::Resize(window_size_from_terminal_bounds(bounds))) {
            log::error!("failed to resize alacritty pty: {error:#}");
        }
    }

    pub(super) fn shutdown(&self) {
        if let Err(error) = self.notifier.0.send(Msg::Shutdown) {
            log::debug!("failed to shut down alacritty pty loop: {error:#}");
        }
    }
}

fn window_size_from_terminal_bounds(bounds: TerminalBounds) -> WindowSize {
    WindowSize {
        num_lines: bounds.num_lines() as u16,
        num_cols: bounds.num_columns() as u16,
        cell_width: f32::from(bounds.cell_width()) as u16,
        cell_height: f32::from(bounds.line_height()) as u16,
    }
}

pub(super) fn pty_term_config(scrolling_history: usize, cursor_shape: SettingsCursorShape) -> AlacrittyTermConfig {
    Config {
        scrolling_history,
        default_cursor_style: alacritty_cursor_style(cursor_shape),
        semantic_escape_chars: format!("{SEMANTIC_ESCAPE_CHARS}─"),
        ..Config::default()
    }
}

pub(super) const fn set_default_cursor_style(config: &mut AlacrittyTermConfig, cursor_shape: SettingsCursorShape) {
    config.default_cursor_style = alacritty_cursor_style(cursor_shape);
}

pub(super) fn apply_config(term: &AlacrittyTermLock, config: &AlacrittyTermConfig) {
    term.lock().set_options(config.clone());
}

/// Signal mask captured on the foreground thread and applied to PTY children.
#[derive(Clone, Copy)]
pub(super) struct SignalMask(libc::sigset_t);

pub(super) fn current_child_signal_mask() -> io::Result<SignalMask> {
    let mut signal_set = MaybeUninit::<libc::sigset_t>::uninit();
    // `pthread_sigmask` may only write part of `sigset_t`; start from an empty set.
    if unsafe { libc::sigemptyset(signal_set.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let result = unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, ptr::null(), signal_set.as_mut_ptr()) };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(SignalMask(unsafe { signal_set.assume_init() }))
}

/// Sets the calling thread's signal mask, returning the previous one.
fn swap_thread_signal_mask(mask: &SignalMask) -> io::Result<SignalMask> {
    let mut previous = MaybeUninit::<libc::sigset_t>::uninit();
    if unsafe { libc::sigemptyset(previous.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let result = unsafe { libc::pthread_sigmask(libc::SIG_SETMASK, &raw const mask.0, previous.as_mut_ptr()) };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }
    Ok(SignalMask(unsafe { previous.assume_init() }))
}

pub(super) fn pty_options(
    shell: Option<(String, Vec<String>)>,
    working_directory: Option<PathBuf>,
    env: impl IntoIterator<Item = (String, String)>,
) -> tty::Options {
    tty::Options {
        shell: shell.map(|(program, args)| tty::Shell::new(program, args)),
        working_directory,
        drain_on_exit: true,
        env: env.into_iter().collect(),
    }
}

/// A forked child inherits the spawning thread's signal mask and GCD threads block signals like
/// `SIGINT`, so `child_signal_mask` is swapped in on this thread for the spawn.
pub(super) fn open_pty(
    options: &tty::Options,
    bounds: TerminalBounds,
    window_id: u64,
    child_signal_mask: Option<SignalMask>,
) -> io::Result<AlacrittyPty> {
    let previous_mask = child_signal_mask.as_ref().map(swap_thread_signal_mask).transpose()?;
    let pty = tty::new(options, window_size_from_terminal_bounds(bounds), window_id);
    if let Some(previous_mask) = previous_mask {
        swap_thread_signal_mask(&previous_mask)?;
    }
    pty
}

pub(super) fn new_term(
    config: &AlacrittyTermConfig,
    bounds: TerminalBounds,
    events_tx: UnboundedSender<PtyEvent>,
    generation: u64,
) -> Arc<AlacrittyTermLock> {
    Arc::new(FairMutex::new(Term::new(config.clone(), &bounds, ZedListener { sender: events_tx, generation })))
}

pub(super) fn spawn_event_loop(
    term: Arc<AlacrittyTermLock>,
    events_tx: UnboundedSender<PtyEvent>,
    pty: AlacrittyPty,
    drain_on_exit: bool,
) -> Result<PtySender, Exception> {
    let event_loop = EventLoop::new(term, ZedListener { sender: events_tx, generation: 0 }, pty, drain_on_exit, false)
        .map_err(|error| exception!(source = error, "failed to create event loop"))?;
    let pty_tx = event_loop.channel();
    let _io_thread = event_loop.spawn();

    Ok(PtySender { notifier: Notifier(pty_tx) })
}

pub(super) fn resize(term: &mut AlacrittyTerm, bounds: TerminalBounds) {
    term.resize(bounds);
}

pub(super) fn display_offset(term: &AlacrittyTerm) -> usize {
    term.grid().display_offset()
}

pub(super) fn scroll_display(term: &mut AlacrittyTerm, scroll: Scroll) {
    term.scroll_display(scroll.to_alacritty());
}

pub(super) fn set_selection(term: &mut AlacrittyTerm, selection: Option<&Selection>) {
    term.selection = selection.map(Selection::to_alacritty);
}

pub(super) fn update_selection(term: &mut AlacrittyTerm, point: Point, side: SelectionSide) -> bool {
    let Some(mut selection) = term.selection.take() else {
        return false;
    };
    selection.update(point.to_alacritty(), side.to_alacritty());
    term.selection = Some(selection);
    true
}

pub(super) fn has_text_at(term: &AlacrittyTerm, point: Point) -> bool {
    let c = term.grid()[point.to_alacritty()].c;
    !c.is_whitespace() && c != '\0'
}

pub(super) fn selection_text(term: &AlacrittyTerm) -> Option<String> {
    term.selection_to_string()
}

pub(super) fn scroll_to_point(term: &mut AlacrittyTerm, point: Point) {
    term.scroll_to_point(point.to_alacritty());
}

pub(super) fn vi_goto_point(term: &mut AlacrittyTerm, point: Point) {
    term.vi_goto_point(point.to_alacritty());
}

pub(super) fn toggle_vi_mode(term: &mut AlacrittyTerm) {
    term.toggle_vi_mode();
}

pub(super) fn vi_motion(term: &mut AlacrittyTerm, motion: ViMotion) {
    term.vi_motion(motion.to_alacritty());
}

const fn alacritty_cursor_style(cursor_shape: SettingsCursorShape) -> AlacCursorStyle {
    AlacCursorStyle { shape: alacritty_cursor_shape(cursor_shape), blinking: false }
}

const fn alacritty_cursor_shape(cursor_shape: SettingsCursorShape) -> AlacCursorShape {
    match cursor_shape {
        SettingsCursorShape::Block => AlacCursorShape::Block,
        SettingsCursorShape::Underline => AlacCursorShape::Underline,
        SettingsCursorShape::Bar => AlacCursorShape::Beam,
        SettingsCursorShape::Hollow => AlacCursorShape::HollowBlock,
    }
}

impl Dimensions for TerminalBounds {
    /// Meant to be the back buffer's length, but only resizing uses this trait and
    /// never calls it.
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        self.num_lines()
    }

    fn columns(&self) -> usize {
        self.num_columns()
    }
}

impl From<AlacTermEvent> for TerminalBackendEvent {
    fn from(event: AlacTermEvent) -> Self {
        match event {
            AlacTermEvent::MouseCursorDirty => Self::MouseCursorDirty,
            AlacTermEvent::Title(title) => Self::Title(title),
            AlacTermEvent::ResetTitle => Self::ResetTitle,
            AlacTermEvent::ClipboardStore(_, data) => Self::ClipboardStore(data),
            AlacTermEvent::ClipboardLoad(_, format) => Self::ClipboardLoad(format),
            AlacTermEvent::ColorRequest(index, format) => Self::ColorRequest(index, format),
            AlacTermEvent::PtyWrite(output) => Self::PtyWrite(output),
            AlacTermEvent::TextAreaSizeRequest(format) => {
                Self::TextAreaSizeRequest(Arc::new(move |bounds| format(window_size_from_terminal_bounds(bounds))))
            }
            AlacTermEvent::CursorBlinkingChange => Self::CursorBlinkingChange,
            AlacTermEvent::Wakeup => Self::Wakeup,
            AlacTermEvent::Bell => Self::Bell,
            AlacTermEvent::Exit => Self::Exit,
            AlacTermEvent::ChildExit(status) => Self::ChildExit(status),
        }
    }
}

impl EventListener for ZedListener {
    fn send_event(&self, event: AlacTermEvent) {
        self.sender.unbounded_send(PtyEvent::Event(event.into(), self.generation)).ok();
    }
}

impl Scroll {
    const fn to_alacritty(self) -> AlacScroll {
        match self {
            Self::Delta(delta) => AlacScroll::Delta(delta),
            Self::PageUp => AlacScroll::PageUp,
            Self::PageDown => AlacScroll::PageDown,
            Self::Top => AlacScroll::Top,
            Self::Bottom => AlacScroll::Bottom,
        }
    }
}

impl ViMotion {
    const fn to_alacritty(self) -> AlacViMotion {
        match self {
            Self::Up => AlacViMotion::Up,
            Self::Down => AlacViMotion::Down,
            Self::Left => AlacViMotion::Left,
            Self::Right => AlacViMotion::Right,
            Self::First => AlacViMotion::First,
            Self::Last => AlacViMotion::Last,
            Self::FirstOccupied => AlacViMotion::FirstOccupied,
            Self::High => AlacViMotion::High,
            Self::Middle => AlacViMotion::Middle,
            Self::Low => AlacViMotion::Low,
            Self::WordLeft => AlacViMotion::WordLeft,
            Self::WordRight => AlacViMotion::WordRight,
            Self::WordRightEnd => AlacViMotion::WordRightEnd,
            Self::Bracket => AlacViMotion::Bracket,
            Self::ParagraphUp => AlacViMotion::ParagraphUp,
            Self::ParagraphDown => AlacViMotion::ParagraphDown,
        }
    }
}

impl Search {
    pub fn new(search: &str) -> Option<Self> {
        Some(Self { search: AlacrittySearch { search: RegexSearch::new(search).ok()? } })
    }

    fn into_alacritty(self) -> RegexSearch {
        self.search.search
    }
}

impl SelectionSide {
    const fn to_alacritty(self) -> AlacDirection {
        match self {
            Self::Left => AlacDirection::Left,
            Self::Right => AlacDirection::Right,
        }
    }
}

impl SelectionType {
    const fn to_alacritty(self) -> AlacSelectionType {
        match self {
            Self::Simple => AlacSelectionType::Simple,
            Self::Semantic => AlacSelectionType::Semantic,
            Self::Lines => AlacSelectionType::Lines,
        }
    }
}

impl Selection {
    fn to_alacritty(&self) -> AlacSelection {
        let mut selection =
            AlacSelection::new(self.ty.to_alacritty(), self.start.point.to_alacritty(), self.start.side.to_alacritty());
        if self.start.point != self.end.point || self.start.side != self.end.side {
            selection.update(self.end.point.to_alacritty(), self.end.side.to_alacritty());
        }
        selection
    }
}

impl Hyperlink {
    pub(crate) fn uri(&self) -> &str {
        self.0.uri()
    }
}

const fn terminal_hyperlink_from_alacritty(hyperlink: AlacHyperlink) -> Hyperlink {
    Hyperlink(hyperlink)
}

impl From<Hyperlink> for AlacHyperlink {
    fn from(hyperlink: Hyperlink) -> Self {
        hyperlink.0
    }
}

fn terminal_cell_from_alacritty(cell: &AlacCell) -> Cell {
    Cell { cell: cell.clone() }
}

/// A default-styled cell holding `c`.
impl From<char> for Cell {
    fn from(c: char) -> Self {
        Self { cell: AlacCell { c, ..AlacCell::default() } }
    }
}

impl Cell {
    #[inline]
    pub const fn character(&self) -> char {
        self.cell.c
    }

    #[inline]
    pub const fn foreground(&self) -> Color {
        self.cell.fg
    }

    #[inline]
    pub const fn background(&self) -> Color {
        self.cell.bg
    }

    #[inline]
    pub fn zerowidth(&self) -> Option<&[char]> {
        self.cell.zerowidth()
    }

    #[inline]
    pub fn hyperlink(&self) -> Option<Hyperlink> {
        self.cell.hyperlink().map(terminal_hyperlink_from_alacritty)
    }

    #[inline]
    pub const fn is_inverse(&self) -> bool {
        self.cell.flags.contains(Flags::INVERSE)
    }

    #[inline]
    pub const fn is_wide_char_spacer(&self) -> bool {
        self.cell.flags.contains(Flags::WIDE_CHAR_SPACER)
    }

    #[inline]
    pub const fn is_dim(&self) -> bool {
        self.cell.flags.intersects(Flags::DIM)
    }

    #[inline]
    pub const fn has_underline(&self) -> bool {
        self.cell.flags.intersects(Flags::ALL_UNDERLINES)
    }

    #[inline]
    pub const fn has_undercurl(&self) -> bool {
        self.cell.flags.contains(Flags::UNDERCURL)
    }

    #[inline]
    pub const fn has_strikeout(&self) -> bool {
        self.cell.flags.intersects(Flags::STRIKEOUT)
    }

    #[inline]
    pub const fn is_bold(&self) -> bool {
        self.cell.flags.intersects(Flags::BOLD)
    }

    #[inline]
    pub const fn is_italic(&self) -> bool {
        self.cell.flags.intersects(Flags::ITALIC)
    }

    #[inline]
    pub fn has_visible_style_modifier(&self) -> bool {
        self.cell.flags.intersects(Flags::ALL_UNDERLINES | Flags::INVERSE | Flags::STRIKEOUT)
    }
}

const fn terminal_modes_from_alacritty(mode: TermMode) -> Modes {
    let mut terminal_modes = Modes::empty();
    add_terminal_mode(&mut terminal_modes, mode, TermMode::APP_CURSOR, Modes::APP_CURSOR);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::APP_KEYPAD, Modes::APP_KEYPAD);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::SHOW_CURSOR, Modes::SHOW_CURSOR);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::LINE_WRAP, Modes::LINE_WRAP);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::ORIGIN, Modes::ORIGIN);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::INSERT, Modes::INSERT);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::LINE_FEED_NEW_LINE, Modes::LINE_FEED_NEW_LINE);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::FOCUS_IN_OUT, Modes::FOCUS_IN_OUT);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::ALTERNATE_SCROLL, Modes::ALTERNATE_SCROLL);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::BRACKETED_PASTE, Modes::BRACKETED_PASTE);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::SGR_MOUSE, Modes::SGR_MOUSE);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::UTF8_MOUSE, Modes::UTF8_MOUSE);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::ALT_SCREEN, Modes::ALT_SCREEN);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::MOUSE_REPORT_CLICK, Modes::MOUSE_REPORT_CLICK);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::MOUSE_DRAG, Modes::MOUSE_DRAG);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::MOUSE_MOTION, Modes::MOUSE_MOTION);
    add_terminal_mode(&mut terminal_modes, mode, TermMode::VI, Modes::VI);
    terminal_modes
}

const fn add_terminal_mode(
    terminal_modes: &mut Modes,
    alacritty_modes: TermMode,
    alacritty_mode: TermMode,
    terminal_mode: Modes,
) {
    if alacritty_modes.contains(alacritty_mode) {
        terminal_modes.insert(terminal_mode);
    }
}

impl Cursor {
    const fn from_alacritty(cursor: RenderableCursor) -> Self {
        Self {
            shape: terminal_cursor_shape_from_alacritty(cursor.shape),
            point: terminal_point_from_alacritty(cursor.point),
        }
    }
}

const fn terminal_cursor_shape_from_alacritty(shape: AlacCursorShape) -> CursorShape {
    match shape {
        AlacCursorShape::Block => CursorShape::Block,
        AlacCursorShape::Underline => CursorShape::Underline,
        AlacCursorShape::Beam => CursorShape::Bar,
        AlacCursorShape::HollowBlock => CursorShape::HollowBlock,
        AlacCursorShape::Hidden => CursorShape::Hidden,
    }
}

impl Point {
    fn to_alacritty(self) -> AlacPoint {
        AlacPoint::new(Line(self.line), Column(self.column))
    }
}

const fn terminal_point_from_alacritty(point: AlacPoint) -> Point {
    Point { line: point.line.0, column: point.column.0 }
}

impl Range {
    const fn from_alacritty(range: RangeInclusive<AlacPoint>) -> Self {
        Self { start: terminal_point_from_alacritty(*range.start()), end: terminal_point_from_alacritty(*range.end()) }
    }
}

const fn terminal_selection_range_from_alacritty(range: AlacSelectionRange) -> SelectionRange {
    SelectionRange {
        start: terminal_point_from_alacritty(range.start),
        end: terminal_point_from_alacritty(range.end),
        is_block: range.is_block,
    }
}

pub(super) fn clear_saved_screen(term: &mut Term<ZedListener>) {
    term.clear_screen(ClearMode::Saved);

    let cursor = term.grid().cursor.point;

    term.grid_mut().reset_region(..cursor.line);

    let line = term.grid()[cursor.line][..Column(term.grid().columns())]
        .iter()
        .cloned()
        .enumerate()
        .collect::<Vec<(usize, AlacCell)>>();

    for (index, cell) in line {
        term.grid_mut()[Line(0)][Column(index)] = cell;
    }

    term.grid_mut().cursor.point = AlacPoint::new(Line(0), term.grid_mut().cursor.point.column);
    let new_cursor = term.grid().cursor.point;

    if (new_cursor.line.0 as usize) < term.screen_lines() - 1 {
        term.grid_mut().reset_region((new_cursor.line + 1)..);
    }
}

fn adjusted_last_hovered_word(grid: &Grid<AlacCell>, last_content: &Content) -> (Option<HoveredWord>, GridLinesChange) {
    let grid_size_changed = grid.columns() != last_content.columns || grid.screen_lines() != last_content.screen_lines;

    let Some(total_lines_delta) = grid.total_lines().checked_signed_diff(last_content.total_lines) else {
        return (None, GridLinesChange::Unchanged);
    };

    let Some(display_offset_delta) = grid.display_offset().checked_signed_diff(last_content.display_offset) else {
        return (None, GridLinesChange::Unchanged);
    };

    let grid_visible_lines_changed = total_lines_delta != display_offset_delta;

    let grid_lines_change = if grid_size_changed || grid_visible_lines_changed {
        GridLinesChange::Changed
    } else {
        GridLinesChange::Unchanged
    };

    let hovered_word = if let Some(last_hovered_word) = last_content.last_hovered_word.as_ref()
        && grid_lines_change == GridLinesChange::Unchanged
    {
        if total_lines_delta == 0 {
            // Viewport and content are the same, we can reuse existing match
            Some(last_hovered_word.clone())
        } else {
            // Content is changed, but viewport is shifted the same, reuse
            // the match, but need to shift the match lines by the same amount.
            let mut adjusted_hovered_word = last_hovered_word.clone();
            adjusted_hovered_word.word_match = Range::new(
                Point::new(
                    last_hovered_word.word_match.start().line - display_offset_delta as i32,
                    last_hovered_word.word_match.start().column,
                ),
                Point::new(
                    last_hovered_word.word_match.end().line - display_offset_delta as i32,
                    last_hovered_word.word_match.end().column,
                ),
            );

            Some(adjusted_hovered_word)
        }
    } else {
        None
    };

    (hovered_word, grid_lines_change)
}

pub(super) fn make_content(term: &Term<ZedListener>, last_content: &Content) -> Content {
    let content = term.renderable_content();

    let estimated_size = content.display_iter.size_hint().0;
    let mut cells = Vec::with_capacity(estimated_size);

    cells.extend(content.display_iter.map(|ic| IndexedCell {
        point: terminal_point_from_alacritty(ic.point),
        cell: terminal_cell_from_alacritty(ic.cell),
    }));

    let grid = term.grid();
    let (last_hovered_word, grid_lines_change) = adjusted_last_hovered_word(grid, last_content);

    let bottom_line = (term.screen_lines() as u32).cast_signed() - 1 - (content.display_offset as u32).cast_signed();
    let bottom_row_occupied = content.cursor.point.line.0 >= bottom_line
        || cells
            .iter()
            .rev()
            .take_while(|cell| cell.point.line >= bottom_line)
            .any(|cell| cell.cell.character() != ' ');

    Content {
        cells,
        mode: terminal_modes_from_alacritty(content.mode),
        total_lines: grid.total_lines(),
        display_offset: grid.display_offset(),
        columns: grid.columns(),
        screen_lines: grid.screen_lines(),
        selection_text: OnceCell::new(),
        selection: content.selection.map(terminal_selection_range_from_alacritty),
        cursor: Cursor::from_alacritty(content.cursor),
        cursor_char: term.grid()[content.cursor.point].c,
        terminal_bounds: last_content.terminal_bounds,
        last_hovered_word,
        grid_lines_change,
        scrolled_to_bottom: content.display_offset == 0,
        bottom_row_occupied,
    }
}

pub(super) fn total_lines(term: &Term<ZedListener>) -> usize {
    term.total_lines()
}

pub(super) fn screen_lines(term: &Term<ZedListener>) -> usize {
    term.screen_lines()
}

pub(super) fn full_content_range(term: &Term<ZedListener>) -> Range {
    let start = AlacPoint::new(term.topmost_line(), Column(0));
    let end = AlacPoint::new(term.bottommost_line(), term.last_column());
    Range::from_alacritty(start..=end)
}

pub(super) fn update_vi_cursor_for_scroll(term: &mut Term<ZedListener>, scroll: Scroll) {
    match scroll {
        Scroll::Delta(delta) => {
            term.vi_mode_cursor = term.vi_mode_cursor.scroll(term, delta);
        }
        Scroll::PageUp => {
            let lines = (term.screen_lines() as u32).cast_signed();
            term.vi_mode_cursor = term.vi_mode_cursor.scroll(term, lines);
        }
        Scroll::PageDown => {
            let lines = -((term.screen_lines() as u32).cast_signed());
            term.vi_mode_cursor = term.vi_mode_cursor.scroll(term, lines);
        }
        Scroll::Top => {
            let point = AlacPoint::new(term.topmost_line(), Column(0));
            term.vi_mode_cursor = ViModeCursor::new(point);
        }
        Scroll::Bottom => {
            let point = AlacPoint::new(term.bottommost_line(), Column(0));
            term.vi_mode_cursor = ViModeCursor::new(point);
        }
    }
}

pub(super) fn update_selection_to_vi_cursor(term: &mut Term<ZedListener>) -> Option<Point> {
    let mut selection = term.selection.take()?;
    let point = term.vi_mode_cursor.point;
    selection.update(point, AlacDirection::Right);
    term.selection = Some(selection);
    Some(terminal_point_from_alacritty(point))
}

pub(super) fn find_from_terminal_point(
    term: &AlacrittyTerm,
    point: Point,
    regex_searches: &mut RegexSearches,
) -> Option<HyperlinkMatch> {
    let point = point.to_alacritty().grid_clamp(term, Boundary::Grid);
    hyperlinks::find_from_grid_point(term, point, regex_searches)
}

pub(super) fn search_matches(term: &AlacrittyTerm, searcher: Search) -> Vec<Range> {
    let mut searcher = searcher.into_alacritty();
    all_search_matches(term, &mut searcher).map(Range::from_alacritty).collect()
}

fn all_search_matches<'a, T>(term: &'a Term<T>, regex: &'a mut RegexSearch) -> impl Iterator<Item = Match> + 'a {
    let start = AlacPoint::new(term.grid().topmost_line(), Column(0));
    let end = AlacPoint::new(term.grid().bottommost_line(), term.grid().last_column());
    RegexIter::new(start, end, AlacDirection::Right, term, regex)
}

#[cfg(test)]
mod tests {
    use futures::channel::mpsc::unbounded;

    use super::*;

    #[test]
    fn cell_from_char_is_default_styled() {
        let cell = Cell::from('x');
        assert_eq!(cell.character(), 'x');
        assert_eq!(Cell { cell: AlacCell { c: 'x', ..AlacCell::default() } }, cell);
    }

    #[test]
    fn has_text_at_skips_blank_cells() {
        let (tx, _rx) = unbounded();
        let term = new_term(&Config::default(), TerminalBounds::default(), tx, 0);
        let mut term = term.lock();
        term.grid_mut()[AlacPoint::new(Line(0), Column(1))].c = 'x';
        assert!(has_text_at(&term, Point::new(0, 1)));
        assert!(!has_text_at(&term, Point::new(0, 0)));
        term.grid_mut()[AlacPoint::new(Line(0), Column(2))].c = '\0';
        assert!(!has_text_at(&term, Point::new(0, 2)));
    }

    #[test]
    fn make_content_leaves_selection_text_to_the_reader() {
        let (tx, _rx) = unbounded();
        let term = new_term(&Config::default(), TerminalBounds::default(), tx, 0);
        let mut term = term.lock();
        for (column, c) in "one two".chars().enumerate() {
            term.grid_mut()[AlacPoint::new(Line(0), Column(column))].c = c;
        }
        let selection = Selection::simple_range(Range::new(Point::new(0, 0), Point::new(0, 2)));
        set_selection(&mut term, Some(&selection));
        let content = make_content(&term, &Content::default());
        assert!(content.selection.is_some());
        assert!(content.selection_text.get().is_none());
        assert_eq!(selection_text(&term).as_deref(), Some("one"));
    }
}
