mod app_menu;
mod keystroke;

use std::borrow::Cow;
use std::collections::hash_map::Entry;
use std::fmt;
use std::fmt::Debug;
use std::hash::Hash;
use std::hash::Hasher;
use std::io::Cursor;
use std::ops;
use std::ops::Range;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub use app_menu::Menu;
pub use app_menu::MenuItem;
pub use app_menu::OsAction;
pub use app_menu::OsMenu;
pub use app_menu::SystemMenuType;
pub(crate) use app_menu::init_app_menus;
use async_task::Runnable;
use exception::Exception;
use exception::exception;
use futures::channel::oneshot;
use image::DynamicImage;
use image::Frame;
use image::Rgba;
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;
pub(crate) use keystroke::AsKeystroke;
pub use keystroke::Capslock;
pub use keystroke::InvalidKeystrokeError;
pub use keystroke::KeybindingKeystroke;
pub use keystroke::Keystroke;
pub use keystroke::Modifiers;
use raw_window_handle::HasDisplayHandle;
use raw_window_handle::HasWindowHandle;
use rustc_hash::FxHashMap;
use serde::Deserialize;
use serde::Serialize;
use smallvec::SmallVec;

use crate::Action;
// lint: expect(module_cycle)
use crate::AnyWindowHandle;
// lint: expect(module_cycle)
use crate::App;
// lint: expect(module_cycle)
use crate::AsyncWindowContext;
use crate::BackgroundExecutor;
use crate::Bounds;
// lint: expect(module_cycle)
use crate::DEFAULT_WINDOW_SIZE;
use crate::DevicePixels;
// lint: expect(module_cycle)
use crate::DispatchEventResult;
use crate::Font;
use crate::FontId;
use crate::FontMetrics;
use crate::FontRun;
use crate::ForegroundExecutor;
use crate::GlyphId;
use crate::Hsla;
// lint: expect(module_cycle)
use crate::Keymap;
use crate::LineLayout;
use crate::Pixels;
// lint: expect(module_cycle)
use crate::PlatformInput;
use crate::Point;
use crate::Priority;
use crate::RenderGlyphParams;
use crate::RenderImage;
use crate::RenderImageParams;
use crate::RenderSvgParams;
// lint: expect(module_cycle)
use crate::Scene;
use crate::SharedString;
use crate::Size;
use crate::SvgRenderer;
// lint: expect(module_cycle)
use crate::Window;
// lint: expect(module_cycle)
use crate::WindowControlArea;
use crate::hash;
use crate::point;
use crate::px;

/// Whether frames are presented (`NSWindow.occlusionState`), not shown/hidden state: fully covered,
/// minimized, on another Space or a sleeping display is `Hidden`; partly covered is `Visible`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowVisibility {
    /// At least part of the window is being presented; frames drawn for it
    /// will be shown.
    Visible,
    /// No part of the window is being presented. The platform will not
    /// request frames for it until it becomes visible again.
    Hidden,
}

/// Converts a refresh rate in hertz to the time between refreshes, rejecting
/// the zero, negative, and non-finite rates platforms use to mean "unknown".
pub fn refresh_interval_from_hz(hertz: f64) -> Option<Duration> {
    (hertz.is_finite() && hertz > 0.0).then(|| Duration::from_secs_f64(1.0 / hertz))
}

/// Whether the application participates in the system's foreground UI.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ActivationPolicy {
    /// Participate in foreground application UI, such as the Dock and menu bar on macOS.
    #[default]
    Regular,
    /// Run without foreground application UI while retaining the ability to open windows.
    Accessory,
}

pub trait Platform: 'static {
    fn background_executor(&self) -> BackgroundExecutor;
    fn foreground_executor(&self) -> ForegroundExecutor;
    fn text_system(&self) -> Arc<dyn PlatformTextSystem>;

    fn run(&self, on_finish_launching: Box<dyn 'static + FnOnce()>);
    fn quit(&self);
    fn activate(&self, ignoring_other_apps: bool);
    fn hide(&self);
    fn hide_other_apps(&self);
    fn unhide_other_apps(&self);

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>>;
    /// The display the user is working on, where new windows open: on macOS
    /// the screen under the mouse cursor, else `NSScreen.mainScreen`.
    fn main_display(&self) -> Option<Rc<dyn PlatformDisplay>>;
    /// Calls may be spurious: GPUI rereads [`Self::displays`] to find what changed. Runs on the
    /// main thread outside any window update.
    fn on_displays_changed(&self, callback: Box<dyn FnMut()>);
    // lint: expect(module_cycle)
    fn active_window(&self) -> Option<AnyWindowHandle>;
    // lint: expect(module_cycle)
    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        None
    }

    // lint: expect(module_cycle)
    fn open_window(&self, handle: AnyWindowHandle, options: WindowParams)
    -> Result<Box<dyn PlatformWindow>, Exception>;

    /// Returns the appearance of the application's windows.
    fn window_appearance(&self) -> WindowAppearance;

    fn open_url(&self, url: &str);
    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>);

    fn prompt_for_paths(
        &self,
        options: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>, Exception>>;
    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>, Exception>>;
    fn reveal_path(&self, path: &Path);
    fn open_with_system(&self, path: &Path);

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>);
    fn on_reopen(&self, callback: Box<dyn FnMut()>);
    /// Registers the callback invoked when the system is about to sleep.
    fn on_system_sleep(&self, callback: Box<dyn FnMut()>);
    /// Registers the callback invoked when the system resumes from sleep.
    fn on_system_wake(&self, callback: Box<dyn FnMut()>);

    // lint: expect(module_cycle)
    fn set_menus(&self, menus: Vec<Menu>, keymap: &Keymap);
    // lint: expect(module_cycle)
    fn set_dock_menu(&self, menu: Vec<MenuItem>, keymap: &Keymap);
    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>);
    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>);

    fn set_cursor_style(&self, style: CursorStyle);

    /// Hides the mouse cursor until the user moves the mouse over one of
    /// this application's windows.
    fn hide_cursor_until_mouse_moves(&self);

    /// Clears the hidden state set by [`Self::hide_cursor_until_mouse_moves`].
    fn mark_cursor_visible(&self);

    /// Returns whether the mouse cursor is currently visible.
    fn is_cursor_visible(&self) -> bool;

    fn should_auto_hide_scrollbars(&self) -> bool;

    fn read_from_clipboard(&self) -> Option<ClipboardItem>;
    fn write_to_clipboard(&self, item: ClipboardItem);

    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem>;

    fn write_to_find_pasteboard(&self, item: ClipboardItem);
}

/// A handle to a platform's display, e.g. a monitor or laptop screen.
pub trait PlatformDisplay: Debug {
    /// Get the ID for this display.
    fn id(&self) -> DisplayId;

    /// Get the bounds for this display.
    fn bounds(&self) -> Bounds<Pixels>;

