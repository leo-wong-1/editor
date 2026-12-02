use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use gpui::FontStyle;
use gpui::FontWeight;
use gpui::HighlightStyle;
use gpui::Hsla;
use gpui::WindowBackgroundAppearance;
use gpui::rgba;
use gpui::transparent_black;
use gpui_shared_string::SharedString;

use crate::AccentColors;
use crate::Appearance;
use crate::CursorColors;
use crate::StatusColors;
use crate::SyntaxTheme;
use crate::SystemColors;
use crate::Theme;
use crate::ThemeColors;
use crate::ThemeStyles;

/// Buffer and terminal line height, relative to the font size.
pub const BUFFER_LINE_HEIGHT: f32 = 1.618;
/// Opacity reduction applied to unnecessary (e.g. unused) code.
pub const UNNECESSARY_CODE_FADE: f32 = 0.3;

static LIGHT_ACTIVE: AtomicBool = AtomicBool::new(false);

/// The active theme: Zed's One Dark or One Light after the OS appearance.
/// Edit the palettes below to change the look.
#[inline]
pub fn theme() -> &'static Theme {
    theme_for(if LIGHT_ACTIVE.load(Ordering::Relaxed) { Appearance::Light } else { Appearance::Dark })
}

/// The theme of one appearance. Both are built lazily, once.
pub fn theme_for(appearance: Appearance) -> &'static Theme {
    static DARK_THEME: LazyLock<Theme> = LazyLock::new(|| build("one-dark", "One Dark", Appearance::Dark, &DARK));
    static LIGHT_THEME: LazyLock<Theme> = LazyLock::new(|| build("one-light", "One Light", Appearance::Light, &LIGHT));
    match appearance {
        Appearance::Dark => &DARK_THEME,
        Appearance::Light => &LIGHT_THEME,
    }
}

/// Switches the theme [`theme`] returns; `true` if it changed. Callers refresh the windows.
pub fn set_appearance(appearance: Appearance) -> bool {
    LIGHT_ACTIVE.swap(appearance.is_light(), Ordering::Relaxed) != appearance.is_light()
}

fn build(id: &str, name: &'static str, appearance: Appearance, p: &Palette) -> Theme {
    Theme {
        id: id.into(),
        name: SharedString::new_static(name),
        appearance,
        styles: ThemeStyles {
            window_background_appearance: WindowBackgroundAppearance::Opaque,
            system: system_colors(),
            accents: AccentColors(p.accents.map(color)),
            colors: theme_colors(p),
            status: status_colors(p),
            cursor_colors: CursorColors { cursor: color(p.cursor), selection: color(p.selection) },
            syntax: syntax_theme(p),
        },
    }
}

/// One Dark / One Light as shipped by Zed (`assets/themes/one/one.json`), as RGBA hex, plus the
/// accents and indent guides kept from ed's earlier Nord theme. Fields Zed leaves unset take the
/// nearest One colour.
struct Palette {
    border: u32,
    border_variant: u32,
    border_focused: u32,
    border_selected: u32,
    border_disabled: u32,
    /// Panels, tab bar, popups.
    surface: u32,
    /// Window background, title bar, status bar.
    background: u32,
    title_bar_inactive: u32,
    element_background: u32,
    element_hover: u32,
    element_active: u32,
    element_disabled: u32,
    text: u32,
    text_muted: u32,
    text_placeholder: u32,
    accent: u32,
    /// Editor and terminal background, the active tab.
    editor: u32,
    editor_foreground: u32,
    search_match: u32,
    search_active_match: u32,
    scrollbar_thumb: u32,
    scrollbar_track_border: u32,
    active_line: u32,
    line_number: u32,
    active_line_number: u32,
    hover_line_number: u32,
    wrap_guide: u32,
    active_wrap_guide: u32,
    highlight_read: u32,
    highlight_write: u32,
    terminal_background: u32,
    terminal_foreground: u32,
    terminal_bright_foreground: u32,
    terminal_dim_foreground: u32,
    /// Normal, bright and dim of black, red, green, yellow, blue, magenta, cyan, white.
    ansi: [[u32; 3]; 8],
    vc_added: u32,
    vc_modified: u32,
    vc_deleted: u32,
    vc_word_added: u32,
    vc_word_deleted: u32,
    /// Status triples: foreground, background, border.
    warning: [u32; 3],
    success: [u32; 3],
    error: [u32; 3],
    info_background: u32,
    hint: u32,
    hint_background: u32,
    ignored_background: u32,
    cursor: u32,
    selection: u32,
    syntax: SyntaxPalette,
    /// Kept from ed's Nord theme: they colour the editor's indent guides by depth, so the guides
    /// look as before. Also used by the git graph, blame and window accents.
    accents: [u32; 7],
    /// Kept from ed's Nord theme: panel indent guides and the editor's when not coloured by depth,
    /// painted at 10% opacity, 18% when active.
    indent_guide: u32,
}

