//! No title bar row: the window header sits above the sidebar when shown, else at the start of
//! the top-left tab bar; over a narrower sidebar it overhangs and the tab bar starts after it.

use gpui::AnyElement;
use gpui::App;
use gpui::Context;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Render;
use gpui::Styled as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use gpui::px;
use icons::SvgIcon;
use project::Project;
use project::git_store::GitStoreEvent;
use ui::ButtonCommon as _;
use ui::ButtonStyle;
use ui::Clickable as _;
use ui::Color;
use ui::Disableable as _;
use ui::DynamicSpacing;
use ui::Indicator;
use ui::SelectableButton as _;
use ui::Tab;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::h_flex;
use ui::utils::CARD_GAP;
use ui::utils::TRAFFIC_LIGHT_PADDING;
use ui::utils::window_drag_area;

use crate::GoBack;
use crate::GoForward;
use crate::Pane;
use crate::Workspace;
use crate::WorkspaceMode;
use crate::dock::Dock;
use crate::mode::Editor;
use crate::mode::GitHistory;
use crate::mode::Terminal;
use crate::pane::top_row_icon_button;

/// `CARD_GAP`, the folder tab bar's 10px inset, then the start slot's 6px padding.
const TAB_BAR_START_OFFSET: Pixels = px(24.);

/// Width of the empty room left for the traffic lights by an element that
/// starts `offset` from the window's left edge. Fullscreen windows hide them.
fn traffic_light_room(offset: Pixels, fullscreen: bool) -> Pixels {
    if fullscreen { px(0.) } else { (px(TRAFFIC_LIGHT_PADDING) - offset).max(px(0.)) }
}

/// The folder tab bar's inset before its first tab or start content.
const TAB_BAR_FOLDER_INSET: Pixels = px(10.);

/// Room kept before the tabs beside a sidebar so they start where they would with it hidden:
/// right after the overhanging header and the start slot's padding.
fn sidebar_header_overhang(header_width: Pixels, sidebar_width: Pixels, start_padding: Pixels) -> Pixels {
    (header_width + start_padding - TAB_BAR_FOLDER_INSET - sidebar_width).max(px(0.))
}

/// Redraws only when what it shows changes, since redrawing it in a tab bar redraws the pane.
pub(crate) struct WindowHeader {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    shown: WindowHeaderState,
    /// Width last drawn above a sidebar.
    sidebar_width: Pixels,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct WindowHeaderState {
    in_tab_bar: bool,
    can_go_back: bool,
    can_go_forward: bool,
    mode: WorkspaceMode,
    has_repository: bool,
    has_terminal_mode: bool,
    terminal_running: bool,
}

impl WindowHeaderState {
    fn of(workspace: &Workspace, project: &Entity<Project>, cx: &App) -> WindowHeaderState {
        WindowHeaderState {
            in_tab_bar: workspace.window_header_in_tab_bar(cx),
            can_go_back: workspace.can_go_back(),
            can_go_forward: workspace.can_go_forward(),
            mode: workspace.mode(),
            has_repository: project.read(cx).active_repository(cx).is_some(),
            has_terminal_mode: workspace.supports_terminal_mode(cx),
            terminal_running: workspace.terminal_has_running_process,
        }
    }
}

impl WindowHeader {
    /// Made while the workspace is being built, so it takes the left dock and
    /// project rather than reading them from the workspace.
    pub(crate) fn new(
        workspace: &Entity<Workspace>,
        left_dock: &Entity<Dock>,
        project: &Entity<Project>,
        cx: &mut Context<WindowHeader>,
    ) -> WindowHeader {
        let git_store = project.read(cx).git_store().clone();
        cx.observe(workspace, |header: &mut WindowHeader, _, cx| header.refresh(cx)).detach();
        cx.observe(left_dock, |header: &mut WindowHeader, _, cx| header.refresh(cx)).detach();
        cx.subscribe(&git_store, |header: &mut WindowHeader, _, event: &GitStoreEvent, cx| {
            if matches!(event, GitStoreEvent::ActiveRepositoryChanged(_)) {
                header.refresh(cx);
            }
        })
        .detach();
        WindowHeader {
            workspace: workspace.downgrade(),
            project: project.clone(),
            shown: WindowHeaderState::default(),
            sidebar_width: px(0.),
        }
    }