    /// Variable refresh rate displays report their maximum rate. May query the OS; GPUI caches it
    /// per display in [`Window::refresh_interval`](crate::Window::refresh_interval).
    fn refresh_interval(&self) -> Option<Duration>;

    /// The display bounds excluding taskbar/dock areas.
    fn visible_bounds(&self) -> Bounds<Pixels> {
        self.bounds()
    }

    /// Get the default bounds for this display to place a window.
    fn default_bounds(&self) -> Bounds<Pixels> {
        let bounds = self.bounds();
        let center = bounds.center();
        // lint: expect(module_cycle)
        let clipped_window_size = DEFAULT_WINDOW_SIZE.min(&bounds.size);

        let offset = clipped_window_size / 2.0;
        let origin = point(center.x - offset.width, center.y - offset.height);
        Bounds::new(origin, clipped_window_size)
    }
}

/// An opaque identifier for a hardware display.
#[derive(PartialEq, Eq, Hash, Copy, Clone)]
pub struct DisplayId(u64);

impl DisplayId {
    /// Create a new `DisplayId` from a raw platform display identifier.
    pub const fn new(id: u64) -> Self {
        Self(id)
    }
}

impl From<u64> for DisplayId {
    fn from(id: u64) -> Self {
        Self(id)
    }
}

impl From<DisplayId> for u64 {
    fn from(id: DisplayId) -> Self {
        id.0
    }
}

impl Debug for DisplayId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DisplayId({})", self.0)
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Default)]
pub struct RequestFrameOptions {
    /// Whether a presentation is required.
    pub(crate) require_presentation: bool,
    /// Force refresh of all rendering states when true.
    pub(crate) force_render: bool,
}

pub trait PlatformWindow: HasWindowHandle + HasDisplayHandle {
    fn bounds(&self) -> Bounds<Pixels>;
    fn window_bounds(&self) -> WindowBounds;
    fn content_size(&self) -> Size<Pixels>;
    fn resize(&mut self, size: Size<Pixels>);
    fn scale_factor(&self) -> f32;
    fn appearance(&self) -> WindowAppearance;
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>>;
    fn mouse_position(&self) -> Point<Pixels>;
    fn modifiers(&self) -> Modifiers;
    fn capslock(&self) -> Capslock;
    fn set_input_handler(&mut self, input_handler: PlatformInputHandler);
    fn take_input_handler(&mut self) -> Option<PlatformInputHandler>;
    fn prompt(
        &self,
        level: PromptLevel,
        msg: &str,
        detail: Option<&str>,
        answers: &[PromptButton],
    ) -> oneshot::Receiver<usize>;
    fn activate(&self);
    fn is_active(&self) -> bool;
    /// The current [`WindowVisibility`]. Read once when the window is created;
    /// afterwards changes arrive through [`Self::on_visibility_change`].
    fn visibility(&self) -> WindowVisibility;
    fn set_title(&mut self, title: &str);
    fn set_background_appearance(&self, background_appearance: WindowBackgroundAppearance);
    fn minimize(&self);
    fn zoom(&self);
    fn toggle_fullscreen(&self);
    fn is_fullscreen(&self) -> bool;
    fn frame_waker(&self) -> Option<Rc<dyn Fn()>> {
        None
    }
    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>);
    // lint: expect(module_cycle)
    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>);
    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>);
    /// Only transitions are reported; runs on the main thread outside any window update.
    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>);
    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>);
    fn on_moved(&self, callback: Box<dyn FnMut()>);
    /// Calls may be spurious; runs on the main thread outside any window update.
    fn on_display_changed(&self, callback: Box<dyn FnMut()>);
    fn on_should_close(&self, callback: Box<dyn FnMut() -> bool>);
    // lint: expect(module_cycle)
    fn on_hit_test_window_control(&self, callback: Box<dyn FnMut() -> Option<WindowControlArea>>);
    fn on_close(&self, callback: Box<dyn FnOnce()>);
    fn on_appearance_changed(&self, callback: Box<dyn FnMut()>);
    // lint: expect(module_cycle)
    fn draw(&self, scene: &Scene);
    // lint: expect(module_cycle)
    fn render_to_image(&self, _scene: &Scene) -> Result<image::RgbaImage, Exception> {
        Err(exception!("rendering a window to an image is not supported on this platform"))
    }
    fn schedule_frame(&self) {}
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas>;

    // macOS specific methods
    fn get_title(&self) -> String {
        String::new()
    }
    fn set_edited(&mut self, _edited: bool) {}
    fn set_document_path(&self, _path: Option<&Path>) {}

    fn show_character_palette(&self) {}
    fn titlebar_double_click(&self, _is_resizable: bool, _is_minimizable: bool) {}

    fn start_window_move(&self) {}
    fn update_ime_position(&self, _bounds: Bounds<Pixels>);
}

pub type RunnableVariant = Runnable;

/// Dispatches executor tasks through the platform's threads and timers.
pub trait PlatformDispatcher: Send + Sync {
    fn is_main_thread(&self) -> bool;
    fn dispatch(&self, runnable: RunnableVariant, priority: Priority);
    fn dispatch_on_main_thread(&self, runnable: RunnableVariant);
    fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant);
}

pub trait PlatformTextSystem: Send + Sync {
    /// Get the font ID for a font descriptor.
    fn font_id(&self, descriptor: &Font) -> Result<FontId, Exception>;
    /// Get metrics for a font.
    fn font_metrics(&self, font_id: FontId) -> FontMetrics;
    /// Get the advance width for a glyph.
    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>, Exception>;
    /// Get the glyph ID for a character.
    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId>;
    /// Get raster bounds for a glyph.
    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>, Exception>;
    /// Rasterize a glyph.
    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>), Exception>;
    /// Layout a line of text with the given font runs.
    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout;
    /// Returns the dilation level to use for a glyph painted in the given color.
    fn glyph_dilation_for_color(&self, _color: Hsla) -> u8 {
        0
    }
}

#[derive(PartialEq, Eq, Hash, Clone)]
pub enum AtlasKey {
    Glyph(RenderGlyphParams),
    Svg(RenderSvgParams),
    Image(RenderImageParams),
}

impl AtlasKey {
    /// Returns the texture kind for this atlas key.
    const fn texture_kind(&self) -> AtlasTextureKind {
        match self {
            AtlasKey::Glyph(params) => {
                if params.is_emoji {
                    AtlasTextureKind::Polychrome
                } else {
                    AtlasTextureKind::Monochrome
                }
            }
            AtlasKey::Svg(_) => AtlasTextureKind::Monochrome,
            AtlasKey::Image(_) => AtlasTextureKind::Polychrome,
        }
    }
}

impl From<RenderGlyphParams> for AtlasKey {
    fn from(params: RenderGlyphParams) -> Self {
        Self::Glyph(params)
    }
}

impl From<RenderSvgParams> for AtlasKey {
    fn from(params: RenderSvgParams) -> Self {
        Self::Svg(params)
    }
}

