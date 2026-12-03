use gpui::AnyElement;
use gpui::App;
use gpui::FluentBuilder as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui_shared_string::SharedString;
use icons::SvgIcon;

use crate::Color;
use crate::DynamicSpacing;
use crate::Icon;
use crate::IconSize;
use crate::Label;
use crate::LabelCommon as _;
use crate::LabelSize;
use crate::h_flex;
use crate::traits::toggleable::Toggleable;

#[derive(IntoElement)]
pub struct ListSubHeader {
    label: SharedString,
    start_slot: Option<SvgIcon>,
    end_slot: Option<AnyElement>,
    inset: bool,
    selected: bool,
}

impl ListSubHeader {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self { label: label.into(), start_slot: None, end_slot: None, inset: false, selected: false }
    }

    pub const fn left_icon(mut self, left_icon: Option<SvgIcon>) -> Self {
        self.start_slot = left_icon;
        self
    }

    pub fn end_slot(mut self, end_slot: AnyElement) -> Self {
        self.end_slot = Some(end_slot);
        self
    }

    pub const fn inset(mut self, inset: bool) -> Self {
        self.inset = inset;
        self
    }
}

impl Toggleable for ListSubHeader {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

impl RenderOnce for ListSubHeader {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        h_flex().flex_1().w_full().relative().pb(DynamicSpacing::Base04.rems()).px(DynamicSpacing::Base02.rems()).child(
            div()
                .h_5()
                .when(self.inset, |this| this.px_2())
                .when(self.selected, |this| this.bg(theme::theme().colors().ghost_element_selected))
                .flex()
                .flex_1()
                .w_full()
                .gap_1()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .items_center()
                        .children(self.start_slot.map(|i| Icon::new(i).color(Color::Muted).size(IconSize::Small)))
                        .child(Label::new(self.label.clone()).color(Color::Muted).size(LabelSize::Small)),
                )
                .children(self.end_slot),
        )
    }
}