    fn refresh(&self, cx: &mut Context<WindowHeader>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        if WindowHeaderState::of(workspace.read(cx), &self.project, cx) != self.shown {
            cx.notify();
        }
    }

    /// Records the header's width above a sidebar, redrawing the workspace when
    /// it changes so the top-left tab bar keeps room for any overhang.
    fn measure_sidebar_width(&self, cx: &Context<WindowHeader>) -> impl IntoElement {
        let header = cx.entity().downgrade();
        canvas(
            move |bounds, _, cx| {
                header
                    .update(cx, |header, cx| {
                        if header.sidebar_width != bounds.size.width {
                            header.sidebar_width = bounds.size.width;
                            header.workspace.update(cx, |_, cx| cx.notify()).ok();
                        }
                    })
                    .ok();
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_full()
    }
}

impl Render for WindowHeader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<WindowHeader>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div().into_any_element();
        };
        let workspace = workspace.read(cx);
        self.shown = WindowHeaderState::of(workspace, &self.project, cx);
        let fullscreen = window.is_fullscreen();
        let offset = if self.shown.in_tab_bar { TAB_BAR_START_OFFSET } else { CARD_GAP };

        h_flex()
            .h_full()
            .gap_1()
            .when(!self.shown.in_tab_bar, |this| this.child(self.measure_sidebar_width(cx)))
            .child(window_drag_area(div().id("traffic-lights").h_full()).w(traffic_light_room(offset, fullscreen)))
            .children(workspace.render_titlebar_region())
            .child(
                h_flex()
                    .ml_1()
                    .gap_2()
                    // Clicks on the controls must not move the window.
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .map(|this| {
                        let modes = switchable_modes(self.shown.has_repository, self.shown.has_terminal_mode);
                        this.when(modes.len() > 1, |this| this.child(render_mode_switch(self.shown, &modes)))
                    })
                    .child(render_nav_buttons(&self.workspace, self.shown)),
            )
            .into_any_element()
    }
}

/// Go Back / Go Forward over the workspace's one history, which spans every
/// pane in both modes.
fn render_nav_buttons(workspace: &WeakEntity<Workspace>, state: WindowHeaderState) -> impl IntoElement {
    let back_workspace = workspace.clone();
    let go_back = top_row_icon_button("go-back", icons::ARROW_LEFT)
        .disabled(!state.can_go_back)
        .tooltip(|_window, cx| Tooltip::for_action("Go Back", &GoBack, cx))
        .on_click(move |_, window, cx| {
            let result = back_workspace.update(cx, |workspace, cx| {
                let task = workspace.go_back(window, cx);
                cx.spawn(async move |_, _| {
                    if let Err(error) = task.await {
                        log::error!("{error:#}");
                    }
                })
                .detach();
            });
            if let Err(error) = result {
                log::error!("{error:#}");
            }
        });

    let forward_workspace = workspace.clone();
    let go_forward = top_row_icon_button("go-forward", icons::ARROW_RIGHT)
        .disabled(!state.can_go_forward)
        .tooltip(|_window, cx| Tooltip::for_action("Go Forward", &GoForward, cx))
        .on_click(move |_, window, cx| {
            let result = forward_workspace.update(cx, |workspace, cx| {
                let task = workspace.go_forward(window, cx);
                cx.spawn(async move |_, _| {
                    if let Err(error) = task.await {
                        log::error!("{error:#}");
                    }
                })
                .detach();
            });
            if let Err(error) = result {
                log::error!("{error:#}");
            }
        });

    h_flex().gap_1().child(go_back).child(go_forward)
}

/// Whether `mode`'s top-row tab bars are part of the window's top row. Terminal
/// mode has a header row above its panes instead, which moves the window.
const fn tab_bars_are_titlebar(mode: WorkspaceMode) -> bool {
    !matches!(mode, WorkspaceMode::Terminal)
}

/// Inset of the mode switch's buttons within its track.
const MODE_SWITCH_PADDING: Pixels = px(2.);

/// Shorter than a top-row button by the track's inset, so the track matches the row's controls.
const MODE_SWITCH_BUTTON_HEIGHT: Pixels = px(22.);