impl From<RenderImageParams> for AtlasKey {
    fn from(params: RenderImageParams) -> Self {
        Self::Image(params)
    }
}

pub trait PlatformAtlas {
    /// The builder runs with the atlas locked and must not re-enter the same atlas.
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>, Exception>,
    ) -> Result<Option<AtlasTile>, Exception>;
    fn remove(&self, key: &AtlasKey);
}

/// Allocates and releases sprite atlas tiles for a platform.
pub trait AtlasBackend {
    fn insert(
        &mut self,
        kind: AtlasTextureKind,
        size: Size<DevicePixels>,
        bytes: &[u8],
    ) -> Result<AtlasTile, Exception>;

    fn remove(&mut self, tile: AtlasTile);
}

/// Caches sprite atlas tiles by key using a platform backend.
pub struct AtlasState<Backend> {
    tiles_by_key: FxHashMap<AtlasKey, AtlasTile>,
    pub backend: Backend,
}

impl<Backend> AtlasState<Backend> {
    pub fn new(backend: Backend) -> Self {
        Self { tiles_by_key: FxHashMap::default(), backend }
    }
}

impl<Backend: Default> Default for AtlasState<Backend> {
    fn default() -> Self {
        Self::new(Backend::default())
    }
}

impl<Backend: AtlasBackend> AtlasState<Backend> {
    pub fn get_or_insert_with<'a>(
        &mut self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>, Exception>,
    ) -> Result<Option<AtlasTile>, Exception> {
        match self.tiles_by_key.entry(key) {
            Entry::Occupied(entry) => Ok(Some(*entry.get())),
            Entry::Vacant(entry) => {
                let Some((size, bytes)) = build()? else {
                    return Ok(None);
                };
                let tile = self.backend.insert(entry.key().texture_kind(), size, &bytes)?;
                entry.insert(tile);
                Ok(Some(tile))
            }
        }
    }

    pub fn remove(&mut self, key: &AtlasKey) {
        if let Some(tile) = self.tiles_by_key.remove(key) {
            self.backend.remove(tile);
        }
    }
}

/// Texture slots and reusable indices for a sprite atlas.
pub struct AtlasTextureList<T> {
    pub textures: Vec<Option<T>>,
    pub free_list: Vec<usize>,
}

impl<T> Default for AtlasTextureList<T> {
    fn default() -> Self {
        Self { textures: Vec::default(), free_list: Vec::default() }
    }
}

impl<T> ops::Index<usize> for AtlasTextureList<T> {
    type Output = Option<T>;

    fn index(&self, index: usize) -> &Self::Output {
        &self.textures[index]
    }
}

impl<T> AtlasTextureList<T> {
    #[allow(dead_code)]
    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut T> {
        self.textures.iter_mut().flatten()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct AtlasTile {
    /// The texture this tile belongs to.
    pub texture_id: AtlasTextureId,
    /// The unique ID of this tile within its texture.
    pub tile_id: TileId,
    /// Padding around the tile content in pixels.
    pub padding: u32,
    /// The bounds of this tile within the texture.
    pub bounds: Bounds<DevicePixels>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(C)]
pub struct AtlasTextureId {
    // We use u32 instead of usize for Metal Shader Language compatibility
    /// The index of this texture in the atlas.
    pub index: u32,
    /// The kind of content stored in this texture.
    pub kind: AtlasTextureKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(C)]
pub enum AtlasTextureKind {
    Monochrome = 0,
    Polychrome = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(C)]
pub struct TileId(pub(crate) u32);

impl From<etagere::AllocId> for TileId {
    fn from(id: etagere::AllocId) -> Self {
        Self(id.serialize())
    }
}

impl From<TileId> for etagere::AllocId {
    fn from(id: TileId) -> Self {
        Self::deserialize(id.0)
    }
}

pub struct PlatformInputHandler {
    // lint: expect(module_cycle)
    cx: AsyncWindowContext,
    handler: Box<dyn InputHandler>,
}

impl PlatformInputHandler {
    // lint: expect(module_cycle)
    pub(crate) fn new(cx: AsyncWindowContext, handler: Box<dyn InputHandler>) -> Self {
        Self { cx, handler }
    }

    pub fn selected_text_range(&mut self, ignore_disabled_input: bool) -> Option<UTF16Selection> {
        // lint: expect(module_cycle)
        self.cx.update(|window, cx| self.handler.selected_text_range(ignore_disabled_input, window, cx)).ok().flatten()
    }

    pub fn marked_text_range(&mut self) -> Option<Range<usize>> {
        // lint: expect(module_cycle)
        self.cx.update(|window, cx| self.handler.marked_text_range(window, cx)).ok().flatten()
    }

    pub fn text_for_range(&mut self, range_utf16: Range<usize>, adjusted: &mut Option<Range<usize>>) -> Option<String> {
        // lint: expect(module_cycle)
        self.cx.update(|window, cx| self.handler.text_for_range(range_utf16, adjusted, window, cx)).ok().flatten()
    }

    pub fn replace_text_in_range(&mut self, replacement_range: Option<Range<usize>>, text: &str) {
        self.cx
            // lint: expect(module_cycle)
            .update(|window, cx| {
                self.handler.replace_text_in_range(replacement_range, text, window, cx);
            })
            .ok();
    }

    pub fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
    ) {
        self.cx
            // lint: expect(module_cycle)
            .update(|window, cx| {
                self.handler.replace_and_mark_text_in_range(range_utf16, new_text, new_selected_range, window, cx);
            })
            .ok();
    }

    pub fn unmark_text(&mut self) {
        // lint: expect(module_cycle)
        self.cx.update(|window, cx| self.handler.unmark_text(window, cx)).ok();
    }

    pub fn bounds_for_range(&mut self, range_utf16: Range<usize>) -> Option<Bounds<Pixels>> {
        // lint: expect(module_cycle)
        self.cx.update(|window, cx| self.handler.bounds_for_range(range_utf16, window, cx)).ok().flatten()
    }

    #[allow(dead_code)]
    pub fn apple_press_and_hold_enabled(&mut self) -> bool {
        self.handler.apple_press_and_hold_enabled()
    }

    // lint: expect(module_cycle)
    pub(crate) fn dispatch_input(&mut self, input: &str, window: &mut Window, cx: &mut App) {
        self.handler.replace_text_in_range(None, input, window, cx);
    }

    fn compute_ime_candidate_bounds(
        marked_range: Option<Range<usize>>,
        selection: &UTF16Selection,
        mut bounds_for_range: impl FnMut(Range<usize>) -> Option<Bounds<Pixels>>,
    ) -> Option<Bounds<Pixels>> {
        if let Some(marked_range) = marked_range {
            // Default to the start of the marked (composing) range.
            let mut line_start = marked_range.start;

            // A change in Y while walking back from the caret means we crossed into the previous
            // visual line, so the line start is one position after it.
            let caret = selection.range.end;
            if let Some(caret_bounds) = bounds_for_range(caret..caret) {
                for i in (marked_range.start..caret).rev() {
                    if let Some(b) = bounds_for_range(i..i)
                        && (b.origin.y - caret_bounds.origin.y).abs() > px(0.1)
                    {
                        line_start = i + 1;
                        break;
                    }
                }
            }
            bounds_for_range(line_start..line_start)
        } else {
            // No active composition — use the selection endpoint.
            let offset = if selection.reversed { selection.range.start } else { selection.range.end };
            bounds_for_range(offset..offset)
        }
    }

    // lint: expect(module_cycle)
    pub(crate) fn selected_bounds(&mut self, window: &mut Window, cx: &mut App) -> Option<Bounds<Pixels>> {
        let marked_range = self.handler.marked_text_range(window, cx);
        let selection = self.handler.selected_text_range(true, window, cx)?;
        Self::compute_ime_candidate_bounds(marked_range, &selection, |range| {
            self.handler.bounds_for_range(range, window, cx)
        })
    }

    #[allow(unused)]
    pub fn character_index_for_point(&mut self, point: Point<Pixels>) -> Option<usize> {
        // lint: expect(module_cycle)
        self.cx.update(|window, cx| self.handler.character_index_for_point(point, window, cx)).ok().flatten()
    }

    #[allow(dead_code)]
    // lint: expect(module_cycle)
    pub(crate) fn accepts_text_input(&mut self, window: &mut Window, cx: &mut App) -> bool {
        self.handler.accepts_text_input(window, cx)
    }

    /// `false` while a multi-stroke binding is pending, whatever the handler prefers, because the
    /// next printable key may complete a binding whose prefix already bypassed the IME.
    pub fn query_prefers_ime_for_printable_keys(&mut self) -> bool {
        self.cx
            // lint: expect(module_cycle)
            .update(|window, cx| {
                // The next printable key may complete a chord whose prefix bypassed the IME.
                // lint: expect(module_cycle)
                !window.has_pending_keystrokes() && self.handler.prefers_ime_for_printable_keys(window, cx)
            })
            .unwrap_or(false)
    }
}

/// A struct representing a selection in a text buffer, in UTF16 characters.
/// This is different from a range because the head may be before the tail.
#[derive(Debug)]
pub struct UTF16Selection {
    /// The range of text in the document this selection corresponds to
    /// in UTF16 characters.
    pub range: Range<usize>,
    /// Whether the head of this selection is at the start (true), or end (false)
    /// of the range.
    pub reversed: bool,
}

/// Text input from the platform IME; a 1:1 exposure of `NSTextInputClient`. Ranges are in UTF-16
/// characters.
pub trait InputHandler: 'static {
    fn selected_text_range(
        &mut self,
        ignore_disabled_input: bool,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    ) -> Option<UTF16Selection>;

