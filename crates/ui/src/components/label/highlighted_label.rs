use std::ops::Range;

use gpui::App;
use gpui::FontWeight;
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
use crate::utils::replace_control_characters_remapping_offsets;

#[derive(IntoElement)]
pub struct HighlightedLabel {
    base: LabelLike,
    label: SharedString,
    highlight_indices: Vec<usize>,
}

impl HighlightedLabel {
    /// Constructs a label with the given characters highlighted.
    /// Characters are identified by UTF-8 byte position.
    #[track_caller]
    pub fn new(label: impl Into<SharedString>, mut highlight_indices: Vec<usize>) -> Self {
        let label = label.into();

        if let Some(index) = highlight_indices.iter().find(|&i| !label.is_char_boundary(*i)) {
            let location = std::panic::Location::caller();
            log::error!("highlight index {index} is not a valid UTF-8 boundary (called from {location})");
            highlight_indices.clear();
        }

        Self { base: LabelLike::new(), label, highlight_indices }
    }

    /// Constructs a label with the given byte ranges highlighted.
    /// Assumes that the highlight ranges are valid UTF-8 byte positions.
    pub fn from_ranges(label: impl Into<SharedString>, highlight_ranges: Vec<Range<usize>>) -> Self {
        let label = label.into();
        let highlight_indices = highlight_ranges
            .iter()
            .flat_map(|range| {
                let mut indices = Vec::new();
                let mut index = range.start;
                while index < range.end {
                    indices.push(index);
                    index += label[index..].chars().next().map_or(0, |c| c.len_utf8());
                }
                indices
            })
            .collect();

        Self { base: LabelLike::new(), label, highlight_indices }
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

    fn style(&mut self) -> &mut StyleRefinement {
        self.base.base.style()
    }

    pub fn flex_1(mut self) -> Self {
        self.style().flex_grow = Some(1.);
        self.style().flex_shrink = Some(1.);
        self.style().flex_basis = Some(gpui::relative(0.).into());
        self
    }

    pub fn flex_none(mut self) -> Self {
        self.style().flex_grow = Some(0.);
        self.style().flex_shrink = Some(0.);
        self
    }
}

impl LabelCommon for HighlightedLabel {
    fn size(mut self, size: LabelSize) -> Self {
        self.base = self.base.size(size);
        self
    }

    fn weight(mut self, weight: FontWeight) -> Self {
        self.base = self.base.weight(weight);
        self
    }

    fn line_height_style(mut self, line_height_style: LineHeightStyle) -> Self {
        self.base = self.base.line_height_style(line_height_style);
        self
    }

    fn color(mut self, color: Color) -> Self {
        self.base = self.base.color(color);
        self
    }

    fn strikethrough(mut self) -> Self {
        self.base = self.base.strikethrough();
        self
    }

    fn italic(mut self) -> Self {
        self.base = self.base.italic();
        self
    }

    fn alpha(mut self, alpha: f32) -> Self {
        self.base = self.base.alpha(alpha);
        self
    }

    fn underline(mut self) -> Self {
        self.base = self.base.underline();
        self
    }

    fn truncate(mut self) -> Self {
        self.base = self.base.truncate();
        self
    }

    fn single_line(mut self) -> Self {
        // The highlight indices are byte offsets into the label, and every
        // stand-in is wider in bytes than the character it replaces, so they
        // have to move with the text. Left alone they would index into the
        // middle of a character, which panics when the highlight ranges are
        // built — in release builds too.
        if let Some(replaced) = replace_control_characters_remapping_offsets(&self.label, &mut self.highlight_indices) {
            self.label = SharedString::from(replaced);
        }
        self.base = self.base.single_line();
        self
    }

    fn buffer_font(mut self) -> Self {
        self.base = self.base.buffer_font();
        self
    }

    fn inline_code(mut self) -> Self {
        self.base = self.base.inline_code();
        self
    }
}

fn highlight_ranges(text: &str, indices: &[usize], style: HighlightStyle) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut highlight_indices = indices.iter().copied().peekable();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();

    while let Some(start_ix) = highlight_indices.next() {
        let mut end_ix = start_ix;

        loop {
            end_ix += text[end_ix..].chars().next().map_or(0, |c| c.len_utf8());
            if highlight_indices.next_if(|&ix| ix == end_ix).is_none() {
                break;
            }
        }

        highlights.push((start_ix..end_ix, style));
    }

    highlights
}

impl RenderOnce for HighlightedLabel {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let highlight_color = theme::theme().colors().text_accent;

        let highlights = highlight_ranges(
            &self.label,
            &self.highlight_indices,
            HighlightStyle { color: Some(highlight_color), ..Default::default() },
        );

        let mut text_style = window.text_style();
        text_style.color = self.base.color.color();

        self.base.child(StyledText::new(self.label).with_default_highlights(&text_style, highlights))
    }
}