/// The modes the switch offers, in key order (`cmd-1`, `cmd-2`, `cmd-3`):
/// Git History needs a repository, Terminal a project that runs terminals.
fn switchable_modes(has_repository: bool, has_terminal_mode: bool) -> Vec<WorkspaceMode> {
    [
        (WorkspaceMode::Editor, true),
        (WorkspaceMode::GitHistory, has_repository),
        (WorkspaceMode::Terminal, has_terminal_mode),
    ]
    .into_iter()
    .filter_map(|(mode, available)| available.then_some(mode))
    .collect()
}

/// The dot on `mode`'s button: red on Terminal while one of its terminals runs
/// a process, in every mode, so a job left running there stays in sight.
fn mode_indicator(mode: WorkspaceMode, terminal_running: bool) -> Option<Color> {
    (mode == WorkspaceMode::Terminal && terminal_running).then_some(Color::Error)
}

/// Top-row icon buttons on a faint track so the modes read as one control; the shown mode is
/// filled with an accent icon.
fn render_mode_switch(state: WindowHeaderState, modes: &[WorkspaceMode]) -> impl IntoElement {
    let segment = |mode: WorkspaceMode| {
        let (id, icon, label, action): (&'static str, SvgIcon, &'static str, Box<dyn gpui::Action>) = match mode {
            WorkspaceMode::Editor => ("workspace-mode-editor", icons::CODE, "Editor", Box::new(Editor)),
            WorkspaceMode::GitHistory => {
                ("workspace-mode-git-history", icons::GIT_GRAPH, "Git History", Box::new(GitHistory))
            }
            WorkspaceMode::Terminal => ("workspace-mode-terminal", icons::TERMINAL_ALT, "Terminal", Box::new(Terminal)),
        };
        let shown = mode == state.mode;
        let tooltip_action = action.boxed_clone();
        top_row_icon_button(id, icon)
            .height(MODE_SWITCH_BUTTON_HEIGHT.into())
            .icon_color(Color::Muted)
            .toggle_state(shown)
            .selected_style(ButtonStyle::Filled)
            .when_some(mode_indicator(mode, state.terminal_running), |this, color| {
                this.indicator(Indicator::dot().color(color))
            })
            .tooltip(move |_window, cx| Tooltip::for_action(label, tooltip_action.as_ref(), cx))
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
    };

    h_flex()
        .p(MODE_SWITCH_PADDING)
        .gap(MODE_SWITCH_PADDING)
        .rounded_lg()
        .bg(theme::theme().colors().element_background.opacity(0.4))
        .children(modes.iter().map(|mode| segment(*mode)))
}

impl Workspace {
    /// Never in Terminal mode: its pill tabs sit inside the cards, so it has its own header row.
    pub(crate) fn window_header_in_tab_bar(&self, cx: &App) -> bool {
        match self.mode {
            WorkspaceMode::Editor => {
                self.has_zoomed(WorkspaceMode::Editor, cx) || self.left_dock.read(cx).visible_panel().is_none()
            }
            WorkspaceMode::GitHistory => self.git_history_side_card(cx).is_none(),
            WorkspaceMode::Terminal => false,
        }
    }

    /// Moves the window and is as high as a top-row tab bar with its gap, so sidebar content
    /// lines up with the cards.
    pub(crate) fn render_sidebar_header(&self, cx: &App) -> impl IntoElement {
        window_drag_area(div().id("sidebar-header")).flex_none().w_full().h(CARD_GAP + Tab::container_height(cx))
    }

    /// Drawn over the mode's content rather than inside the sidebar, so a narrow sidebar doesn't
    /// clip it and the adjacent tab bar doesn't cover it.
    pub(crate) fn render_sidebar_header_overlay(&self, cx: &App) -> gpui::Div {
        div()
            .absolute()
            .top_0()
            .left(CARD_GAP)
            .h(CARD_GAP + Tab::container_height(cx))
            .pt(CARD_GAP)
            .flex()
            .items_center()
            .child(self.window_header.clone())
    }