    // lint: expect(module_cycle)
    fn marked_text_range(&mut self, window: &mut Window, cx: &mut App) -> Option<Range<usize>>;

    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    ) -> Option<String>;

    fn replace_text_in_range(
        &mut self,
        replacement_range: Option<Range<usize>>,
        text: &str,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    );

    /// Replaces the range and marks the new text as IME 'composing' (`setMarkedText`).
    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    );

    /// Remove the IME 'composing' state from the document.
    // lint: expect(module_cycle)
    fn unmark_text(&mut self, window: &mut Window, cx: &mut App);

    /// Screen-coordinate bounds of the range, used to position the IME candidate window.
    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        // lint: expect(module_cycle)
        window: &mut Window,
        // lint: expect(module_cycle)
        cx: &mut App,
    ) -> Option<Bounds<Pixels>>;

    // lint: expect(module_cycle)
    fn character_index_for_point(&mut self, point: Point<Pixels>, window: &mut Window, cx: &mut App) -> Option<usize>;

    /// Lets an input context opt into raw key repeats; setting ApplePressAndHoldEnabled in
    /// NSUserDefaults (as iTerm does) didn't work.
    #[allow(dead_code)]
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        true
    }

    /// Returns whether this handler is accepting text input to be inserted.
    // lint: expect(module_cycle)
    fn accepts_text_input(&mut self, _window: &mut Window, _cx: &mut App) -> bool {
        true
    }

    /// Route printable keys to a non-ASCII IME before keybinding matching, so bindings like `jj`
    /// don't steal keys it should compose. `true` only where character input is expected.
    // lint: expect(module_cycle)
    fn prefers_ime_for_printable_keys(&mut self, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }
}

/// The variables that can be configured when creating a new window.
#[derive(Debug)]
pub struct WindowOptions {
    /// Window state and bounds in screen coordinates; `None` inherits the bounds.
    pub window_bounds: Option<WindowBounds>,

    /// The titlebar configuration of the window.
    pub titlebar: Option<TitlebarOptions>,

    /// Whether the window should be focused when created.
    pub focus: bool,

    /// Whether the window should be shown when created.
    pub show: bool,

    /// The kind of window to create.
    pub kind: WindowKind,

    /// `false` sets `NSWindow.isMovable`, which also disables Window-menu tiling items;
    /// programmatic moves still work.
    pub is_movable: bool,

    /// For windows that drag themselves via [`Window::start_window_move`]: stops AppKit dragging and
    /// delaying titlebar clicks for double-click detection (macOS 27); independent of `is_movable`.
    pub app_owns_titlebar_drag: bool,

    /// Minimum frame interval while inactive; `None` disables the throttling.
    pub inactive_frame_interval: Option<Duration>,

    /// Whether the window should be resizable by the user.
    pub is_resizable: bool,

    /// Whether the window should be minimized by the user.
    pub is_minimizable: bool,

    /// The display to create the window on, if this is None,
    /// the window will be created on the main display.
    pub display_id: Option<DisplayId>,

    /// The appearance of the window background.
    pub window_background: WindowBackgroundAppearance,

    /// Window minimum size.
    pub window_min_size: Option<Size<Pixels>>,
}

/// The variables that can be configured when creating a new window.
#[derive(Debug)]
pub struct WindowParams {
    pub bounds: Bounds<Pixels>,

    /// The titlebar configuration of the window.
    pub titlebar: Option<TitlebarOptions>,

    /// The kind of window to create.
    pub kind: WindowKind,

    /// Whether the window should be movable by the user.
    pub is_movable: bool,

    /// Whether the application owns dragging of the (custom) titlebar (macOS only).
    pub app_owns_titlebar_drag: bool,

    /// Whether the window should be resizable by the user.
    pub is_resizable: bool,

    /// Whether the window should be minimized by the user.
    pub is_minimizable: bool,

    pub focus: bool,

    pub show: bool,

    pub display_id: Option<DisplayId>,

    pub window_min_size: Option<Size<Pixels>>,
}

