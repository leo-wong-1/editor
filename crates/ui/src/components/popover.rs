use gpui::AnyElement;
use gpui::App;
use gpui::FluentBuilder as _;
use gpui::IntoElement;
use gpui::ParentElement;
use gpui::Pixels;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::px;
use smallvec::SmallVec;

use crate::traits::styled_ext::StyledExt as _;
use crate::v_flex;

/// Y height added beyond the size of the contents.
pub const POPOVER_Y_PADDING: Pixels = px(8.);

/// Positioned statically relative to the launching element, not the mouse (unlike
/// [`ContextMenu`](crate::ContextMenu)), and opening it should not change the current view.
#[derive(IntoElement)]
pub struct Popover {
    children: SmallVec<[AnyElement; 2]>,
    aside: Option<AnyElement>,
}

impl RenderOnce for Popover {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .flex()
            .gap_1()
            .child(v_flex().elevation_2().py(POPOVER_Y_PADDING / 2.).child(div().children(self.children)))
            .when_some(self.aside, |this, aside| {
                this.child(v_flex().elevation_2().bg(theme::theme().colors().surface_background).px_1().child(aside))
            })
    }
}

impl Default for Popover {
    fn default() -> Self {
        Self::new()
    }
}

impl Popover {
    pub fn new() -> Self {
        Self { children: SmallVec::new(), aside: None }
    }
}

impl ParentElement for Popover {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}