    /// Width of the sidebar holding the window header in `mode`, up to the
    /// panes, or `None` when the header is in a tab bar.
    fn header_sidebar_width(&self, mode: WorkspaceMode, window: &Window, cx: &App) -> Option<Pixels> {
        if self.window_header_in_tab_bar(cx) {
            return None;
        }
        match mode {
            WorkspaceMode::Editor => {
                let dock = self.left_dock.read(cx);
                let size = dock.stored_active_panel_size(window, cx)?;
                let min_size = dock.visible_panel()?.min_size(window, cx).unwrap_or(px(0.));
                Some(size.max(min_size))
            }
            WorkspaceMode::GitHistory => Some(self.git_history_sidebar_width),
            WorkspaceMode::Terminal => None,
        }
    }

    /// A toolbar region so FocusNextPart reaches its controls: Tab steps through them, arrows move
    /// between them once inside.
    fn render_titlebar_region(&self) -> Option<AnyElement> {
        let item = self.titlebar_item.clone()?;
        let workspace = self.weak_self.clone();
        Some(
            div()
                .id("titlebar-region")
                .track_focus(&self.titlebar_focus_handle)
                .tab_group()
                .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.modifiers.modified() {
                        return;
                    }
                    let forward = match event.keystroke.key.as_str() {
                        "right" => true,
                        "left" => false,
                        _ => return,
                    };
                    if let Err(error) =
                        workspace.update(cx, |workspace, cx| workspace.move_titlebar_item_focus(forward, window, cx))
                    {
                        log::error!("{error:#}");
                    }
                    cx.stop_propagation();
                })
                // Clicks on the project controls must not move the window.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(item)
                .into_any_element(),
        )
    }

    /// Holds the [`WindowHeader`] when no sidebar does; `None` while a zoomed dock covers the panes.
    fn tab_bar_header_pane(&self, mode: WorkspaceMode, cx: &App) -> Option<Entity<Pane>> {
        match mode {
            WorkspaceMode::Editor => {
                if self.zoomed_position.is_some() {
                    return None;
                }
                let zoomed_pane = self.zoomed_pane(mode, cx);
                let maximized_pane = self.maximized_pane.as_ref().and_then(WeakEntity::upgrade);
                Some(zoomed_pane.or(maximized_pane).unwrap_or_else(|| self.center.first_pane()))
            }
            WorkspaceMode::GitHistory => {
                Some(self.zoomed_pane(mode, cx).unwrap_or_else(|| self.git_history_center.first_pane()))
            }
            WorkspaceMode::Terminal => {
                Some(self.zoomed_pane(mode, cx).unwrap_or_else(|| self.terminal_center.first_pane()))
            }
        }
    }

    /// Top-row tab bars' empty space moves the window; panes redraw only when this changes for
    /// them, and the pane after the sidebar keeps room for an overhanging header.
    pub(crate) fn assign_tab_bar_chrome(&self, mode: WorkspaceMode, window: &Window, cx: &mut Context<Self>) {
        let group = match mode {
            WorkspaceMode::Editor => &self.center,
            WorkspaceMode::GitHistory => &self.git_history_center,
            WorkspaceMode::Terminal => &self.terminal_center,
        };
        let header_pane = self.window_header_in_tab_bar(cx).then(|| self.tab_bar_header_pane(mode, cx)).flatten();
        let header_width = self.window_header.read(cx).sidebar_width;
        let overhang = self
            .header_sidebar_width(mode, window, cx)
            .map(|sidebar_width| sidebar_header_overhang(header_width, sidebar_width, DynamicSpacing::Base06.px(cx)))
            .filter(|overhang| *overhang > px(0.))
            .and_then(|overhang| Some((self.tab_bar_header_pane(mode, cx)?, overhang)));
        let top_row: Vec<Entity<Pane>> =
            if tab_bars_are_titlebar(mode) { group.top_row_panes().into_iter().cloned().collect() } else { Vec::new() };
        let panes: Vec<Entity<Pane>> = group.panes().into_iter().cloned().collect();
        for pane in panes {
            let has_header = header_pane.as_ref() == Some(&pane);
            let header = has_header.then(|| self.window_header.clone().into());
            let is_titlebar = has_header || top_row.contains(&pane);
            let header_room = match &overhang {
                Some((overhang_pane, overhang)) if *overhang_pane == pane => *overhang,
                _ => px(0.),
            };
            pane.update(cx, |pane, cx| pane.set_tab_bar_chrome(header, is_titlebar, header_room, cx));
        }
    }

    /// The header row above a zoomed dock, which covers the pane that would
    /// hold the [`WindowHeader`]. Starts where a tab bar's start content would.
    pub(crate) fn render_zoomed_dock_header(&self, cx: &App) -> impl IntoElement {
        h_flex()
            .flex_none()
            .w_full()
            .h(CARD_GAP + Tab::container_height(cx))
            .pt(CARD_GAP)
            .pl(TAB_BAR_START_OFFSET - CARD_GAP)
            .child(self.window_header.clone())
    }
}

