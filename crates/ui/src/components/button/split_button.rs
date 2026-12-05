use gpui::AnyElement;
use gpui::App;
use gpui::BoxShadow;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::hsla;
use gpui::px;

use super::ButtonLike;
use crate::Divider;
use crate::ElevationIndex;
use crate::h_flex;

/// A primary [`ButtonLike`] action on the left and any element (typically a dropdown trigger) on
/// the right, separated by a divider.
#[derive(IntoElement)]
pub struct SplitButton {
    left: ButtonLike,
    right: AnyElement,
}

impl SplitButton {
    pub const fn new(left: ButtonLike, right: AnyElement) -> Self {
        Self { left, right }
    }
}

impl RenderOnce for SplitButton {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        let outline =
            BoxShadow::new(px(0.), px(0.), theme::theme().colors().border.opacity(0.8)).spread_radius(px(1.)).inset();

        h_flex()
            .relative()
            .rounded_sm()
            .child(div().flex_grow_1().child(self.left))
            .child(Divider::vertical().h_auto().self_stretch().color(crate::DividerColor::Border))
            .child(self.right)
            .child(div().absolute().inset_0().rounded_sm().shadow(vec![outline]))
            .bg(ElevationIndex::Surface.on_elevation_bg())
            .shadow(vec![BoxShadow::new(px(0.), px(1.), hsla(0.0, 0.0, 0.0, 0.16))])
    }
}
