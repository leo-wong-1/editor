use gpui::App;
use gpui::FontWeight;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;

use crate::Label;
use crate::LabelCommon as _;
use crate::LabelSize;
use crate::h_flex;
use crate::styles::rems_from_px;

/// The count is capped at 99 and displayed as "99+" beyond that.
#[derive(IntoElement)]
pub struct CountBadge {
    count: usize,
}

impl CountBadge {
    pub const fn new(count: usize) -> Self {
        Self { count }
    }
}

impl RenderOnce for CountBadge {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        let label = if self.count > 99 { "99+".to_owned() } else { self.count.to_string() };

        let bg = theme::theme().colors().editor_background.blend(theme::theme().status().error.opacity(0.4));

        h_flex()
            .absolute()
            .top_0()
            .right_0()
            .p_px()
            .h_3p5()
            .min_w_3p5()
            .rounded_full()
            .justify_center()
            .text_center()
            .border_1()
            .border_color(theme::theme().colors().border)
            .bg(bg)
            .shadow_sm()
            .child(Label::new(label).size(LabelSize::Custom(rems_from_px(9_f32))).weight(FontWeight::MEDIUM))
    }
}