#[cfg(test)]
mod tests {
    use gpui::px;
    use ui::utils::TRAFFIC_LIGHT_PADDING;

    use super::MODE_SWITCH_BUTTON_HEIGHT;
    use super::MODE_SWITCH_PADDING;
    use super::TAB_BAR_START_OFFSET;
    use super::mode_indicator;
    use super::sidebar_header_overhang;
    use super::switchable_modes;
    use super::tab_bars_are_titlebar;
    use super::traffic_light_room;

    #[test]
    fn tab_bars_are_titlebar_works() {
        use crate::WorkspaceMode;
        assert!(tab_bars_are_titlebar(WorkspaceMode::Editor));
        assert!(tab_bars_are_titlebar(WorkspaceMode::GitHistory));
        assert!(!tab_bars_are_titlebar(WorkspaceMode::Terminal));
    }

    #[test]
    fn mode_indicator_works() {
        use ui::Color;

        use crate::WorkspaceMode;
        assert_eq!(mode_indicator(WorkspaceMode::Terminal, true), Some(Color::Error));
        assert_eq!(mode_indicator(WorkspaceMode::Terminal, false), None);
        assert_eq!(mode_indicator(WorkspaceMode::Editor, true), None);
        assert_eq!(mode_indicator(WorkspaceMode::GitHistory, true), None);
    }

    #[test]
    fn switchable_modes_works() {
        use crate::WorkspaceMode;
        assert_eq!(switchable_modes(false, false), [WorkspaceMode::Editor]);
        assert_eq!(switchable_modes(true, false), [WorkspaceMode::Editor, WorkspaceMode::GitHistory]);
        assert_eq!(switchable_modes(false, true), [WorkspaceMode::Editor, WorkspaceMode::Terminal]);
        assert_eq!(
            switchable_modes(true, true),
            [WorkspaceMode::Editor, WorkspaceMode::GitHistory, WorkspaceMode::Terminal]
        );
    }

    #[test]
    fn top_row_controls_share_one_height() {
        use crate::pane::TOP_ROW_BUTTON_SIZE;
        // The switch's track and pill tabs are as high as a top-row button,
        // leaving at least 4px clear above and below in the 36px top row.
        assert_eq!(MODE_SWITCH_BUTTON_HEIGHT + MODE_SWITCH_PADDING * 2., TOP_ROW_BUTTON_SIZE);
        assert_eq!(ui::Tab::pill_height(), TOP_ROW_BUTTON_SIZE);
        assert!((px(36.) - TOP_ROW_BUTTON_SIZE) / 2. >= px(4.));
    }

    #[test]
    fn traffic_light_room_works() {
        assert_eq!(traffic_light_room(px(0.), false), px(TRAFFIC_LIGHT_PADDING));
        assert_eq!(traffic_light_room(TAB_BAR_START_OFFSET, false), px(TRAFFIC_LIGHT_PADDING) - TAB_BAR_START_OFFSET);
        assert_eq!(traffic_light_room(px(500.), false), px(0.));
        assert_eq!(traffic_light_room(TAB_BAR_START_OFFSET, true), px(0.));
    }

    #[test]
    fn sidebar_header_overhang_works() {
        // A sidebar wide enough that its tabs already clear the header leaves no room.
        assert_eq!(sidebar_header_overhang(px(300.), px(400.), px(6.)), px(0.));
        assert_eq!(sidebar_header_overhang(px(300.), px(296.), px(6.)), px(0.));
        // Narrower, the room puts the first tab right after the header and the start padding.
        assert_eq!(sidebar_header_overhang(px(300.), px(200.), px(6.)), px(96.));
        assert_eq!(sidebar_header_overhang(px(300.), px(0.), px(6.)), px(296.));
        assert_eq!(sidebar_header_overhang(px(300.), px(200.), px(8.)), px(98.));
    }
}
