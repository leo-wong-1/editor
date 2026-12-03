use gpui::App;
use gpui::FluentBuilder as _;
use gpui::Hsla;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;

use crate::Color;
use crate::Icon;

#[derive(IntoElement)]
pub struct Indicator {
    border_color: Option<Color>,
    pub color: Color,
}

impl Indicator {
    pub const fn dot() -> Self {
        Self { border_color: None, color: Color::Default }
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }
}

impl RenderOnce for Indicator {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        let container = div().flex_none();
        container
            .when_some(self.border_color, |this, border_color| this.border_1().border_color(border_color.color()))
            .w_1p5()
            .h_1p5()
            .rounded_full()
            .bg(self.color.color())
    }
}

#[derive(IntoElement)]
pub(crate) struct IconWithIndicator {
    icon: Icon,
    indicator: Option<Indicator>,
    indicator_border_color: Option<Hsla>,
}

impl IconWithIndicator {
    pub(crate) const fn new(icon: Icon, indicator: Option<Indicator>) -> Self {
        Self { icon, indicator, indicator_border_color: None }
    }

    pub(crate) const fn indicator_border_color(mut self, color: Option<Hsla>) -> Self {
        self.indicator_border_color = color;
        self
    }
}

impl RenderOnce for IconWithIndicator {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        let indicator_border_color =
            self.indicator_border_color.unwrap_or_else(|| theme::theme().colors().elevated_surface_background);

        div().relative().child(self.icon).when_some(self.indicator, |this, indicator| {
            this.child(
                div()
                    .absolute()
                    .size_2p5()
                    .border_2()
                    .border_color(indicator_border_color)
                    .rounded_full()
                    .bottom_neg_0p5()
                    .right_neg_0p5()
                    .child(indicator),
            )
        })
    }
}