struct SyntaxPalette {
    number: u32,
    comment: u32,
    comment_doc: u32,
    constant: u32,
    constructor: u32,
    function: u32,
    keyword: u32,
    type_: u32,
    property: u32,
    string: u32,
    bracket: u32,
    punctuation_special: u32,
    predictive: u32,
    selector: u32,
    diff_plus: u32,
    diff_minus: u32,
}

const DARK: Palette = Palette {
    border: 0x464b57ff,
    border_variant: 0x363c46ff,
    border_focused: 0x47679eff,
    border_selected: 0x293b5bff,
    border_disabled: 0x414754ff,
    surface: 0x2f343eff,
    background: 0x3b414dff,
    title_bar_inactive: 0x2e343eff,
    element_background: 0x2e343eff,
    element_hover: 0x363c46ff,
    element_active: 0x454a56ff,
    element_disabled: 0x2e343eff,
    text: 0xdce0e5ff,
    text_muted: 0xa9afbcff,
    text_placeholder: 0x878a98ff,
    accent: 0x74ade8ff,
    editor: 0x282c33ff,
    editor_foreground: 0xacb2beff,
    search_match: 0x74ade866,
    search_active_match: 0xe8af7466,
    scrollbar_thumb: 0xc8ccd44c,
    scrollbar_track_border: 0x2e333cff,
    active_line: 0x2f343ebf,
    line_number: 0x4e5a5fff,
    active_line_number: 0xd0d4daff,
    hover_line_number: 0xacb0b4ff,
    wrap_guide: 0xc8ccd40d,
    active_wrap_guide: 0xc8ccd41a,
    highlight_read: 0x74ade81a,
    highlight_write: 0x555a6366,
    terminal_background: 0x282c34ff,
    terminal_foreground: 0xabb2bfff,
    terminal_bright_foreground: 0xdce0e5ff,
    terminal_dim_foreground: 0x636d83ff,
    ansi: [
        [0x282c34ff, 0x636d83ff, 0x3b3f4aff],
        [0xe06c75ff, 0xea858bff, 0xa7545aff],
        [0x98c379ff, 0xaad581ff, 0x6d8f59ff],
        [0xe5c07bff, 0xffd885ff, 0xb8985bff],
        [0x61afefff, 0x85c1ffff, 0x457cadff],
        [0xc678ddff, 0xd398ebff, 0x8d54a0ff],
        [0x56b6c2ff, 0x6ed5deff, 0x3c818aff],
        [0xabb2bfff, 0xfafafaff, 0x8f969bff],
    ],
    vc_added: 0x27a657ff,
    vc_modified: 0xd3b020ff,
    vc_deleted: 0xe06c76ff,
    vc_word_added: 0x2ea04859,
    vc_word_deleted: 0x78081bcc,
    warning: [0xdec184ff, 0xdec1841a, 0x5d4c2fff],
    success: [0xa1c181ff, 0xa1c1811a, 0x38482fff],
    error: [0xd07277ff, 0xd072771a, 0x4c2b2cff],
    info_background: 0x74ade81a,
    hint: 0x788ca6ff,
    hint_background: 0x5a6f891a,
    ignored_background: 0x696b771a,
    cursor: 0x74ade8ff,
    selection: 0x74ade83d,
    syntax: SyntaxPalette {
        number: 0xbf956aff,
        comment: 0x5d636fff,
        comment_doc: 0x878e98ff,
        constant: 0xdfc184ff,
        constructor: 0x73ade9ff,
        function: 0x73ade9ff,
        keyword: 0xb477cfff,
        type_: 0x6eb4bfff,
        property: 0xd07277ff,
        string: 0xa1c181ff,
        bracket: 0xb2b9c6ff,
        punctuation_special: 0xb1574bff,
        predictive: 0x5a6a87ff,
        selector: 0xdfc184ff,
        diff_plus: 0x98c379ff,
        diff_minus: 0xe06c75ff,
    },
    // Nord frost and aurora.
    accents: [0x81a1c1ff, 0x88c0d0ff, 0xbf616aff, 0xd08770ff, 0xebcb8bff, 0xa3be8cff, 0xb48eadff],
    indent_guide: 0xd8dee9ff,
};

