use gpui::Context;
use gpui::FocusHandle;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::Window;
use gpui::div;
use icons::SvgIcon;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::IconButton;
use ui::IconSize;
use ui::Tooltip;
use workspace::ItemHandle;
use workspace::StatusItemView;
use workspace::status_item_color;

use crate::ProjectSearchView;

const SEARCH_ICON: SvgIcon = icons::MAGNIFYING_GLASS;

pub struct SearchButton {
    pane_item_focus_handle: Option<FocusHandle>,
    search_active: bool,
}

impl SearchButton {
    pub const fn new() -> Self {
        Self { pane_item_focus_handle: None, search_active: false }
    }
}

impl Default for SearchButton {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for SearchButton {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let button = div();

        let focus_handle = self.pane_item_focus_handle.clone();
        button.child(
            IconButton::new("project-search-indicator", SEARCH_ICON)
                .icon_size(IconSize::Small)
                .icon_color(status_item_color(self.search_active))
                .tab_index(0_isize)
                .tooltip(move |_window, cx| {
                    if let Some(focus_handle) = &focus_handle {
                        Tooltip::for_action_in(
                            "Project Search",
                            &actions::pane::DeploySearch::default(),
                            focus_handle,
                            cx,
                        )
                    } else {
                        Tooltip::for_action("Project Search", &actions::pane::DeploySearch::default(), cx)
                    }
                })
                .on_click(cx.listener(|_this, _, window, cx| {
                    window.dispatch_action(Box::new(actions::pane::DeploySearch::default()), cx);
                })),
        )
    }
}

impl StatusItemView for SearchButton {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pane_item_focus_handle = active_pane_item.map(|item| item.item_focus_handle(cx));
        self.search_active = active_pane_item.is_some_and(|item| item.downcast::<ProjectSearchView>().is_some());
        cx.notify();
    }
}
