use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use actions::pane::SplitDirection;
use actions::pane::SplitMode;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Div;
use gpui::DragMoveEvent;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::Focusable as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement as _;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use gpui::px;
use project::Project;
use ui::h_flex;
use ui::utils::CARD_GAP;

use crate::Event;
use crate::NavHistory;
use crate::Pane;
use crate::PaneRenderContext;
use crate::PaneSearchBarCallbacks;
use crate::Workspace;
use crate::WorkspaceMode;
use crate::dock::SIDEBAR_MIN_WIDTH;
use crate::pane;

pub(crate) const GIT_HISTORY_SIDEBAR_WIDTH: Pixels = px(320.);

#[derive(Clone)]
struct DraggedGitHistorySidebar;

/// Keeps the git history sidebar between its minimum and 60% of the window.
fn clamp_git_history_sidebar_width(width: Pixels, available: Pixels) -> Pixels {
    width.min(available * 0.6).max(SIDEBAR_MIN_WIDTH)
}

impl Workspace {
    pub(super) fn render_git_history(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let pane = self.active_git_history_pane.clone();
        let zoomed_pane = self.zoomed_pane(WorkspaceMode::GitHistory, cx);
        let side_card = self.git_history_side_card(cx);
        let panes = if let Some(zoomed_pane) = zoomed_pane {
            self.git_history_center.render_zoomed(&zoomed_pane, cx).into_any_element()
        } else {
            let weak_handle = self.weak_handle();
            let render_cx = PaneRenderContext { active_pane: &pane, workspace: &weak_handle };
            self.git_history_center.render(None, &render_cx, window, cx).into_any_element()
        };
        let content = h_flex()
            .size_full()
            .on_drag_move(cx.listener(|workspace, e: &DragMoveEvent<DraggedGitHistorySidebar>, _, cx| {
                workspace.git_history_sidebar_width =
                    clamp_git_history_sidebar_width(e.event.position.x - e.bounds.left(), e.bounds.size.width);
                cx.notify();
            }))
            .when_some(side_card, |this, side_card| {
                this.child(
                    div()
                        .id("git-history-sidebar")
                        .relative()
                        .flex_none()
                        .h_full()
                        .w(self.git_history_sidebar_width)
                        .pr(CARD_GAP)
                        .flex()
                        .flex_col()
                        // lint: expect(module_cycle)
                        .child(self.render_sidebar_header(cx))
                        .child(
                            div()
                                .track_focus(&self.git_history_sidebar_focus)
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_hidden()
                                .bg(theme::theme().colors().panel_background)
                                .child(side_card),
                        )
                        .child(
                            div()
                                .id("git-history-sidebar-resize-handle")
                                .absolute()
                                .top_0()
                                .right_0()
                                .h_full()
                                .w(CARD_GAP)
                                .cursor_col_resize()
                                .on_click(cx.listener(|workspace, event: &gpui::ClickEvent, _, cx| {
                                    if event.click_count() == 2 {
                                        workspace.git_history_sidebar_width = GIT_HISTORY_SIDEBAR_WIDTH;
                                        cx.notify();
                                    }
                                }))
                                .on_drag(DraggedGitHistorySidebar, |_, _, _, cx| cx.new(|_| gpui::Empty)),
                        ),
                )
            })
            .child(div().id("git-history-panes").flex().flex_1().min_w_0().h_full().child(panes));
        match cx.try_global::<PaneSearchBarCallbacks>() {
            Some(callbacks) => (callbacks.wrap_div_with_search_actions)(content, pane),
            None => content,
        }
    }

    /// A zoomed history pane fills the area alone without the sidebar, as zooming does in Editor
    /// mode.
    pub(crate) fn git_history_side_card(&self, cx: &App) -> Option<gpui::AnyView> {
        if self.has_zoomed(WorkspaceMode::GitHistory, cx) {
            return None;
        }
        let item = self.active_git_history_pane.read(cx).active_item()?;
        item.side_card(cx)
    }