const LIGHT: Palette = Palette {
    border: 0xc9c9caff,
    border_variant: 0xdfdfe0ff,
    border_focused: 0x7d82e8ff,
    border_selected: 0xcbcdf6ff,
    border_disabled: 0xd3d3d4ff,
    surface: 0xebebecff,
    background: 0xdcdcddff,
    title_bar_inactive: 0xebebecff,
    element_background: 0xebebecff,
    element_hover: 0xdfdfe0ff,
    element_active: 0xcacacaff,
    element_disabled: 0xebebecff,
    text: 0x242529ff,
    text_muted: 0x58585aff,
    text_placeholder: 0x7e8086ff,
    accent: 0x5c78e2ff,
    editor: 0xfafafaff,
    editor_foreground: 0x242529ff,
    search_match: 0x5c79e266,
    search_active_match: 0xd0a92366,
    scrollbar_thumb: 0x383a414c,
    scrollbar_track_border: 0xeeeeeeff,
    active_line: 0xebebecbf,
    line_number: 0xb4b4bbff,
    active_line_number: 0x44454bff,
    hover_line_number: 0x61616bff,
    wrap_guide: 0x383a410d,
    active_wrap_guide: 0x383a411a,
    highlight_read: 0x5c78e225,
    highlight_write: 0xa3a3a466,
    terminal_background: 0xfafafaff,
    terminal_foreground: 0x2a2c33ff,
    terminal_bright_foreground: 0x2a2c33ff,
    terminal_dim_foreground: 0xbbbbbbff,
    ansi: [
        [0x000000ff, 0x000000ff, 0x555555ff],
        [0xde3e35ff, 0xde3e35ff, 0x9c2b26ff],
        [0x3f953aff, 0x3f953aff, 0x2b6927ff],
        [0xd2b67cff, 0xd2b67cff, 0xa48c5aff],
        [0x2f5af3ff, 0x2f5af3ff, 0x2140abff],
        [0x950095ff, 0xa00095ff, 0x6a006aff],
        [0x0997b3ff, 0x0bbcd6ff, 0x0a7b92ff],
        [0xbbbbbbff, 0xffffffff, 0x888888ff],
    ],
    vc_added: 0x27a657ff,
    vc_modified: 0xd3b020ff,
    vc_deleted: 0xe06c76ff,
    vc_word_added: 0x2ea04859,
    vc_word_deleted: 0xf85149cc,
    warning: [0xa48819ff, 0xfaf2e6ff, 0xf4e7d1ff],
    success: [0x669f59ff, 0xdfeadbff, 0xc8dcc1ff],
    error: [0xd36151ff, 0xfbdfd9ff, 0xf6c6bdff],
    info_background: 0xe2e2faff,
    hint: 0x7274a7ff,
    hint_background: 0xe2e2faff,
    ignored_background: 0xdcdcddff,
    cursor: 0x5c78e2ff,
    selection: 0x5c78e23d,
    syntax: SyntaxPalette {
        number: 0xad6e25ff,
        comment: 0xa2a3a7ff,
        comment_doc: 0x7c7e86ff,
        constant: 0xc18401ff,
        constructor: 0x5c78e2ff,
        function: 0x5b79e3ff,
        keyword: 0xa449abff,
        type_: 0x3882b7ff,
        property: 0xd3604fff,
        string: 0x649f57ff,
        bracket: 0x4d4f52ff,
        punctuation_special: 0xb92b46ff,
        predictive: 0x9b9ec6ff,
        selector: 0x669f59ff,
        diff_plus: 0x50a14fff,
        diff_minus: 0xe45649ff,
    },
    // Nord frost and aurora, deepened to read as text on a light surface.
    accents: [0x46689aff, 0x1f7891ff, 0xb0424eff, 0xb3583aff, 0x8f6a12ff, 0x4f7a3aff, 0x8f5a8aff],
    indent_guide: 0x3b4252ff,
};