/// Represents the status of how a window should be opened.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum WindowBounds {
    /// Indicates that the window should open in a windowed state with the given bounds.
    Windowed(Bounds<Pixels>),
    /// Indicates that the window should open in a maximized state.
    /// The bounds provided here represent the restore size of the window.
    Maximized(Bounds<Pixels>),
    /// Indicates that the window should open in fullscreen mode.
    /// The bounds provided here represent the restore size of the window.
    Fullscreen(Bounds<Pixels>),
}

impl Default for WindowBounds {
    fn default() -> Self {
        WindowBounds::Windowed(Bounds::default())
    }
}

impl WindowBounds {
    /// Retrieve the inner bounds.
    pub(crate) const fn get_bounds(&self) -> Bounds<Pixels> {
        match self {
            WindowBounds::Windowed(bounds) | WindowBounds::Maximized(bounds) | WindowBounds::Fullscreen(bounds) => {
                *bounds
            }
        }
    }
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            window_bounds: None,
            titlebar: Some(TitlebarOptions {
                title: Option::default(),
                appears_transparent: Default::default(),
                traffic_light_position: Option::default(),
            }),
            focus: true,
            show: true,
            kind: WindowKind::Normal,
            is_movable: true,
            app_owns_titlebar_drag: false,
            inactive_frame_interval: Some(Duration::from_micros(33_333)),
            is_resizable: true,
            is_minimizable: true,
            display_id: None,
            window_background: WindowBackgroundAppearance::default(),
            window_min_size: None,
        }
    }
}

/// The options that can be configured for a window's titlebar.
#[derive(Debug, Default)]
pub struct TitlebarOptions {
    /// The initial title of the window.
    pub title: Option<SharedString>,

    /// Should the default system titlebar be hidden to allow for a custom-drawn titlebar?
    pub appears_transparent: bool,

    /// The position of the macOS traffic light buttons.
    pub traffic_light_position: Option<Point<Pixels>>,
}

/// The kind of window to create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// A normal application window.
    Normal,

    /// A window that appears above all other windows, usually used for alerts or popups
    /// use sparingly!
    PopUp,

    /// A floating window that appears on top of its parent window.
    Floating,

    /// A window that appears on top of its parent window and blocks interaction with it
    /// until the modal window is closed.
    Dialog,
}

/// The window appearance, from named `NSAppearance` values.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum WindowAppearance {
    /// `aqua`.
    #[default]
    Light,

    /// `darkAqua`.
    Dark,
}

/// The appearance of the background of the window itself, when there is
/// no content or the content is transparent.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum WindowBackgroundAppearance {
    /// Lets the window manager skip drawing content behind; the color is system-defined, so themes
    /// should define a fully opaque background.
    #[default]
    Opaque,
    /// Plain alpha transparency.
    Transparent,
    /// Transparent with blurred contents behind; not always supported.
    Blurred,
}

/// The options that can be configured for a file dialog prompt.
#[derive(Clone, Debug)]
pub struct PathPromptOptions {
    /// Should the prompt allow files to be selected?
    pub files: bool,
    /// Should the prompt allow directories to be selected?
    pub directories: bool,
    /// Should the prompt allow multiple files to be selected?
    pub multiple: bool,
    /// The prompt to show to a user when selecting a path.
    pub prompt: Option<SharedString>,
}

/// What kind of prompt styling to show.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PromptLevel {
    /// A prompt that is shown when the user should be notified of something.
    Info,

    /// A prompt that is shown when the user needs to be warned of a potential problem.
    Warning,

    /// A prompt that is shown when a critical problem has occurred.
    Critical,
}

/// Prompt Button.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptButton {
    /// Ok button.
    Ok(SharedString),
    /// Cancel button.
    Cancel(SharedString),
    /// Other button.
    Other(SharedString),
}

impl PromptButton {
    /// Returns true if this button is a cancel button.
    pub const fn is_cancel(&self) -> bool {
        matches!(self, PromptButton::Cancel(_))
    }

    /// Returns the label of the button.
    pub const fn label(&self) -> &SharedString {
        match self {
            PromptButton::Ok(label) | PromptButton::Cancel(label) | PromptButton::Other(label) => label,
        }
    }
}

impl From<&str> for PromptButton {
    fn from(value: &str) -> Self {
        match value.to_lowercase().as_str() {
            "ok" => PromptButton::Ok("OK".into()),
            "cancel" => PromptButton::Cancel("Cancel".into()),
            _ => PromptButton::Other(SharedString::from(value.to_owned())),
        }
    }
}

/// The style of the cursor (pointer).
#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CursorStyle {
    /// The default cursor.
    #[default]
    Arrow,

    /// A text input cursor
    /// corresponds to the CSS cursor value `text`.
    IBeam,

    /// A crosshair cursor
    /// corresponds to the CSS cursor value `crosshair`.
    Crosshair,

    /// A closed hand cursor
    /// corresponds to the CSS cursor value `grabbing`.
    ClosedHand,

    /// An open hand cursor
    /// corresponds to the CSS cursor value `grab`.
    OpenHand,

    /// A pointing hand cursor
    /// corresponds to the CSS cursor value `pointer`.
    PointingHand,

    /// A resize left cursor
    /// corresponds to the CSS cursor value `w-resize`.
    ResizeLeft,

    /// A resize right cursor
    /// corresponds to the CSS cursor value `e-resize`.
    ResizeRight,

    /// A resize cursor to the left and right
    /// corresponds to the CSS cursor value `ew-resize`.
    ResizeLeftRight,

    /// A resize up cursor
    /// corresponds to the CSS cursor value `n-resize`.
    ResizeUp,

    /// A resize down cursor
    /// corresponds to the CSS cursor value `s-resize`.
    ResizeDown,

    /// A resize cursor directing up and down
    /// corresponds to the CSS cursor value `ns-resize`.
    ResizeUpDown,

    /// A resize cursor directing up-left and down-right
    /// corresponds to the CSS cursor value `nesw-resize`.
    ResizeUpLeftDownRight,

    /// A resize cursor directing up-right and down-left
    /// corresponds to the CSS cursor value `nwse-resize`.
    ResizeUpRightDownLeft,

    /// A cursor indicating that the item/column can be resized horizontally.
    /// corresponds to the CSS cursor value `col-resize`.
    ResizeColumn,

    /// A cursor indicating that the item/row can be resized vertically.
    /// corresponds to the CSS cursor value `row-resize`.
    ResizeRow,

    /// A text input cursor for vertical layout
    /// corresponds to the CSS cursor value `vertical-text`.
    IBeamCursorForVerticalLayout,

    /// A cursor indicating that the operation is not allowed
    /// corresponds to the CSS cursor value `not-allowed`.
    OperationNotAllowed,

    /// A cursor indicating that the operation will result in a link
    /// corresponds to the CSS cursor value `alias`.
    DragLink,

    /// A cursor indicating that the operation will result in a copy
    /// corresponds to the CSS cursor value `copy`.
    DragCopy,

    /// A cursor indicating that the operation will result in a context menu
    /// corresponds to the CSS cursor value `context-menu`.
    ContextualMenu,
}

