use language::language_settings::INDENT_GUIDES;

use super::App;
use super::Arc;
use super::Context;
use super::Editor;
use super::EditorStyle;
use super::HighlightKey;
// lint: expect(module_cycle)
use super::MinimapRowCache;
use super::MinimapVisibility;
use super::Pixels;
use super::Point;
use super::SmallVec;
use super::SoftWrap;
use super::TextStyleRefinement;
use super::ToggleIndentGuides;
use super::ToggleSoftWrap;
use super::Window;
use super::smallvec;

impl Editor {
    pub(crate) fn style(&mut self, cx: &App) -> &EditorStyle {
        if let Some(ref style) = self.style {
            style
        } else {
            let style = self.create_style(cx);
            self.style.insert(style)
        }
    }

    /// Overrides the language's soft wrap: `true` wraps at the editor width.
    pub fn set_soft_wrap_mode(&mut self, soft_wrap: bool, cx: &mut Context<Self>) {
        self.soft_wrap_mode_override = Some(soft_wrap);
        cx.notify();
    }

    pub fn set_text_style_refinement(&mut self, style: TextStyleRefinement) {
        self.text_style_refinement = Some(style);
    }

    /// called by the Element so we know what style we were most recently rendered with.
    pub(crate) fn set_style(&mut self, style: EditorStyle, window: &Window, cx: &mut Context<Self>) {
        // We intentionally do not inform the display map about the minimap style
        // so that wrapping is not recalculated and stays consistent for the editor
        // and its linked minimap.
        if !self.mode.is_minimap() {
            let font = style.text.font();
            let font_size = style.text.font_size.to_pixels(window.rem_size());
            let display_map =
                self.placeholder_display_map.as_ref().filter(|_| self.is_empty(cx)).unwrap_or(&self.display_map);

            if display_map.update(cx, |map, cx| map.set_font(font, font_size, cx)) {
                self.inlay_hint_visibility_changed(cx);
            }
        }
        let theme_changed = self.style.as_ref().is_some_and(|old| !std::ptr::eq(old.syntax, style.syntax));
        self.style = Some(style);
        if theme_changed {
            // Laid-out minimap rows and marker quads hold the old colours.
            // lint: expect(module_cycle)
            self.minimap_rows = MinimapRowCache::default();
            self.scrollbar_marker_state.dirty = true;
            cx.defer_in(window, |this, _, cx| this.refresh_theme_colors(cx));
        }
    }

    /// Re-resolves the colours stored outside the per-frame style, after the theme switched.
    fn refresh_theme_colors(&mut self, cx: &mut Context<Self>) {
        self.refresh_semantic_tokens(None, true, cx);
        self.refresh_document_symbols(None, cx);
        self.clear_highlights(HighlightKey::MatchingBracket, cx);
        let snapshot = self.snapshot(cx);
        self.refresh_matching_bracket_highlights(&snapshot, cx);
        self.refresh_spell_check(cx);
    }

    pub fn set_show_wrap_guides(&mut self, show_wrap_guides: bool, cx: &mut Context<Self>) {
        self.show_wrap_guides = Some(show_wrap_guides);
        cx.notify();
    }

    pub fn set_show_indent_guides(&mut self, show_indent_guides: bool, cx: &mut Context<Self>) {
        self.show_indent_guides = Some(show_indent_guides);
        cx.notify();
    }

    pub fn set_show_gutter(&mut self, show_gutter: bool, cx: &mut Context<Self>) {
        self.show_gutter = show_gutter;
        cx.notify();
    }

    pub(crate) fn set_minimap_visibility(
        &mut self,
        minimap_visibility: MinimapVisibility,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.minimap_visibility != minimap_visibility {
            if minimap_visibility.visible() && self.minimap.is_none() {
                self.minimap = self.create_minimap(window, cx);
            }
            self.minimap_visibility = minimap_visibility;
            cx.notify();
        }
    }