fn theme_colors(p: &Palette) -> ThemeColors {
    let transparent = transparent_black();
    let indent_guide = color(p.indent_guide).alpha(0.1);
    let indent_guide_active = color(p.indent_guide).alpha(0.18);
    let [ansi_black, ansi_red, ansi_green, ansi_yellow, ansi_blue, ansi_magenta, ansi_cyan, ansi_white] = p.ansi;
    ThemeColors {
        border: color(p.border),
        border_variant: color(p.border_variant),
        border_focused: color(p.border_focused),
        border_selected: color(p.border_selected),
        border_transparent: transparent,
        border_disabled: color(p.border_disabled),
        elevated_surface_background: color(p.surface),
        surface_background: color(p.surface),
        background: color(p.background),
        element_background: color(p.element_background),
        element_hover: color(p.element_hover),
        element_active: color(p.element_active),
        element_selected: color(p.element_active),
        element_selection_background: color(p.selection),
        element_disabled: color(p.element_disabled),
        ghost_element_background: transparent,
        ghost_element_hover: color(p.element_hover),
        ghost_element_active: color(p.element_active),
        ghost_element_selected: color(p.element_active),
        ghost_element_disabled: color(p.element_disabled),
        text: color(p.text),
        text_muted: color(p.text_muted),
        text_placeholder: color(p.text_placeholder),
        text_disabled: color(p.text_placeholder),
        text_accent: color(p.accent),
        icon: color(p.text),
        icon_muted: color(p.text_muted),
        icon_disabled: color(p.text_placeholder),
        icon_placeholder: color(p.text_muted),
        icon_accent: color(p.accent),
        status_bar_background: color(p.background),
        title_bar_background: color(p.background),
        title_bar_inactive_background: color(p.title_bar_inactive),
        toolbar_background: color(p.editor),
        tab_bar_background: color(p.surface),
        tab_inactive_background: color(p.surface),
        tab_active_background: color(p.editor),
        search_match_background: color(p.search_match),
        search_active_match_background: color(p.search_active_match),
        search_match_border: color(p.text_muted),
        panel_background: color(p.surface),
        panel_focused_border: color(p.border_focused),
        panel_indent_guide: indent_guide,
        panel_indent_guide_hover: indent_guide_active,
        panel_indent_guide_active: indent_guide_active,
        panel_overlay_background: color(p.surface),
        panel_overlay_hover: color(p.element_hover),
        pane_focused_border: color(p.border_focused),
        pane_group_border: color(p.border),
        scrollbar_thumb_background: color(p.scrollbar_thumb),
        scrollbar_thumb_hover_background: color(p.element_hover),
        scrollbar_thumb_active_background: color(p.element_hover),
        scrollbar_thumb_border: color(p.element_hover),
        scrollbar_track_background: transparent,
        scrollbar_track_border: color(p.scrollbar_track_border),
        minimap_thumb_background: color(p.scrollbar_thumb),
        minimap_thumb_hover_background: color(p.element_hover),
        minimap_thumb_active_background: color(p.element_hover),
        minimap_thumb_border: color(p.element_hover),
        editor_foreground: color(p.editor_foreground),
        editor_code_lens_foreground: None,
        editor_background: color(p.editor),
        editor_gutter_background: color(p.editor),
        editor_active_line_background: color(p.active_line),
        editor_highlighted_line_background: color(p.surface),
        editor_line_number: color(p.line_number),
        editor_active_line_number: color(p.active_line_number),
        editor_hover_line_number: color(p.hover_line_number),
        editor_invisible: color(p.line_number),
        editor_wrap_guide: color(p.wrap_guide),
        editor_active_wrap_guide: color(p.active_wrap_guide),
        editor_indent_guide: indent_guide,
        editor_indent_guide_active: indent_guide_active,
        editor_document_highlight_read_background: color(p.highlight_read),
        editor_document_highlight_write_background: color(p.highlight_write),
        editor_document_highlight_bracket_background: color(p.highlight_read),
        editor_diff_hunk_added_background: color(p.vc_added).alpha(0.12),
        editor_diff_hunk_added_hollow_background: color(p.vc_added).alpha(0.06),
        editor_diff_hunk_added_hollow_border: color(p.vc_added).alpha(0.36),
        editor_diff_hunk_deleted_background: color(p.vc_deleted).alpha(0.12),
        editor_diff_hunk_deleted_hollow_background: color(p.vc_deleted).alpha(0.06),
        editor_diff_hunk_deleted_hollow_border: color(p.vc_deleted).alpha(0.36),
        terminal_background: color(p.terminal_background),
        terminal_foreground: color(p.terminal_foreground),
        terminal_bright_foreground: color(p.terminal_bright_foreground),
        terminal_dim_foreground: color(p.terminal_dim_foreground),
        terminal_ansi_background: color(p.terminal_background),
        terminal_ansi_black: color(ansi_black[0]),
        terminal_ansi_bright_black: color(ansi_black[1]),
        terminal_ansi_dim_black: color(ansi_black[2]),
        terminal_ansi_red: color(ansi_red[0]),
        terminal_ansi_bright_red: color(ansi_red[1]),
        terminal_ansi_dim_red: color(ansi_red[2]),
        terminal_ansi_green: color(ansi_green[0]),
        terminal_ansi_bright_green: color(ansi_green[1]),
        terminal_ansi_dim_green: color(ansi_green[2]),
        terminal_ansi_yellow: color(ansi_yellow[0]),
        terminal_ansi_bright_yellow: color(ansi_yellow[1]),
        terminal_ansi_dim_yellow: color(ansi_yellow[2]),
        terminal_ansi_blue: color(ansi_blue[0]),
        terminal_ansi_bright_blue: color(ansi_blue[1]),
        terminal_ansi_dim_blue: color(ansi_blue[2]),
        terminal_ansi_magenta: color(ansi_magenta[0]),
        terminal_ansi_bright_magenta: color(ansi_magenta[1]),
        terminal_ansi_dim_magenta: color(ansi_magenta[2]),
        terminal_ansi_cyan: color(ansi_cyan[0]),
        terminal_ansi_bright_cyan: color(ansi_cyan[1]),
        terminal_ansi_dim_cyan: color(ansi_cyan[2]),
        terminal_ansi_white: color(ansi_white[0]),
        terminal_ansi_bright_white: color(ansi_white[1]),
        terminal_ansi_dim_white: color(ansi_white[2]),
        link_text_hover: color(p.accent),
        version_control_added: color(p.vc_added),
        version_control_deleted: color(p.vc_deleted),
        version_control_modified: color(p.vc_modified),
        version_control_renamed: color(p.accent),
        version_control_conflict: color(p.warning[0]),
        version_control_ignored: color(p.text_placeholder),
        version_control_word_added: color(p.vc_word_added),
        version_control_word_deleted: color(p.vc_word_deleted),
        version_control_conflict_marker_ours: color(p.success[0]).alpha(0.1),
        version_control_conflict_marker_theirs: color(p.accent).alpha(0.1),
    }
}

