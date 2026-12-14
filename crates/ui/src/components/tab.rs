use std::cmp::Ordering;

use gpui::AnyElement;
use gpui::App;
use gpui::Div;
use gpui::ElementId;
use gpui::FluentBuilder as _;
use gpui::Hsla;
use gpui::InteractiveElement;
use gpui::IntoElement;
use gpui::ParentElement;
use gpui::Pixels;
use gpui::RenderOnce;
use gpui::Stateful;
use gpui::StatefulInteractiveElement;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::px;
use smallvec::SmallVec;

use crate::DynamicSpacing;
use crate::h_flex;
use crate::traits::toggleable::Toggleable;

const START_TAB_SLOT_SIZE: Pixels = px(12.);
const END_TAB_SLOT_SIZE: Pixels = px(14.);
/// Matches `workspace::CARD_RADIUS`, so the tab, its flares and the card's corners all share one curve.
pub(crate) const FOLDER_TAB_RADIUS: Pixels = px(10.);

/// The position of a [`Tab`] within a list of tabs.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum TabPosition {
    /// The tab is first in the list.
    First,

    /// The [`Ordering`] is this tab's position relative to the selected tab.
    Middle(Ordering),

    /// The tab is last in the list.
    Last,
}

/// How a [`Tab`] (and its [`TabBar`](crate::TabBar)) is drawn.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
pub enum TabStyle {
    /// Fills the tab bar height with rounded tops; the active tab joins the card below.
    #[default]
    Folder,
    /// A rounded button inside the card; the active one has full-contrast text and no fill.
    Pill,
}

#[derive(IntoElement)]
pub struct Tab {
    div: Stateful<Div>,
    selected: bool,
    style: TabStyle,
    floating: bool,
    position: TabPosition,
    start_slot: Option<AnyElement>,
    end_slot: Option<AnyElement>,
    children: SmallVec<[AnyElement; 2]>,
    overlays: SmallVec<[AnyElement; 2]>,
}

impl Tab {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            div: div().id(id.into()),
            selected: false,
            style: TabStyle::Folder,
            floating: false,
            position: TabPosition::First,
            start_slot: None,
            end_slot: None,
            children: SmallVec::new(),
            overlays: SmallVec::new(),
        }
    }

    pub const fn position(mut self, position: TabPosition) -> Self {
        self.position = position;
        self
    }

    pub const fn style(mut self, style: TabStyle) -> Self {
        self.style = style;
        self
    }

    /// Drawn away from a tab bar (a drag preview): no base flares, and an inactive tab keeps its fill.
    pub const fn floating(mut self) -> Self {
        self.floating = true;
        self
    }

    pub fn start_slot<E: IntoElement>(mut self, element: impl Into<Option<E>>) -> Self {
        self.start_slot = element.into().map(IntoElement::into_any_element);
        self
    }

    pub fn end_slot<E: IntoElement>(mut self, element: impl Into<Option<E>>) -> Self {
        self.end_slot = element.into().map(IntoElement::into_any_element);
        self
    }

    /// Positioned against the tab's shape (it is `relative`) and painted behind its content,
    /// e.g. a drop indicator.
    pub fn overlay(mut self, overlay: impl IntoElement) -> Self {
        self.overlays.push(overlay.into_any_element());
        self
    }

    /// The gap between neighbouring tabs of `style`.
    pub const fn spacing(style: TabStyle) -> Pixels {
        match style {
            TabStyle::Folder => px(2.),
            TabStyle::Pill => DynamicSpacing::Base04.px(),
        }
    }

    pub fn container_height() -> Pixels {
        DynamicSpacing::Base32.px() + DynamicSpacing::Base04.px()
    }

    /// A pill tab's height: the top-row buttons' (`workspace::TOP_ROW_BUTTON_SIZE`).
    pub const fn pill_height() -> Pixels {
        px(26.)
    }
}

impl InteractiveElement for Tab {
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.div.interactivity()
    }
}

impl StatefulInteractiveElement for Tab {}

