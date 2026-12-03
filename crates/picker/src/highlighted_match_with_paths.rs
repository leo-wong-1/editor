use gpui::App;
use gpui::Div;
use gpui::FluentBuilder as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use ui::Color;
use ui::HighlightedLabel;
use ui::Icon;
use ui::IconSize;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::h_flex;
use ui::v_flex;

#[derive(Clone)]
pub struct HighlightedMatchWithPaths {
    pub match_label: HighlightedMatch,
    pub paths: Vec<HighlightedMatch>,
    pub active: bool,
}

#[derive(Debug, Clone, IntoElement)]
pub struct HighlightedMatch {
    pub text: String,
    pub highlight_positions: Vec<usize>,
    pub color: Color,
}

impl HighlightedMatch {
    pub fn join(components: impl Iterator<Item = Self>, separator: &str) -> Self {
        // Track a running byte offset and insert separators between parts.
        let mut first = true;
        let mut byte_offset = 0;
        let mut text = String::new();
        let mut highlight_positions = Vec::new();
        for component in components {
            if !first {
                text.push_str(separator);
                byte_offset += separator.len();
            }
            first = false;

            highlight_positions.extend(component.highlight_positions.iter().map(|position| position + byte_offset));
            text.push_str(&component.text);
            byte_offset += component.text.len();
        }

        Self { text, highlight_positions, color: Color::Default }
    }

    pub fn color(self, color: Color) -> Self {
        Self { color, ..self }
    }
}
impl RenderOnce for HighlightedMatch {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        HighlightedLabel::new(self.text, self.highlight_positions).single_line().color(self.color).truncate()
    }
}

impl HighlightedMatchWithPaths {
    fn render_paths_children(&self, element: Div) -> Div {
        element.children(self.paths.clone().into_iter().map(|path| {
            HighlightedLabel::new(path.text, path.highlight_positions)
                .single_line()
                .size(LabelSize::Small)
                .color(Color::Muted)
        }))
    }

    pub const fn is_active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }
}

impl RenderOnce for HighlightedMatchWithPaths {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        v_flex()
            .min_w_0()
            .child(h_flex().gap_1().child(self.match_label.clone()).when(self.active, |this| {
                this.child(Icon::new(icons::CHECK).size(IconSize::Small).color(Color::Accent))
            }))
            .when(!self.paths.is_empty(), |this| self.render_paths_children(this))
    }
}