fn status_colors(p: &Palette) -> StatusColors {
    let [warning, warning_background, warning_border] = p.warning.map(color);
    let [success, success_background, success_border] = p.success.map(color);
    let [error, error_background, error_border] = p.error.map(color);
    StatusColors {
        conflict: warning,
        created: success,
        created_background: success_background,
        deleted: error,
        deleted_background: error_background,
        error,
        error_background,
        error_border,
        hidden: color(p.text_placeholder),
        hint: color(p.hint),
        hint_background: color(p.hint_background),
        hint_border: color(p.border_selected),
        ignored: color(p.text_placeholder),
        ignored_background: color(p.ignored_background),
        ignored_border: color(p.border),
        info: color(p.accent),
        info_background: color(p.info_background),
        info_border: color(p.border_selected),
        modified: warning,
        renamed: color(p.accent),
        success,
        success_background,
        success_border,
        unreachable: color(p.text_muted),
        warning,
        warning_background,
        warning_border,
    }
}

fn system_colors() -> SystemColors {
    SystemColors {
        transparent: transparent_black(),
        mac_os_traffic_light_red: color(0xec6b5fff),
        mac_os_traffic_light_yellow: color(0xf4bf4eff),
        mac_os_traffic_light_green: color(0x62c454ff),
    }
}

