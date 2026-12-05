use gpui::WindowBackgroundAppearance;

/// Returns the [WindowBackgroundAppearance].
fn window_appearance() -> WindowBackgroundAppearance {
    theme::theme().styles.window_background_appearance
}

/// Whether the window and its surfaces are expected to be transparent, needing extra steps to
/// avoid transparent backgrounds.
pub fn theme_is_transparent() -> bool {
    matches!(window_appearance(), WindowBackgroundAppearance::Transparent | WindowBackgroundAppearance::Blurred)
}