/// A clipboard item that should be copied to the clipboard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardItem {
    /// The entries in this clipboard item.
    pub entries: Vec<ClipboardEntry>,
}

/// Either a ClipboardString or a ClipboardImage.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClipboardEntry {
    /// A string entry.
    String(ClipboardString),
    /// An image entry.
    Image(Image),
    /// A file entry.
    // lint: expect(module_cycle)
    ExternalPaths(crate::ExternalPaths),
}

impl ClipboardItem {
    /// Create a new ClipboardItem::String with no associated metadata.
    pub fn new_string(text: String) -> Self {
        Self { entries: vec![ClipboardEntry::String(ClipboardString::new(text))] }
    }

    /// Create a new ClipboardItem::String with the given text and associated metadata.
    pub fn new_string_with_metadata(text: String, metadata: String) -> Self {
        Self { entries: vec![ClipboardEntry::String(ClipboardString { text, metadata: Some(metadata) })] }
    }

    /// Create a new ClipboardItem::String with the given text and associated metadata.
    pub fn new_string_with_json_metadata<T: Serialize>(text: String, metadata: T) -> Self {
        Self { entries: vec![ClipboardEntry::String(ClipboardString::new(text).with_json_metadata(metadata))] }
    }

    /// Concatenates together all the ClipboardString entries in the item.
    /// Returns None if there were no ClipboardString entries.
    pub fn text(&self) -> Option<String> {
        let mut answer = String::new();

        for entry in &self.entries {
            if let ClipboardEntry::String(ClipboardString { text, metadata: _ }) = entry {
                answer.push_str(text);
            }
        }

        if answer.is_empty() {
            for entry in &self.entries {
                if let ClipboardEntry::ExternalPaths(paths) = entry {
                    // lint: expect(module_cycle)
                    for path in &paths.0 {
                        util::write_str!(answer, "{}", path.display());
                    }
                }
            }
        }

        if answer.is_empty() { None } else { Some(answer) }
    }

    /// If this item is one ClipboardEntry::String, returns its metadata.
    pub fn metadata(&self) -> Option<&String> {
        match self.entries().first() {
            Some(ClipboardEntry::String(clipboard_string)) if self.entries.len() == 1 => {
                clipboard_string.metadata.as_ref()
            }
            _ => None,
        }
    }

    /// Get the item's entries.
    pub fn entries(&self) -> &[ClipboardEntry] {
        &self.entries
    }
}

impl From<ClipboardString> for ClipboardEntry {
    fn from(value: ClipboardString) -> Self {
        Self::String(value)
    }
}

impl From<String> for ClipboardEntry {
    fn from(value: String) -> Self {
        Self::from(ClipboardString::from(value))
    }
}

impl From<Image> for ClipboardEntry {
    fn from(value: Image) -> Self {
        Self::Image(value)
    }
}

impl From<ClipboardEntry> for ClipboardItem {
    fn from(value: ClipboardEntry) -> Self {
        Self { entries: vec![value] }
    }
}

impl From<String> for ClipboardItem {
    fn from(value: String) -> Self {
        Self::from(ClipboardEntry::from(value))
    }
}

impl From<Image> for ClipboardItem {
    fn from(value: Image) -> Self {
        Self::from(ClipboardEntry::from(value))
    }
}

/// One of the editor's supported image formats (e.g. PNG, JPEG) - used when dealing with images in the clipboard.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ImageFormat {
    // Sorted most to least likely to be pasted, as clipboard matching iterates in this order.
    /// .png.
    Png,
    /// .jpeg or .jpg.
    Jpeg,
    /// .webp.
    Webp,
    /// .gif.
    Gif,
    /// .svg.
    Svg,
}

impl ImageFormat {
    /// Every format, most to least likely to be pasted.
    pub const ALL: [Self; 5] = [Self::Png, Self::Jpeg, Self::Webp, Self::Gif, Self::Svg];

    /// Returns the file extension for this image format (without leading dot).
    pub const fn extension(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Webp => "webp",
            ImageFormat::Gif => "gif",
            ImageFormat::Svg => "svg",
        }
    }
}

/// An image, with a format and certain bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// The image format the bytes represent (e.g. PNG).
    pub format: ImageFormat,
    /// The raw image bytes.
    pub bytes: Vec<u8>,
    /// The unique ID for the image.
    pub id: u64,
}

/// Limit for a still image's decoder output and for its RGBA copy.
const MAX_DECODED_IMAGE_BYTES: u64 = 512 * 1024 * 1024;

/// Limit for one frame of a GIF or animated WebP. Lower because every frame is kept in memory.
const MAX_DECODED_ANIMATION_FRAME_BYTES: u64 = 128 * 1024 * 1024;

fn rgba_bytes(width: u32, height: u32) -> u64 {
    (u64::from(width) * u64::from(height)).saturating_mul(4)
}

/// Checks the header before anything is allocated; `image` enforces limits only in `ImageReader::decode`.
fn check_decoded_size(decoder: &impl image::ImageDecoder, max_decoded_bytes: u64) -> Result<(), Exception> {
    let (width, height) = decoder.dimensions();
    let required_bytes = decoder.total_bytes().max(rgba_bytes(width, height));
    if required_bytes > max_decoded_bytes {
        return Err(exception!(
            "image of {width}x{height} pixels needs {required_bytes} bytes to decode, which exceeds the limit of \
             {max_decoded_bytes} bytes"
        ));
    }
    Ok(())
}

fn decode_static_image(
    bytes: &[u8],
    format: image::ImageFormat,
    max_decoded_bytes: u64,
) -> Result<SmallVec<[Frame; 1]>, Exception> {
    let decoder = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .map_err(|error| exception!(source = error, "could not create {format:?} decoder"))?;
    decode_static_image_from_decoder(decoder, max_decoded_bytes)
}

fn decode_static_image_from_decoder(
    mut decoder: impl image::ImageDecoder,
    max_decoded_bytes: u64,
) -> Result<SmallVec<[Frame; 1]>, Exception> {
    check_decoded_size(&decoder, max_decoded_bytes)?;
    let orientation =
        decoder.orientation().map_err(|error| exception!(source = error, "could not read image orientation"))?;
    let mut image =
        DynamicImage::from_decoder(decoder).map_err(|error| exception!(source = error, "could not decode image"))?;
    image.apply_orientation(orientation);

    let mut data = image.into_rgba8();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }

    Ok(SmallVec::from_elem(Frame::new(data), 1))
}