fn syntax_theme(p: &Palette) -> SyntaxTheme {
    let s = &p.syntax;
    let italic = |hex| HighlightStyle { font_style: Some(FontStyle::Italic), ..fg(hex) };
    let bold = |hex| HighlightStyle { font_weight: Some(FontWeight::BOLD), ..fg(hex) };
    SyntaxTheme::new(
        [
            ("attribute", fg(p.accent)),
            ("boolean", fg(s.number)),
            ("comment", fg(s.comment)),
            ("comment.doc", fg(s.comment_doc)),
            // ed's comment keyword highlighting; One has no colour for it.
            ("comment.todo", bold(p.warning[0])),
            ("constant", fg(s.constant)),
            ("constructor", fg(s.constructor)),
            ("diff.minus", fg(s.diff_minus)),
            ("diff.plus", fg(s.diff_plus)),
            ("embedded", fg(p.text)),
            ("emphasis", fg(p.accent)),
            ("emphasis.strong", bold(s.number)),
            ("enum", fg(s.type_)),
            ("function", fg(s.function)),
            ("hint", fg(p.hint)),
            ("keyword", fg(s.keyword)),
            ("label", fg(p.accent)),
            // One leaves lifetimes uncoloured; ed gives them One's keyword purple.
            ("lifetime", fg(s.keyword)),
            ("link_text", italic(s.function)),
            ("link_uri", fg(s.type_)),
            ("namespace", fg(p.text)),
            ("number", fg(s.number)),
            ("operator", fg(s.type_)),
            ("predictive", italic(s.predictive)),
            ("preproc", fg(s.keyword)),
            ("primary", fg(p.editor_foreground)),
            ("property", fg(s.property)),
            ("punctuation", fg(p.editor_foreground)),
            ("punctuation.bracket", fg(s.bracket)),
            ("punctuation.delimiter", fg(s.bracket)),
            ("punctuation.list_marker", fg(s.property)),
            ("punctuation.markup", fg(s.property)),
            ("punctuation.special", fg(s.punctuation_special)),
            ("selector", fg(s.selector)),
            ("selector.pseudo", fg(p.accent)),
            ("string", fg(s.string)),
            ("string.escape", fg(s.comment_doc)),
            ("string.regex", fg(s.number)),
            ("string.special", fg(s.number)),
            ("string.special.symbol", fg(s.number)),
            ("tag", fg(p.accent)),
            ("text.literal", fg(s.string)),
            ("title", fg(s.property)),
            ("type", fg(s.type_)),
            ("variable", fg(p.editor_foreground)),
            ("variable.parameter", fg(s.property)),
            ("variable.special", fg(s.number)),
            ("variant", fg(s.function)),
        ]
        .map(|(name, style): (&str, HighlightStyle)| (name.to_owned(), style)),
    )
}

/// An RGBA hex colour, `0xrrggbbaa`.
fn color(hex: u32) -> Hsla {
    rgba(hex).into()
}

fn fg(hex: u32) -> HighlightStyle {
    HighlightStyle { color: Some(color(hex)), ..HighlightStyle::default() }
}

#[cfg(test)]
mod tests {
    use gpui::Rgba;

    use super::*;

    #[test]
    fn color_parses_rgba_hex() {
        for hex in [0x74ade866, 0x282c33ff, 0x00000000] {
            let rgba = Rgba::from(color(hex));
            let channels = [rgba.r, rgba.g, rgba.b, rgba.a].map(|channel| (channel * 255.).round() as u32);
            assert_eq!((channels[0] << 24) | (channels[1] << 16) | (channels[2] << 8) | channels[3], hex);
        }
    }

    #[test]
    fn fg_sets_only_color() {
        assert_eq!(fg(0xd07277ff), HighlightStyle { color: Some(color(0xd07277ff)), ..HighlightStyle::default() });
    }

    #[test]
    fn themes_follow_zed_one_layout() {
        for (appearance, name) in [(Appearance::Dark, "One Dark"), (Appearance::Light, "One Light")] {
            let theme = theme_for(appearance);
            assert_eq!(theme.name.as_ref(), name);
            assert_eq!(theme.appearance, appearance);

            let colors = theme.colors();
            assert_eq!(colors.title_bar_background, colors.background);
            assert_eq!(colors.status_bar_background, colors.background);
            assert_eq!(colors.tab_bar_background, colors.panel_background);
            assert_eq!(colors.tab_active_background, colors.editor_background);
            assert_eq!(colors.terminal_ansi_background, colors.terminal_background);
            assert!(colors.panel_overlay_hover.is_opaque());
            assert_eq!(colors.element_selection_background, theme.cursor_colors().selection);
            assert_eq!(colors.text.l < colors.editor_background.l, appearance.is_light());
        }
        assert_eq!(theme_for(Appearance::Dark).colors().editor_background, color(0x282c33ff));
        assert_eq!(theme_for(Appearance::Light).colors().editor_background, color(0xfafafaff));
    }