    pub fn hide_minimap_by_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_minimap_visibility(self.minimap_visibility.hidden(), window, cx);
    }

    pub fn set_show_git_diff_gutter(&mut self, show_git_diff_gutter: bool, cx: &mut Context<Self>) {
        self.show_git_diff_gutter = Some(show_git_diff_gutter);
        cx.notify();
    }

    pub fn set_allow_git_diff_scrollbar_markers(&mut self, allow: bool, cx: &mut Context<Self>) {
        if self.allow_git_diff_scrollbar_markers != allow {
            self.allow_git_diff_scrollbar_markers = allow;
            self.scrollbar_marker_state.dirty = true;
            self.scrollbar_marker_state.markers = Arc::default();
            self.scrollbar_marker_state.pending_refresh = None;
            cx.notify();
        }
    }

    pub fn set_show_runnables(&mut self, show_runnables: bool, cx: &mut Context<Self>) {
        self.show_runnables = Some(show_runnables);
        cx.notify();
    }

    pub(super) fn wrap_guides(&self, cx: &App) -> SmallVec<[(usize, bool); 2]> {
        let mut wrap_guides = smallvec![];

        if self.show_wrap_guides == Some(false) {
            return wrap_guides;
        }

        let settings = self.buffer.read(cx).language_settings(cx);
        wrap_guides.extend(settings.wrap_guides.iter().map(|guide| (*guide, false)));

        wrap_guides
    }

    pub(crate) fn soft_wrap_mode(&self, cx: &App) -> SoftWrap {
        let settings = self.buffer.read(cx).language_settings(cx);
        if self.soft_wrap_mode_override.unwrap_or(settings.soft_wrap) { SoftWrap::EditorWidth } else { SoftWrap::None }
    }

    // Called by the element. This method is not designed to be called outside of the editor
    // element's layout code because it does not notify when rewrapping is computed synchronously.
    pub(super) fn set_wrap_width(&mut self, width: Option<Pixels>, cx: &mut Context<Self>) -> bool {
        let changed = if self.is_empty(cx) {
            self.placeholder_display_map
                .as_ref()
                .is_some_and(|display_map| display_map.update(cx, |map, cx| map.set_wrap_width(width, cx)))
        } else {
            self.display_map.update(cx, |map, cx| map.set_wrap_width(width, cx))
        };
        if changed {
            self.inlay_hint_visibility_changed(cx);
        }
        changed
    }

    pub(crate) fn toggle_soft_wrap(&mut self, _: &ToggleSoftWrap, _: &mut Window, cx: &mut Context<Self>) {
        if self.soft_wrap_mode_override.is_some() {
            self.soft_wrap_mode_override.take();
        } else {
            let soft_wrap = match self.soft_wrap_mode(cx) {
                SoftWrap::None => true,
                SoftWrap::EditorWidth => false,
            };
            self.soft_wrap_mode_override = Some(soft_wrap);
        }
        cx.notify();
    }

    pub(super) fn toggle_indent_guides(&mut self, _: &ToggleIndentGuides, _: &mut Window, cx: &mut Context<Self>) {
        let currently_enabled = self.should_show_indent_guides().unwrap_or(INDENT_GUIDES.enabled);
        self.show_indent_guides = Some(!currently_enabled);
        cx.notify();
    }

    pub(super) const fn should_show_indent_guides(&self) -> Option<bool> {
        self.show_indent_guides
    }

    pub(super) fn set_number_deleted_lines(&mut self, number: bool, cx: &mut Context<Self>) {
        self.number_deleted_lines = number;
        cx.notify();
    }

    pub(crate) const fn set_delegate_open_excerpts(&mut self, delegate: bool) {
        self.delegate_open_excerpts = delegate;
    }

    /// The view shown beside this editor in the git history sidebar.
    pub fn set_side_card(&mut self, side_card: Option<gpui::AnyView>) {
        self.side_card = side_card;
    }

    pub(super) const fn set_delegate_expand_excerpts(&mut self, delegate: bool) {
        self.delegate_expand_excerpts = delegate;
    }

    #[allow(clippy::type_complexity)]
    pub(super) fn set_on_local_selections_changed(
        &mut self,
        callback: Option<Box<dyn Fn(Point, &mut Window, &mut Context<Self>) + 'static>>,
    ) {
        self.on_local_selections_changed = callback;
    }

    pub(super) const fn set_suppress_selection_callback(&mut self, suppress: bool) {
        self.suppress_selection_callback = suppress;
    }
}