    /// Bound to `CycleLeftDock` in Git History mode; the side card owns the focus handle, so focus
    /// lands on the sidebar's first tab stop.
    pub(crate) fn toggle_git_history_sidebar_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let sidebar = &self.git_history_sidebar_focus;
        if sidebar.contains_focused(window, cx) {
            let pane = self.active_git_history_pane.read(cx);
            let tab = pane.active_item().map_or_else(|| pane.focus_handle(cx), |item| item.item_focus_handle(cx));
            window.focus(&tab, cx);
            return;
        }
        if self.git_history_side_card(cx).is_none() {
            return;
        }
        let previous = window.focused(cx);
        window.focus(sidebar, cx);
        window.focus_next(cx);
        let landed_inside = window.focused(cx).is_some_and(|handle| sidebar.contains(&handle, window));
        if !landed_inside && let Some(previous) = previous {
            window.focus(&previous, cx);
        }
    }

    /// The active history pane, where the graph and commit views open.
    pub const fn git_history_pane(&self) -> &Entity<Pane> {
        &self.active_git_history_pane
    }

    pub fn git_history_panes(&self) -> Vec<&Entity<Pane>> {
        self.git_history_center.panes()
    }

    pub(crate) fn new_git_history_pane(
        workspace: WeakEntity<Self>,
        project: Entity<Project>,
        pane_history_timestamp: Arc<AtomicUsize>,
        nav_history: NavHistory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Pane> {
        let pane = cx.new(|cx| {
            let mut pane =
                Pane::new(workspace, project, pane_history_timestamp, None, Box::new(gpui::NoAction), window, cx);
            pane.set_can_split(Some(Arc::new(|_, _, _, _| true)));
            pane.set_read_only_tabs(true);
            pane.set_nav_history(nav_history);
            pane
        });
        cx.subscribe_in(&pane, window, Self::handle_git_history_pane_event).detach();
        cx.emit(Event::PaneAdded(pane.clone()));
        pane
    }

    pub(crate) fn add_git_history_pane(&self, window: &mut Window, cx: &mut Context<Self>) -> Entity<Pane> {
        Self::new_git_history_pane(
            self.weak_handle(),
            self.project.clone(),
            Arc::clone(&self.pane_history_timestamp),
            self.nav_history.clone(),
            window,
            cx,
        )
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn split_git_history_pane(
        &mut self,
        pane: Entity<Pane>,
        direction: SplitDirection,
        mode: SplitMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The new pane would be hidden behind a zoomed one.
        self.zoom_git_history_pane(None, cx);
        match mode {
            SplitMode::EmptyPane => {
                self.split_git_history_pane_empty(&pane, direction, window, cx);
            }
            SplitMode::MovePane => {
                // A lone tab stays, with an empty pane on the other side (as in the editor).
                if pane.read(cx).items_len() < 2 {
                    let new_pane = self.add_git_history_pane(window, cx);
                    self.git_history_center.split(&pane, &new_pane, direction.opposite());
                    self.notify_mode(WorkspaceMode::GitHistory, cx);
                    return;
                }
                let Some(item) = pane.update(cx, |pane, cx| pane.take_active_item(window, cx)) else {
                    return;
                };
                let new_pane = self.add_git_history_pane(window, cx);
                new_pane.update(cx, |pane, cx| pane.add_item(item, true, true, None, window, cx));
                self.git_history_center.split(&pane, &new_pane, direction);
                self.set_active_git_history_pane(&new_pane, window, cx);
            }
        }
        self.notify_mode(WorkspaceMode::GitHistory, cx);
    }

    fn split_git_history_pane_empty(
        &mut self,
        pane: &Entity<Pane>,
        direction: SplitDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Pane> {
        let new_pane = self.add_git_history_pane(window, cx);
        self.git_history_center.split(pane, &new_pane, direction);
        self.set_active_git_history_pane(&new_pane, window, cx);
        window.focus(&new_pane.focus_handle(cx), cx);
        new_pane
    }

    /// Drops an emptied history pane, unless it is the last one.
    fn remove_git_history_pane(&mut self, pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        let removed = match self.git_history_center.remove(pane) {
            Ok(removed) => removed,
            Err(error) => {
                log::error!("{error:#}");
                false
            }
        };
        if !removed {
            return;
        }
        if self.active_git_history_pane == *pane {
            let next_pane = self.git_history_center.first_pane();
            self.set_active_git_history_pane(&next_pane, window, cx);
            if self.mode == WorkspaceMode::GitHistory {
                window.focus(&next_pane.focus_handle(cx), cx);
            }
        }
        self.notify_mode(WorkspaceMode::GitHistory, cx);
    }

    pub fn set_active_git_history_pane(&mut self, pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_git_history_pane == *pane {
            return;
        }
        self.active_git_history_pane = pane.clone();
        if self.mode == WorkspaceMode::GitHistory {
            self.status_bar.update(cx, |status_bar, cx| status_bar.set_active_pane(pane, window, cx));
        }
        self.notify_mode(WorkspaceMode::GitHistory, cx);
    }

    /// Makes `pane` the active history pane and shows it: another history
    /// pane's zoom would hide it, so that is cleared.
    pub fn reveal_git_history_pane(&mut self, pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        if !pane.read(cx).is_zoomed() && self.has_zoomed(WorkspaceMode::GitHistory, cx) {
            self.zoom_git_history_pane(None, cx);
        }
        self.set_active_git_history_pane(pane, window, cx);
    }

    /// Zooms `pane` (unzooming any other history pane), or unzooms all for `None`.
    pub(crate) fn zoom_git_history_pane(&self, pane: Option<&Entity<Pane>>, cx: &mut Context<Self>) {
        for history_pane in self.git_history_center.panes() {
            let zoomed = pane == Some(history_pane);
            if history_pane.read(cx).is_zoomed() != zoomed {
                history_pane.update(cx, |history_pane, cx| history_pane.set_zoomed(zoomed, cx));
            }
        }
        self.notify_mode(WorkspaceMode::GitHistory, cx);
    }

    fn handle_git_history_pane_event(
        &mut self,
        pane: &Entity<Pane>,
        event: &pane::Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            pane::Event::AddItem { item } => {
                item.added_to_pane(self, pane.clone(), window, cx);
                cx.emit(Event::GitHistoryItemAdded { item: item.boxed_clone() });
            }
            pane::Event::Split { direction, mode } => {
                self.split_git_history_pane(pane.clone(), *direction, *mode, window, cx);
            }
            pane::Event::Remove { .. } => self.remove_git_history_pane(pane, window, cx),
            pane::Event::ZoomIn => self.zoom_git_history_pane(Some(pane), cx),
            pane::Event::ZoomOut => self.zoom_git_history_pane(None, cx),
            pane::Event::Focus => {
                // lint: expect(module_cycle)
                self.content_pane_focused(pane, window, cx);
                self.set_active_git_history_pane(pane, window, cx);
                self.switch_mode(WorkspaceMode::GitHistory, cx);
            }
            pane::Event::RemovedItem { item } => {
                // lint: expect(module_cycle)
                self.forget_item_pane(item.item_id(), pane);
                self.notify_mode(WorkspaceMode::GitHistory, cx);
            }
            pane::Event::ChangeItemTitle | pane::Event::ActivateItem { .. } => {
                self.notify_mode(WorkspaceMode::GitHistory, cx);
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::clamp_git_history_sidebar_width;
    use crate::dock::SIDEBAR_MIN_WIDTH;

    #[test]
    fn clamp_git_history_sidebar_width_works() {
        assert_eq!(clamp_git_history_sidebar_width(px(400.), px(1000.)), px(400.));
        assert_eq!(clamp_git_history_sidebar_width(px(900.), px(1000.)), px(600.));
        assert_eq!(clamp_git_history_sidebar_width(px(100.), px(1000.)), SIDEBAR_MIN_WIDTH);
        assert_eq!(clamp_git_history_sidebar_width(px(300.), px(200.)), SIDEBAR_MIN_WIDTH);
    }
}