    #[test]
    fn indent_guides_keep_nord_colors() {
        let dark = theme_for(Appearance::Dark);
        assert_eq!(dark.colors().editor_indent_guide, color(0xd8dee9ff).alpha(0.1));
        assert_eq!(dark.colors().panel_indent_guide_active, color(0xd8dee9ff).alpha(0.18));
        assert_eq!(dark.accents().color_for_index(0), color(0x81a1c1ff));
        let light = theme_for(Appearance::Light);
        assert_eq!(light.colors().panel_indent_guide, color(0x3b4252ff).alpha(0.1));
        assert_eq!(light.accents().color_for_index(2), color(0xb0424eff));
    }

    #[test]
    fn status_colors_share_one_triples() {
        let status = status_colors(&DARK);
        assert_eq!(status.conflict, status.warning);
        assert_eq!(status.modified, status.warning);
        assert_eq!(status.created, status.success);
        assert_eq!(status.deleted_background, status.error_background);
        assert_eq!(status.error_background, color(0xd072771a));
        assert_eq!(status_colors(&LIGHT).error_background, color(0xfbdfd9ff));
    }

    #[test]
    fn syntax_theme_resolves_capture_names() {
        let syntax = theme_for(Appearance::Dark).syntax();
        assert_eq!(syntax.style_for_name("keyword").and_then(|style| style.color), Some(color(0xb477cfff)));
        assert_eq!(
            syntax.style_for_name("emphasis.strong").and_then(|style| style.font_weight),
            Some(FontWeight::BOLD)
        );
        assert_eq!(syntax.style_for_name("predictive").and_then(|style| style.font_style), Some(FontStyle::Italic));
        assert!(syntax.highlight_id("string.escape").is_some());
        assert_eq!(syntax.style_for_name("comment.todo").and_then(|style| style.color), Some(color(0xdec184ff)));
        assert_eq!(syntax.style_for_name("lifetime").and_then(|style| style.color), Some(color(0xb477cfff)));
        // Captures One leaves out fall back to their prefix.
        assert_eq!(syntax.highlight_id("type.builtin"), syntax.highlight_id("type"));
        assert!(syntax.style_for_name("missing").is_none());

        let light = theme_for(Appearance::Light).syntax();
        assert_eq!(light.style_for_name("keyword").and_then(|style| style.color), Some(color(0xa449abff)));
    }

    #[test]
    fn syntax_highlight_ids_match_across_appearances() {
        // Grammar highlight maps are resolved once, so an id must mean the same capture in both.
        let (dark, light) = (syntax_theme(&DARK), syntax_theme(&LIGHT));
        let mut id = 0_usize;
        while let Some(name) = dark.get_capture_name(id) {
            assert_eq!(light.get_capture_name(id), Some(name));
            id += 1;
        }
        assert!(id > 0 && light.get_capture_name(id).is_none());
    }

    #[test]
    fn theme_for_is_one_static_instance_per_appearance() {
        assert!(std::ptr::eq(theme_for(Appearance::Dark), theme_for(Appearance::Dark)));
        assert!(std::ptr::eq(theme_for(Appearance::Light), theme_for(Appearance::Light)));
        assert_ne!(theme_for(Appearance::Dark), theme_for(Appearance::Light));
        assert_eq!(theme_for(Appearance::Dark).syntax(), &syntax_theme(&DARK));
    }

    // The only test that touches the active appearance, which is process-wide.
    #[test]
    fn set_appearance_switches_the_active_theme() {
        assert!(std::ptr::eq(theme(), theme_for(Appearance::Dark)));
        assert!(!set_appearance(Appearance::Dark));
        assert!(set_appearance(Appearance::Light));
        assert!(std::ptr::eq(theme(), theme_for(Appearance::Light)));
        assert!(!set_appearance(Appearance::Light));
        assert!(set_appearance(Appearance::Dark));
        assert!(std::ptr::eq(theme(), theme_for(Appearance::Dark)));
    }

    #[test]
    fn accent_colors_cycle() {
        let accents = theme_for(Appearance::Dark).accents();
        assert_eq!(accents.color_for_index(accents.0.len() as u32), accents.color_for_index(0));
    }
}