fn decode_animated_frames<'a>(
    decoder: impl image::AnimationDecoder<'a> + image::ImageDecoder,
    format_name: &str,
    max_frame_bytes: u64,
) -> Result<SmallVec<[Frame; 1]>, Exception> {
    check_decoded_size(&decoder, max_frame_bytes)?;
    let mut frames = SmallVec::new();

    for frame in decoder.into_frames() {
        match frame {
            Ok(mut frame) => {
                // Convert from RGBA to BGRA.
                for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                frames.push(frame);
            }
            // Fail the whole image instead of showing an animation with frames missing.
            Err(image::ImageError::Limits(error)) => {
                return Err(exception!(source = error, "{format_name} frame exceeds the limit"));
            }
            Err(err) => {
                log::debug!("Skipping {format_name} frame due to decode error: {err:#}");
            }
        }
    }

    if frames.is_empty() {
        return Err(exception!("{format_name} could not be decoded: all frames failed"));
    }

    Ok(frames)
}

fn decode_gif_image(bytes: &[u8], max_frame_bytes: u64) -> Result<SmallVec<[Frame; 1]>, Exception> {
    use image::ImageDecoder as _;

    let mut decoder = GifDecoder::new(Cursor::new(bytes))
        .map_err(|error| exception!(source = error, "could not create GIF decoder"))?;
    // A GIF frame can be larger than the canvas, and the decoder has no limits by default.
    // It holds the frame and up to two canvases at once.
    let (width, height) = decoder.dimensions();
    let mut limits = image::Limits::no_limits();
    limits.max_alloc = Some(rgba_bytes(width, height).saturating_mul(2).saturating_add(max_frame_bytes));
    decoder.set_limits(limits).map_err(|error| exception!(source = error, "GIF exceeds the limit"))?;
    decode_animated_frames(decoder, "GIF", max_frame_bytes)
}

fn decode_webp_image(
    bytes: &[u8],
    max_decoded_bytes: u64,
    max_frame_bytes: u64,
) -> Result<SmallVec<[Frame; 1]>, Exception> {
    let mut decoder = WebPDecoder::new(Cursor::new(bytes))
        .map_err(|error| exception!(source = error, "could not create WebP decoder"))?;

    if decoder.has_animation() {
        decoder.set_background_color(Rgba([0, 0, 0, 0])).ok();
        decode_animated_frames(decoder, "WebP", max_frame_bytes)
    } else {
        decode_static_image_from_decoder(decoder, max_decoded_bytes)
    }
}

impl Hash for Image {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.id);
    }
}

impl Image {
    /// Create an image from a format and bytes.
    pub fn from_bytes(format: ImageFormat, bytes: Vec<u8>) -> Self {
        Self { id: hash(&bytes), format, bytes }
    }

    /// Get this image's ID.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// Decodes into pixels; blocking, so run it off the main thread for bytes that aren't bundled.
    pub fn to_render_image(&self, svg_renderer: &SvgRenderer) -> Result<Arc<RenderImage>, Exception> {
        let frames = match self.format {
            ImageFormat::Gif => decode_gif_image(&self.bytes, MAX_DECODED_ANIMATION_FRAME_BYTES)?,
            ImageFormat::Png => decode_static_image(&self.bytes, image::ImageFormat::Png, MAX_DECODED_IMAGE_BYTES)?,
            ImageFormat::Jpeg => decode_static_image(&self.bytes, image::ImageFormat::Jpeg, MAX_DECODED_IMAGE_BYTES)?,
            ImageFormat::Webp => {
                decode_webp_image(&self.bytes, MAX_DECODED_IMAGE_BYTES, MAX_DECODED_ANIMATION_FRAME_BYTES)?
            }
            ImageFormat::Svg => {
                return svg_renderer
                    .render_single_frame(&self.bytes, 1.0)
                    .map_err(|error| exception!(source = error, "could not render SVG"));
            }
        };

        Ok(Arc::new(RenderImage::new(frames)))
    }
}

/// A clipboard item that should be copied to the clipboard.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardString {
    /// The text content.
    pub text: String,
    /// Optional metadata associated with this clipboard string.
    pub metadata: Option<String>,
}

impl ClipboardString {
    /// Create a new clipboard string with the given text.
    const fn new(text: String) -> Self {
        Self { text, metadata: None }
    }

    /// Return a new clipboard item with the metadata replaced by the given metadata,
    /// after serializing it as JSON.
    fn with_json_metadata<T: Serialize>(mut self, metadata: T) -> Self {
        self.metadata = Some(serde_json::to_string(&metadata).expect("metadata serializes to json"));
        self
    }

    /// Get the text of the clipboard string.
    pub const fn text(&self) -> &String {
        &self.text
    }

    /// Get the metadata of the clipboard string, formatted as JSON.
    pub fn metadata_json<T>(&self) -> Option<T>
    where
        T: for<'a> Deserialize<'a>,
    {
        let m = self.metadata.as_ref()?;
        serde_json::from_str(m).ok()
    }

    /// Compute a hash of the given text for clipboard change detection.
    pub fn text_hash(text: &str) -> u64 {
        let mut hasher = rustc_hash::FxHasher::default();
        text.hash(&mut hasher);
        hasher.finish()
    }
}