impl Toggleable for Tab {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

impl ParentElement for Tab {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Tab {
    #[expect(refining_impl_trait)]
    fn render(self, _: &mut Window, _: &mut App) -> Stateful<Div> {
        let (text_color, tab_bg, _tab_hover_bg, _tab_active_bg) = if self.selected {
            (
                theme::theme().colors().text,
                theme::theme().colors().tab_active_background,
                theme::theme().colors().element_hover,
                theme::theme().colors().element_active,
            )
        } else {
            (
                theme::theme().colors().text_muted,
                theme::theme().colors().tab_inactive_background,
                theme::theme().colors().ghost_element_hover,
                theme::theme().colors().ghost_element_active,
            )
        };

        let start_slot = h_flex().size(START_TAB_SLOT_SIZE).justify_center().children(self.start_slot);
        let end_slot = h_flex().size(END_TAB_SLOT_SIZE).justify_center().children(self.end_slot);

        if self.style == TabStyle::Pill {
            // Selection is shown by text contrast (and the item's own icon colour), not a fill,
            // matching the title bar's mode switch.
            let text_color =
                if self.selected { theme::theme().colors().text } else { theme::theme().colors().text_muted };
            let hover_bg = theme::theme().colors().ghost_element_hover;
            return self
                .div
                .h(Tab::container_height())
                .flex()
                .items_center()
                .pr(Tab::spacing(TabStyle::Pill))
                .cursor_pointer()
                .child(
                    h_flex()
                        .group("")
                        .relative()
                        .h(Tab::pill_height())
                        .rounded_sm()
                        .hover(|s| s.bg(hover_bg))
                        .px(DynamicSpacing::Base08.px())
                        .gap(DynamicSpacing::Base04.rems())
                        .text_color(text_color)
                        .children(self.overlays)
                        .child(start_slot)
                        .children(self.children)
                        .child(end_slot),
                );
        }

        // The active tab flares into the card below; inactive tabs are the bar's colour, so they
        // paint no fill that would cover a neighbouring flare.
        let flares = self.selected && !self.floating;
        let chrome_bg = theme::theme().colors().tab_bar_background;
        self.div
            .h(Tab::container_height())
            .flex()
            .items_center()
            .pl(folder_lead(self.position, self.floating))
            .pr(Tab::spacing(TabStyle::Folder))
            .cursor_pointer()
            .child(
                h_flex()
                    .group("")
                    .relative()
                    .h_full()
                    .rounded_t(FOLDER_TAB_RADIUS)
                    .when(self.selected || self.floating, |this| this.bg(tab_bg))
                    .px(DynamicSpacing::Base12.px())
                    .gap(DynamicSpacing::Base04.rems())
                    .text_color(text_color)
                    .when(flares, |this| {
                        this.child(base_flare(true, tab_bg, chrome_bg)).child(base_flare(false, tab_bg, chrome_bg))
                    })
                    .children(self.overlays)
                    .child(start_slot)
                    .children(self.children)
                    .child(end_slot),
            )
    }
}

/// Room before the first folder tab for its start flare, which with the card's rounded corner
/// below makes an S-curve.
fn folder_lead(position: TabPosition, floating: bool) -> Pixels {
    if position == TabPosition::First && !floating { FOLDER_TAB_RADIUS } else { px(0.) }
}

/// A concave curve beside the base of the active folder tab, joining it to the card's top edge:
/// a tab-coloured square under a chrome-coloured one rounded on its corner nearest the tab.
fn base_flare(at_start: bool, tab_bg: Hsla, chrome_bg: Hsla) -> Div {
    let flare = div().absolute().bottom_0().size(FOLDER_TAB_RADIUS).bg(tab_bg);
    let mask = div().size_full().bg(chrome_bg);
    if at_start {
        flare.left(-FOLDER_TAB_RADIUS).child(mask.rounded_br(FOLDER_TAB_RADIUS))
    } else {
        flare.right(-FOLDER_TAB_RADIUS).child(mask.rounded_bl(FOLDER_TAB_RADIUS))
    }
}

#[cfg(test)]
mod tests {
    use gpui::Length;
    use gpui::Styled as _;

    use super::FOLDER_TAB_RADIUS;
    use super::Ordering;
    use super::Tab;
    use super::TabPosition;
    use super::base_flare;
    use super::folder_lead;
    use super::px;

    #[test]
    fn spacing_and_container_height() {
        assert_eq!(Tab::spacing(super::TabStyle::Folder), px(2.));
        assert_eq!(Tab::spacing(super::TabStyle::Pill), px(4.));
        assert_eq!(Tab::container_height(), px(36.));
    }

    #[test]
    fn base_flare_works() {
        let (tab_bg, chrome_bg) = (gpui::hsla(0., 1., 0.5, 1.), gpui::hsla(0.66, 1., 0.5, 1.));
        let offset = Some(Length::from(-FOLDER_TAB_RADIUS));

        let mut start = base_flare(true, tab_bg, chrome_bg);
        let style = start.style();
        assert_eq!(style.background, Some(tab_bg.into()));
        assert_eq!(style.inset.left, offset);
        assert_eq!(style.inset.right, None);
        assert_eq!(style.inset.bottom, Some(Length::from(px(0.))));
        assert_eq!(style.size.width, Some(Length::from(FOLDER_TAB_RADIUS)));
        assert_eq!(style.size.height, Some(Length::from(FOLDER_TAB_RADIUS)));

        let mut end = base_flare(false, tab_bg, chrome_bg);
        let style = end.style();
        assert_eq!(style.inset.right, offset);
        assert_eq!(style.inset.left, None);
    }

    #[test]
    fn folder_lead_works() {
        assert_eq!(folder_lead(TabPosition::First, false), FOLDER_TAB_RADIUS);
        assert_eq!(folder_lead(TabPosition::First, true), px(0.));
        assert_eq!(folder_lead(TabPosition::Middle(Ordering::Less), false), px(0.));
        assert_eq!(folder_lead(TabPosition::Last, false), px(0.));
    }

    #[test]
    fn floating() {
        assert!(!Tab::new("tab").floating);
        assert!(Tab::new("tab").floating().floating);
    }
}
