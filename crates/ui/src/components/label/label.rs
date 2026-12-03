use std::borrow::Cow;
use std::ops::Range;

use gpui::App;
use gpui::HighlightStyle;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::StyleRefinement;
use gpui::Styled as _;
use gpui::StyledText;
use gpui::Window;
use gpui_shared_string::SharedString;

use crate::Color;
use crate::LabelCommon;
use crate::LabelLike;
use crate::LabelSize;
use crate::LineHeightStyle;
use crate::font;
use crate::utils::replace_control_characters;

/// A struct representing a label element in the UI.
///
/// The `Label` struct stores the label text and common properties for a label element.
/// It provides methods for modifying these properties.
#[derive(IntoElement)]
pub struct Label {
    base: LabelLike,
    label: SharedString,
    render_code_spans: bool,
}

impl Label {
    /// Creates a new [`Label`] with the given text.
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self { base: LabelLike::new(), label: label.into(), render_code_spans: false }
    }

    /// Truncates the label from the start, keeping the end visible.
    pub fn truncate_start(mut self) -> Self {
        self.base = self.base.truncate_start();
        self
    }

    /// Truncates overflowing text with an ellipsis (`…`) in the middle if needed.
    pub fn truncate_middle(mut self) -> Self {
        self.base = self.base.truncate_middle();
        self
    }

    // Style methods.
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.base.style()
    }

    gpui_macros::margin_style_methods!({
        visibility: pub
    });

    pub fn flex_1(mut self) -> Self {
        self.style().flex_grow = Some(1.);
        self.style().flex_shrink = Some(1.);
        self.style().flex_basis = Some(gpui::relative(0.).into());
        self
    }

    pub fn flex_shrink(mut self) -> Self {
        self.style().flex_shrink = Some(1.);
        self
    }
}

impl LabelCommon for Label {
    /// Sets the size of the label using a [`LabelSize`].
    fn size(mut self, size: LabelSize) -> Self {
        self.base = self.base.size(size);
        self
    }

    /// Sets the weight of the label using a [`FontWeight`].
    fn weight(mut self, weight: gpui::FontWeight) -> Self {
        self.base = self.base.weight(weight);
        self
    }

    /// Sets the line height style of the label using a [`LineHeightStyle`].
    fn line_height_style(mut self, line_height_style: LineHeightStyle) -> Self {
        self.base = self.base.line_height_style(line_height_style);
        self
    }

    /// Sets the color of the label using a [`Color`].
    fn color(mut self, color: Color) -> Self {
        self.base = self.base.color(color);
        self
    }

    /// Sets the strikethrough property of the label.
    fn strikethrough(mut self) -> Self {
        self.base = self.base.strikethrough();
        self
    }

    /// Sets the italic property of the label.
    fn italic(mut self) -> Self {
        self.base = self.base.italic();
        self
    }

    /// Sets the alpha property of the color of label.
    fn alpha(mut self, alpha: f32) -> Self {
        self.base = self.base.alpha(alpha);
        self
    }

    fn underline(mut self) -> Self {
        self.base = self.base.underline();
        self
    }

    /// Truncates overflowing text with an ellipsis (`…`) if needed.
    fn truncate(mut self) -> Self {
        self.base = self.base.truncate();
        self
    }

    fn single_line(mut self) -> Self {
        if let Cow::Owned(replaced) = replace_control_characters(&self.label) {
            self.label = SharedString::from(replaced);
        }
        self.base = self.base.single_line();
        self
    }

    fn buffer_font(mut self) -> Self {
        self.base = self.base.buffer_font();
        self
    }

    /// Styles the label to look like inline code.
    fn inline_code(mut self) -> Self {
        self.base = self.base.inline_code();
        self
    }
}

impl RenderOnce for Label {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        if self.render_code_spans
            && let Some((stripped, code_ranges)) = parse_backtick_spans(&self.label)
        {
            let buffer_font_family = font::buffer_font().family.clone();
            let background_color = theme::theme().colors().element_background;

            let highlights = code_ranges.iter().map(|range| {
                (range.clone(), HighlightStyle { background_color: Some(background_color), ..Default::default() })
            });

            let font_overrides = code_ranges.iter().map(|range| (range.clone(), buffer_font_family.clone()));

            return self.base.child(
                StyledText::new(stripped).with_highlights(highlights).with_font_family_overrides(font_overrides),
            );
        }
        self.base.child(self.label)
    }
}

/// Parses backtick-delimited code spans from a string.
///
/// Returns `None` if there are no matched backtick pairs.
/// Otherwise returns the text with backticks stripped and the byte ranges
/// of the code spans in the stripped string.
fn parse_backtick_spans(text: &str) -> Option<(SharedString, Vec<Range<usize>>)> {
    if !text.contains('`') {
        return None;
    }

    let mut stripped = String::with_capacity(text.len());
    let mut code_ranges = Vec::new();
    let mut in_code = false;
    let mut code_start = 0;

    for ch in text.chars() {
        if ch == '`' {
            if in_code {
                code_ranges.push(code_start..stripped.len());
            } else {
                code_start = stripped.len();
            }
            in_code = !in_code;
        } else {
            stripped.push(ch);
        }
    }

    if code_ranges.is_empty() {
        return None;
    }

    Some((SharedString::from(stripped), code_ranges))
}