impl From<String> for ClipboardString {
    fn from(value: String) -> Self {
        Self { text: value, metadata: None }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::decode_gif_image;
    use super::decode_static_image;
    use super::decode_webp_image;
    use crate::ClipboardString;
    use crate::Image;
    use crate::ImageFormat;
    use crate::SvgRenderer;
    use crate::size;

    #[test]
    fn to_render_image_reports_undecodable_bytes() {
        let renderer = SvgRenderer::new();
        for format in ImageFormat::ALL {
            Image::from_bytes(format, b"not an image".to_vec()).to_render_image(&renderer).unwrap_err();
        }
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="3"/>"#.to_vec();
        let image = Image::from_bytes(ImageFormat::Svg, svg).to_render_image(&renderer).unwrap();
        assert_eq!(image.frame_count(), 1);
    }

    #[test]
    fn clipboard_text_hash_is_deterministic() {
        assert_eq!(ClipboardString::text_hash("hello"), ClipboardString::text_hash("hello"));
        assert_ne!(ClipboardString::text_hash("hello"), ClipboardString::text_hash("hellO"));
    }

    // 1x1 2-frame animated WebP (frame 0: red, frame 1: blue, 100ms delay each).
    const ANIMATED_WEBP: &[u8] = &[
        82, 73, 70, 70, 192, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 88, 10, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 65,
        78, 73, 77, 6, 0, 0, 0, 255, 255, 255, 255, 0, 0, 65, 78, 77, 70, 72, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 100, 0, 0, 2, 86, 80, 56, 32, 48, 0, 0, 0, 208, 1, 0, 157, 1, 42, 1, 0, 1, 0, 2, 0, 52, 37, 160, 2, 116,
        186, 1, 248, 0, 3, 176, 0, 254, 240, 196, 11, 255, 32, 185, 97, 117, 200, 215, 255, 32, 63, 228, 7, 252, 128,
        255, 248, 242, 0, 0, 0, 65, 78, 77, 70, 68, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0, 86, 80,
        56, 32, 44, 0, 0, 0, 148, 1, 0, 157, 1, 42, 1, 0, 1, 0, 0, 0, 52, 37, 160, 2, 116, 186, 0, 3, 152, 0, 254, 249,
        147, 111, 255, 144, 31, 255, 144, 31, 255, 144, 31, 255, 32, 63, 226, 23, 123, 32, 48, 0,
    ];

    /// A GIF whose canvas has the given size and whose single frame is 1x1.
    fn gif_with_canvas(width: u16, height: u16) -> Vec<u8> {
        let [width_low, width_high] = width.to_le_bytes();
        let [height_low, height_high] = height.to_le_bytes();
        let mut bytes = b"GIF89a".to_vec();
        // Logical screen descriptor, with a global color table of two entries.
        bytes.extend_from_slice(&[width_low, width_high, height_low, height_high, 0x80, 0, 0]);
        // Global color table: black and white.
        bytes.extend_from_slice(&[0, 0, 0, 0xFF, 0xFF, 0xFF]);
        // Image descriptor of a 1x1 frame at the origin.
        bytes.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
        // LZW-compressed pixel data, then the trailer.
        bytes.extend_from_slice(&[0x02, 0x02, 0x44, 0x01, 0x00, 0x3B]);
        bytes
    }

    /// A PNG of an 8-bit RGBA image of the given size, with an empty data chunk.
    fn png_without_pixels(width: u32, height: u32) -> Vec<u8> {
        fn push_chunk(bytes: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
            let mut crc = u32::MAX;
            for byte in kind.iter().chain(data) {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
            bytes.extend_from_slice(&kind);
            bytes.extend_from_slice(data);
            bytes.extend_from_slice(&(!crc).to_be_bytes());
        }

        let mut header = Vec::new();
        header.extend_from_slice(&width.to_be_bytes());
        header.extend_from_slice(&height.to_be_bytes());
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        push_chunk(&mut bytes, *b"IHDR", &header);
        push_chunk(&mut bytes, *b"IDAT", &[]);
        bytes
    }

    fn assert_too_large<T>(result: Result<T, exception::Exception>) {
        match result {
            Err(error) => assert!(error.message.contains("exceeds the limit"), "{}", error.message),
            Ok(_) => panic!("expected a size limit error"),
        }
    }

    #[test]
    fn decode_static_image_rejects_a_header_over_the_limit() {
        // 2x2 RGBA needs 16 bytes; the check comes before the missing pixel data is read.
        let bytes = png_without_pixels(2, 2);
        assert_too_large(decode_static_image(&bytes, image::ImageFormat::Png, 15));
        let Err(error) = decode_static_image(&bytes, image::ImageFormat::Png, 16) else { panic!("no pixels decoded") };
        assert_eq!(error.message, "could not decode image");
    }

    #[test]
    fn decode_webp_image_limits_each_animation_frame() {
        // The limit applies to one 1x1 frame, not to both; an animation ignores the still image limit.
        assert_eq!(decode_webp_image(ANIMATED_WEBP, 0, 4).unwrap().len(), 2);
        assert_too_large(decode_webp_image(ANIMATED_WEBP, u64::MAX, 3));
    }

    #[test]
    fn decode_gif_image_limits_the_canvas() {
        assert_eq!(decode_gif_image(&gif_with_canvas(1, 1), 4).unwrap().len(), 1);
        assert_too_large(decode_gif_image(&gif_with_canvas(1, 1), 3));
        // A frame smaller than the canvas is composited into a canvas-sized buffer.
        assert_eq!(decode_gif_image(&gif_with_canvas(2, 2), 16).unwrap().len(), 1);
        assert_too_large(decode_gif_image(&gif_with_canvas(2, 2), 15));
    }

    #[test]
    fn to_render_image_rejects_oversized_headers_before_decoding() {
        let renderer = SvgRenderer::new();
        // 12000x12000 needs 576 MB as RGBA, over the limit for still images.
        let png = Image::from_bytes(ImageFormat::Png, png_without_pixels(12000, 12000));
        assert_too_large(png.to_render_image(&renderer));
        // 6000x6000 needs 144 MB, over the limit for animation frames.
        let gif = Image::from_bytes(ImageFormat::Gif, gif_with_canvas(6000, 6000));
        assert_too_large(gif.to_render_image(&renderer));
    }

    #[test]
    fn glyph_atlas_keys_pick_texture_kind_by_emoji() {
        let glyph = |is_emoji| {
            crate::AtlasKey::Glyph(crate::RenderGlyphParams {
                font_id: crate::FontId(0),
                glyph_id: crate::GlyphId(1),
                font_size: crate::px(14.),
                subpixel_variant: crate::Point::default(),
                scale_factor: 2.,
                is_emoji,
                dilation: 0,
            })
        };
        assert_eq!(glyph(false).texture_kind(), crate::AtlasTextureKind::Monochrome);
        assert_eq!(glyph(true).texture_kind(), crate::AtlasTextureKind::Polychrome);
    }

    #[test]
    fn animated_webp_image_to_image_data_decodes_frames() {
        let image = Image::from_bytes(ImageFormat::Webp, ANIMATED_WEBP.to_vec());
        let render_image = image.to_render_image(&SvgRenderer::new()).unwrap();

        assert_eq!(render_image.frame_count(), 2);
        assert_eq!(render_image.size(0), size(1.into(), 1.into()));
        assert_eq!(Duration::from(render_image.delay(0)), Duration::from_millis(100));
        assert_eq!(Duration::from(render_image.delay(1)), Duration::from_millis(100));
    }

    #[test]
    fn decode_webp_image_frames_are_bgra() {
        let frames = decode_webp_image(ANIMATED_WEBP, u64::MAX, u64::MAX).unwrap();
        assert_eq!(frames.len(), 2);
        // Frame 0 is red, so after the RGBA -> BGRA swap the red channel is last of the colour bytes.
        let pixel = frames[0].buffer().as_raw();
        assert!(pixel[2] > 200 && pixel[0] < 50, "expected BGRA red, got {pixel:?}");
    }

    #[test]
    fn decode_webp_image_rejects_garbage() {
        let Err(error) = decode_webp_image(b"not a webp", u64::MAX, u64::MAX) else { panic!("garbage decoded") };
        assert_eq!(error.message, "could not create WebP decoder");
    }

    #[test]
    fn decode_gif_image_rejects_garbage() {
        let Err(error) = decode_gif_image(b"not a gif", u64::MAX) else { panic!("garbage decoded") };
        assert_eq!(error.message, "could not create GIF decoder");
        assert!(error.source.is_some());
    }

    #[test]
    fn decode_static_image_rejects_garbage() {
        let Err(error) = decode_static_image(b"not a png", image::ImageFormat::Png, u64::MAX) else {
            panic!("garbage decoded")
        };
        assert_eq!(error.message, "could not create Png decoder");
    }
}
