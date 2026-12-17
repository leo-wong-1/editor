use gpui::Hsla;
use gpui::WindowBackgroundAppearance;

use crate::AccentColors;
use crate::CursorColors;
use crate::StatusColors;
use crate::SyntaxTheme;
use crate::SystemColors;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeColors {
    /// Border color. Used for most borders, is usually a high contrast color.
    pub border: Hsla,
    /// Border color. Used for deemphasized borders, like a visual divider between two sections.
    pub border_variant: Hsla,
    /// Border color. Used for focused elements, like keyboard focused list item.
    pub border_focused: Hsla,
    /// Border color. Used for selected elements, like an active search filter or selected checkbox.
    pub(crate) border_selected: Hsla,
    /// Placeholder borders for elements that gain a border on state change.
    pub(crate) border_transparent: Hsla,
    /// Border color. Used for disabled elements, like a disabled input or button.
    pub border_disabled: Hsla,
    /// Border color. Used for elevated surfaces, like a context menu, popup, or dialog.
    pub elevated_surface_background: Hsla,
    /// Background Color. Used for grounded surfaces like a panel or tab.
    pub surface_background: Hsla,
    /// Background Color. Used for the app background and blank panels or windows.
    pub background: Hsla,
    /// For elements with a different background than their surface; same as the surface is
    /// `ghost_element_background`.
    pub element_background: Hsla,
    /// Hover state of `element_background`.
    pub element_hover: Hsla,
    /// Active (pressed) state of `element_background`.
    pub element_active: Hsla,
    /// Selected state of `element_background`, e.g. a toggled-on button.
    pub element_selected: Hsla,
    /// Background Color. Used for the background of selections in a UI element.
    pub element_selection_background: Hsla,
    /// Disabled state of `element_background`.
    pub element_disabled: Hsla,
    /// For elements with the same background as their surface; a different one is
    /// `element_background`.
    pub ghost_element_background: Hsla,
    /// Hover state of `ghost_element_background`.
    pub ghost_element_hover: Hsla,
    /// Active (pressed) state of `ghost_element_background`.
    pub ghost_element_active: Hsla,
    /// Selected state of `ghost_element_background`, e.g. a toggled-on button.
    pub ghost_element_selected: Hsla,
    /// Disabled state of `ghost_element_background`.
    pub ghost_element_disabled: Hsla,
    /// Text Color. Default text color used for most text.
    pub text: Hsla,
    /// Text Color. Color of muted or deemphasized text. It is a subdued version of the standard text color.
    pub text_muted: Hsla,
    /// Text Color. Color of the placeholder text typically shown in input fields to guide the user to enter valid data.
    pub text_placeholder: Hsla,
    /// Text Color. Faded or grayed out text of disabled elements.
    pub text_disabled: Hsla,
    /// Text Color. Emphasis, like an active filter or a matched character in a search.
    pub text_accent: Hsla,
    /// Fill Color. Used for the default fill color of an icon.
    pub icon: Hsla,
    /// Fill Color. Deemphasized icons, e.g. in an inactive pane.
    pub(crate) icon_muted: Hsla,
    /// Fill Color. Used for the disabled fill color of an icon.
    pub icon_disabled: Hsla,
    /// Fill Color. Icons in an input that disappear when the user enters text.
    pub(crate) icon_placeholder: Hsla,
    /// Fill Color. E.g. a selected toggleable icon button.
    pub(crate) icon_accent: Hsla,

    // UI Elements
    pub status_bar_background: Hsla,
    pub title_bar_background: Hsla,
    pub(crate) title_bar_inactive_background: Hsla,
    pub toolbar_background: Hsla,
    pub tab_bar_background: Hsla,
    pub tab_inactive_background: Hsla,
    pub tab_active_background: Hsla,
    pub search_match_background: Hsla,
    pub search_active_match_background: Hsla,
    /// Outline of a match where the text around the matches is dimmed and needs no fill.
    pub search_match_border: Hsla,
    pub panel_background: Hsla,
    pub panel_focused_border: Hsla,
    pub panel_indent_guide: Hsla,
    pub panel_indent_guide_hover: Hsla,
    pub panel_indent_guide_active: Hsla,

    /// The color of the overlay surface on top of panel.
    pub panel_overlay_background: Hsla,
    /// The color of the overlay surface on top of panel when hovered over.
    pub panel_overlay_hover: Hsla,

    pub(crate) pane_focused_border: Hsla,
    pub(crate) pane_group_border: Hsla,
    /// The color of the scrollbar thumb.
    pub scrollbar_thumb_background: Hsla,
    /// The color of the scrollbar thumb when hovered over.
    pub scrollbar_thumb_hover_background: Hsla,
    /// The color of the scrollbar thumb whilst being actively dragged.
    pub scrollbar_thumb_active_background: Hsla,
    /// The border color of the scrollbar thumb.
    pub(crate) scrollbar_thumb_border: Hsla,
    /// The background color of the scrollbar track.
    pub(crate) scrollbar_track_background: Hsla,
    /// The border color of the scrollbar track.
    pub(crate) scrollbar_track_border: Hsla,
    /// The color of the minimap thumb.
    pub minimap_thumb_background: Hsla,
    /// The color of the minimap thumb when hovered over.
    pub minimap_thumb_hover_background: Hsla,
    /// The color of the minimap thumb whilst being actively dragged.
    pub minimap_thumb_active_background: Hsla,
    /// The border color of the minimap thumb.
    pub minimap_thumb_border: Hsla,

    // Editor
    pub editor_foreground: Hsla,
    /// CodeLens text; falls back to `text_muted` when not set.
    pub editor_code_lens_foreground: Option<Hsla>,
    pub editor_background: Hsla,
    pub editor_gutter_background: Hsla,
    pub editor_active_line_background: Hsla,
    pub editor_highlighted_line_background: Hsla,
    /// Fill of a multibuffer file header, stronger than the active line under it.
    pub editor_header_background: Hsla,
    /// Rule under a multibuffer file header.
    pub editor_header_border: Hsla,
    /// Text Color. Used for the text of the line number in the editor gutter.
    pub editor_line_number: Hsla,
    /// Text Color. Used for the text of the line number in the editor gutter when the line is highlighted.
    pub editor_active_line_number: Hsla,
    /// Text Color. Used for the text of the line number in the editor gutter when the line is hovered over.
    pub editor_hover_line_number: Hsla,
    /// Text Color. Marks invisible characters like spaces, tabs and carriage returns.
    pub editor_invisible: Hsla,
    pub editor_wrap_guide: Hsla,
    pub editor_active_wrap_guide: Hsla,
    pub(crate) editor_indent_guide: Hsla,
    pub(crate) editor_indent_guide_active: Hsla,
    /// Document highlight background for a symbol's read access, like reading a variable.
    pub editor_document_highlight_read_background: Hsla,
    /// Document highlight background for a symbol's write access.
    pub editor_document_highlight_write_background: Hsla,
    /// Background of matching brackets in the cursor scope.
    pub editor_document_highlight_bracket_background: Hsla,
    /// Filled background color for added diff hunk row highlights in the editor.
    pub editor_diff_hunk_added_background: Hsla,
    /// Hollow background color for added diff hunk row highlights in the editor.
    pub editor_diff_hunk_added_hollow_background: Hsla,
    /// Hollow border color for added diff hunk row highlights in the editor.
    pub editor_diff_hunk_added_hollow_border: Hsla,
    /// Filled background color for deleted diff hunk row highlights in the editor.
    pub editor_diff_hunk_deleted_background: Hsla,
    /// Hollow background color for deleted diff hunk row highlights in the editor.
    pub editor_diff_hunk_deleted_hollow_background: Hsla,
    /// Hollow border color for deleted diff hunk row highlights in the editor.
    pub editor_diff_hunk_deleted_hollow_border: Hsla,

    // Terminal
    /// Terminal layout background color.
    pub terminal_background: Hsla,
    /// Terminal foreground color.
    pub terminal_foreground: Hsla,
    /// Bright terminal foreground color.
    pub terminal_bright_foreground: Hsla,
    /// Dim terminal foreground color.
    pub terminal_dim_foreground: Hsla,
    /// Terminal ANSI background color.
    pub terminal_ansi_background: Hsla,
    /// Black ANSI terminal color.
    pub terminal_ansi_black: Hsla,
    /// Bright black ANSI terminal color.
    pub terminal_ansi_bright_black: Hsla,
    /// Dim black ANSI terminal color.
    pub terminal_ansi_dim_black: Hsla,
    /// Red ANSI terminal color.
    pub terminal_ansi_red: Hsla,
    /// Bright red ANSI terminal color.
    pub terminal_ansi_bright_red: Hsla,
    /// Dim red ANSI terminal color.
    pub terminal_ansi_dim_red: Hsla,
    /// Green ANSI terminal color.
    pub terminal_ansi_green: Hsla,
    /// Bright green ANSI terminal color.
    pub terminal_ansi_bright_green: Hsla,
    /// Dim green ANSI terminal color.
    pub terminal_ansi_dim_green: Hsla,
    /// Yellow ANSI terminal color.
    pub terminal_ansi_yellow: Hsla,
    /// Bright yellow ANSI terminal color.
    pub terminal_ansi_bright_yellow: Hsla,
    /// Dim yellow ANSI terminal color.
    pub terminal_ansi_dim_yellow: Hsla,
    /// Blue ANSI terminal color.
    pub terminal_ansi_blue: Hsla,
    /// Bright blue ANSI terminal color.
    pub terminal_ansi_bright_blue: Hsla,
    /// Dim blue ANSI terminal color.
    pub terminal_ansi_dim_blue: Hsla,
    /// Magenta ANSI terminal color.
    pub terminal_ansi_magenta: Hsla,
    /// Bright magenta ANSI terminal color.
    pub terminal_ansi_bright_magenta: Hsla,
    /// Dim magenta ANSI terminal color.
    pub terminal_ansi_dim_magenta: Hsla,
    /// Cyan ANSI terminal color.
    pub terminal_ansi_cyan: Hsla,
    /// Bright cyan ANSI terminal color.
    pub terminal_ansi_bright_cyan: Hsla,
    /// Dim cyan ANSI terminal color.
    pub terminal_ansi_dim_cyan: Hsla,
    /// White ANSI terminal color.
    pub terminal_ansi_white: Hsla,
    /// Bright white ANSI terminal color.
    pub terminal_ansi_bright_white: Hsla,
    /// Dim white ANSI terminal color.
    pub terminal_ansi_dim_white: Hsla,

    /// Represents a link text hover color.
    pub link_text_hover: Hsla,

    /// Represents an added entry or hunk in vcs, like git.
    pub version_control_added: Hsla,
    /// Represents a deleted entry in version control systems.
    pub version_control_deleted: Hsla,
    /// Represents a modified entry in version control systems.
    pub version_control_modified: Hsla,
    /// Represents a renamed entry in version control systems.
    // lint: expect(unused_pub) shown by the test/theme_test preview tool
    pub version_control_renamed: Hsla,
    /// Represents a conflicting entry in version control systems.
    pub version_control_conflict: Hsla,
    /// Represents an ignored entry in version control systems.
    pub version_control_ignored: Hsla,
    /// Represents an added word in a word diff.
    pub version_control_word_added: Hsla,
    /// Represents a deleted word in a word diff.
    pub version_control_word_deleted: Hsla,
    /// Represents the "ours" region of a merge conflict.
    pub version_control_conflict_marker_ours: Hsla,
    /// Represents the "theirs" region of a merge conflict.
    pub version_control_conflict_marker_theirs: Hsla,
}

impl ThemeColors {
    /// Fill for a drag-and-drop target area: a faint wash of the accent colour.
    pub fn drop_target_background(&self) -> Hsla {
        self.text_accent.opacity(0.12)
    }

    /// Outline or insertion bar marking a drag-and-drop target.
    pub const fn drop_target_border(&self) -> Hsla {
        self.text_accent
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ThemeStyles {
    /// The background appearance of the window.
    pub window_background_appearance: WindowBackgroundAppearance,
    pub(crate) system: SystemColors,
    /// Colors that themed elements iterate through, e.g. git blame and indent guides.
    pub(crate) accents: AccentColors,

    pub(crate) colors: ThemeColors,

    pub(crate) status: StatusColors,

    pub(crate) cursor_colors: CursorColors,

    pub(crate) syntax: SyntaxTheme,
}

#[cfg(test)]
mod tests {
    use crate::built_in;

    #[test]
    fn drop_target_colors_follow_accent() {
        let colors = built_in::theme_for(crate::Appearance::Dark).colors().clone();
        assert_eq!(colors.drop_target_border(), colors.text_accent);
        assert_eq!(colors.drop_target_background(), colors.text_accent.opacity(0.12));
    }
}
