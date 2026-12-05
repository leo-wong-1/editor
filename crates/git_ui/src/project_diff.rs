use std::any::Any;
use std::any::TypeId;
use std::sync::Arc;

use anyhow::Context as _;
use anyhow::Result;
use buffer_diff::DiffHunkSecondaryStatus;
use editor::DefaultDiffHunkRenderer;
use editor::Editor;
use editor::EditorEvent;
use editor::SplittableEditor;
use editor::actions::GoToHunk;
use editor::actions::GoToPreviousHunk;
use git as git_actions;
use git::Commit;
use git::StageAll;
use git::StageAndNext;
use git::ToggleStaged;
use git::UnstageAll;
use git::UnstageAndNext;
use gpui::Action;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::div;
use gpui::rems;
use language::Capability;
use project::Project;
use project::ProjectPath;
use project::git_store::Repository;
use project::git_store::diff_buffer_list;
use project::git_store::diff_buffer_list::DiffBase;
use ui::Button;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::Color;
use ui::Disableable as _;
use ui::Divider;
use ui::FixedWidth as _;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::Tooltip;
use ui::h_flex;
use ui::h_group_sm;
use workspace::ItemNavHistory;
use workspace::SerializableItem;
use workspace::ToolbarItemEvent;
use workspace::ToolbarItemLocation;
use workspace::ToolbarItemView;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::item::Item;
use workspace::item::ItemEvent;
use workspace::item::ItemHandle;
use workspace::item::SaveOptions;
use workspace::searchable::SearchableItemHandle;

use crate::diff_multibuffer::DiffMultibuffer;
use crate::file_list::GitStatusEntry;
use crate::git_panel::GitPanel;
use crate::git_panel::GitPanelAddon;

actions!(
    git,
    [
        /// Shows working changes relative to HEAD.
        pub(crate) Diff,
        /// Adds files to the git staging area.
        Add,
        /// Compare with a specific branch
        pub(crate) CompareWithBranch,
    ]
);

/// Shows the diff between the working directory and your default
/// branch (typically main or master).
#[derive(PartialEq, Eq, Clone, Default)]
pub(crate) struct DiffBranch;
gpui::action!(git, DiffBranch);

pub(crate) struct ProjectDiff {
    workspace: WeakEntity<Workspace>,
    diff: Entity<DiffMultibuffer>,
    _diff_event_subscription: Subscription,
    _diff_observation: Subscription,
}

impl ProjectDiff {
    pub(crate) fn register(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
        workspace_actions.register_action(Self::deploy);
        workspace_actions.register_action(|workspace, _: &git_actions::ViewUncommittedChanges, window, cx| {
            Self::deploy_at(workspace, None, window, cx);
        });
        workspace_actions.register_action(|workspace, _: &Add, window, cx| {
            Self::deploy_at(workspace, None, window, cx);
        });
        workspace::register_serializable_item::<ProjectDiff>(cx);
    }

    fn deploy(workspace: &mut Workspace, _: &Diff, window: &mut Window, cx: &mut Context<Workspace>) {
        Self::deploy_at(workspace, None, window, cx);
    }

    pub(crate) fn deploy_at(
        workspace: &mut Workspace,
        entry: Option<GitStatusEntry>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let intended_repo = workspace.project().read(cx).active_repository(cx);

        let existing = workspace.items_of_type::<Self>(cx).next();
        let project_diff = if let Some(existing) = existing {
            existing.update(cx, |project_diff, cx| {
                project_diff.move_to_beginning(window, cx);
            });

            workspace.activate_item(&existing, true, true, window, cx);
            existing
        } else {
            let workspace_handle = cx.entity();
            let project_diff = cx.new(|cx| Self::new(workspace.project().clone(), workspace_handle, window, cx));
            workspace.add_item_to_active_pane(Box::new(project_diff.clone()), None, true, window, cx);
            project_diff
        };

        if let Some(intended) = &intended_repo {
            let needs_switch =
                project_diff.read(cx).repo(cx).is_none_or(|current| current.read(cx).id != intended.read(cx).id);
            if needs_switch {
                project_diff.update(cx, |project_diff, cx| {
                    project_diff.set_repo(Some(intended.clone()), cx);
                });
            }
        }

        if let Some(entry) = entry {
            project_diff.update(cx, |project_diff, cx| {
                project_diff.move_to_entry(&entry, window, cx);
            });
        }
    }

    pub(crate) fn autoscroll(&self, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.autoscroll(cx));
    }

    fn new(
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let git_store = project.read(cx).git_store().clone();
        let branch_diff = cx.new(|cx| diff_buffer_list::DiffBufferList::new(DiffBase::Head, git_store, None, cx));
        Self::new_impl(branch_diff, project, workspace, window, cx)
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn new_impl(
        branch_diff: Entity<diff_buffer_list::DiffBufferList>,
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let workspace_handle = workspace.downgrade();
        let diff = cx.new(|cx| {
            DiffMultibuffer::new(
                branch_diff,
                Capability::ReadWrite,
                "No uncommitted changes",
                move |editor, cx| {
                    editor.set_diff_hunk_renderer(Some(Arc::new(DefaultDiffHunkRenderer)), cx);
                    editor.rhs_editor().update(cx, |rhs_editor, _cx| {
                        rhs_editor.set_read_only(false);
                        rhs_editor.register_addon(GitPanelAddon { workspace: workspace_handle });
                    });
                },
                project.clone(),
                workspace.clone(),
                window,
                cx,
            )
        });
        Self::from_diff(diff, workspace, cx)
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn from_diff(diff: Entity<DiffMultibuffer>, workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let diff_event_subscription = cx.subscribe(&diff, |_, _, event: &EditorEvent, cx| {
            if event == &(EditorEvent::SelectionsChanged { local: true }) {
                cx.emit(event.clone());
            }
        });
        let diff_observation = cx.observe(&diff, |_, _, cx| cx.notify());

        Self {
            workspace: workspace.downgrade(),
            diff,
            _diff_event_subscription: diff_event_subscription,
            _diff_observation: diff_observation,
        }
    }

    fn repo(&self, cx: &App) -> Option<Entity<Repository>> {
        self.diff.read(cx).repo(cx)
    }

    fn set_repo(&self, repo: Option<Entity<Repository>>, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.set_repo(repo, cx));
    }

    pub(crate) fn move_to_entry(&self, entry: &GitStatusEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.move_to_entry(entry, window, cx));
    }

    fn move_to_beginning(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.move_to_beginning(window, cx));
    }

    fn button_states(&self, cx: &App) -> ButtonStates {
        let diff = self.diff.read(cx);
        let editor = diff.editor().read(cx).rhs_editor().clone();
        let editor = editor.read(cx);
        let snapshot = diff.multibuffer().read(cx).snapshot(cx);
        let prev_next = snapshot.diff_hunks().next().is_some();
        let (selection, ranges) = diff.selected_ranges(cx);
        let mut has_staged_hunks = false;
        let mut has_unstaged_hunks = false;
        for hunk in editor.diff_hunks_in_ranges(&ranges, &snapshot) {
            match hunk.status.secondary {
                DiffHunkSecondaryStatus::HasSecondaryHunk | DiffHunkSecondaryStatus::SecondaryHunkAdditionPending => {
                    has_unstaged_hunks = true;
                }
                DiffHunkSecondaryStatus::OverlapsWithSecondaryHunk => {
                    has_staged_hunks = true;
                    has_unstaged_hunks = true;
                }
                DiffHunkSecondaryStatus::NoSecondaryHunk | DiffHunkSecondaryStatus::SecondaryHunkRemovalPending => {
                    has_staged_hunks = true;
                }
            }
        }
        let mut stage_all = false;
        let mut unstage_all = false;
        self.workspace
            .read_with(cx, |workspace, cx| {
                if let Some(git_panel) = workspace.panel::<GitPanel>(cx) {
                    let git_panel = git_panel.read(cx);
                    stage_all = git_panel.can_stage_all();
                    unstage_all = git_panel.can_unstage_all();
                }
            })
            .ok();

        ButtonStates {
            stage: has_unstaged_hunks,
            unstage: has_staged_hunks,
            prev_next,
            selection,
            stage_all,
            unstage_all,
        }
    }
}

struct ButtonStates {
    stage: bool,
    unstage: bool,
    prev_next: bool,
    selection: bool,
    stage_all: bool,
    unstage_all: bool,
}

impl EventEmitter<EditorEvent> for ProjectDiff {}

impl Focusable for ProjectDiff {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.diff.read(cx).focus_handle(cx)
    }
}

impl Item for ProjectDiff {
    type Event = EditorEvent;

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(icons::GIT_BRANCH).color(Color::Muted))
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f);
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.deactivated(window, cx));
    }

    fn navigate(&mut self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.diff.update(cx, |diff, cx| diff.navigate(data, window, cx))
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        Some(self.tab_content_text(0, cx))
    }

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "Uncommitted Changes".into()
    }

    fn as_searchable(&self, _: &Entity<Self>, cx: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.diff.read(cx).editor().clone()))
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem)) {
        self.diff.read(cx).for_each_project_item(cx, f);
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.diff.read(cx).active_project_path(cx)
    }

    fn set_nav_history(&mut self, nav_history: ItemNavHistory, _: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.set_nav_history(nav_history, cx));
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.diff.read(cx).is_dirty(cx)
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.diff.read(cx).has_conflict(cx)
    }

    fn can_save(&self, _: &App) -> bool {
        true
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.diff.update(cx, |diff, cx| diff.save(options, project, window, cx))
    }

    fn save_as(
        &mut self,
        _: Entity<Project>,
        _: ProjectPath,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) -> Task<Result<()>> {
        unreachable!()
    }

    fn reload(&mut self, project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.diff.update(cx, |diff, cx| diff.reload(project, window, cx))
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.diff.read(cx).editor().read(cx).rhs_editor().clone().into())
        } else if type_id == TypeId::of::<SplittableEditor>() {
            Some(self.diff.read(cx).editor().clone().into())
        } else if type_id == TypeId::of::<diff_buffer_list::DiffBufferList>() {
            Some(self.diff.read(cx).branch_diff().clone().into())
        } else {
            None
        }
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| diff.added_to_workspace(workspace, window, cx));
    }
}

impl Render for ProjectDiff {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.diff.clone())
    }
}

impl SerializableItem for ProjectDiff {
    fn serialized_item_kind() -> &'static str {
        "ProjectDiff"
    }

    fn deserialize(
        project: Entity<Project>,
        workspace: WeakEntity<Workspace>,
        _state: serde_json::Value,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>>> {
        window.spawn(cx, async move |cx| {
            cx.update(|window, cx| {
                let git_store = project.read(cx).git_store().clone();
                let branch_diff =
                    cx.new(|cx| diff_buffer_list::DiffBufferList::new(DiffBase::Head, git_store, None, cx));
                let workspace = workspace.upgrade().context("workspace gone")?;
                anyhow::Ok(cx.new(|cx| ProjectDiff::new_impl(branch_diff, project, workspace, window, cx)))
            })?
        })
    }

    fn serialize(&self, _: &Workspace, _: &App) -> Option<serde_json::Value> {
        Some(serde_json::Value::Null)
    }

    fn should_serialize(&self, _: &Self::Event) -> bool {
        false
    }
}

pub struct ProjectDiffToolbar {
    project_diff: Option<WeakEntity<ProjectDiff>>,
    workspace: WeakEntity<Workspace>,
}

impl ProjectDiffToolbar {
    pub fn new(workspace: &Workspace, _: &mut Context<Self>) -> Self {
        Self { project_diff: None, workspace: workspace.weak_handle() }
    }

    fn project_diff(&self, _: &App) -> Option<Entity<ProjectDiff>> {
        self.project_diff.as_ref()?.upgrade()
    }

    fn dispatch_action(&self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project_diff) = self.project_diff(cx) {
            project_diff.focus_handle(cx).focus(window, cx);
        }
        let action = action.boxed_clone();
        cx.defer(move |cx| {
            cx.dispatch_action(action.as_ref());
        });
    }

    fn stage_all(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| {
                if let Some(panel) = workspace.panel::<GitPanel>(cx) {
                    panel.update(cx, |panel, cx| {
                        panel.stage_all(&StageAll, window, cx);
                    });
                }
            })
            .ok();
    }

    fn unstage_all(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |workspace, cx| {
                let Some(panel) = workspace.panel::<GitPanel>(cx) else {
                    return;
                };
                panel.update(cx, |panel, cx| {
                    panel.unstage_all(&UnstageAll, window, cx);
                });
            })
            .ok();
    }
}

impl EventEmitter<ToolbarItemEvent> for ProjectDiffToolbar {}

impl ToolbarItemView for ProjectDiffToolbar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.project_diff =
            active_pane_item.and_then(|item| item.act_as::<ProjectDiff>(cx)).map(|entity| entity.downgrade());
        if self.project_diff.is_some() { ToolbarItemLocation::PrimaryRight } else { ToolbarItemLocation::Hidden }
    }
}

impl Render for ProjectDiffToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(project_diff) = self.project_diff(cx) else {
            return div();
        };
        let focus_handle = project_diff.focus_handle(cx);
        let button_states = project_diff.read(cx).button_states(cx);

        let stage_all_button_width = rems(5.);

        h_flex()
            .my_neg_1()
            .py_1()
            .gap_1p5()
            .flex_wrap()
            .justify_between()
            // n.b. the only reason these arrows are here is because we don't
            // support "undo" for staging so we need a way to go back.
            .child(
                h_group_sm()
                    .child(
                        IconButton::new("up", icons::ARROW_UP)
                            .icon_size(IconSize::Small)
                            .disabled(!button_states.prev_next)
                            .tooltip(Tooltip::for_action_title_in(
                                "Go to Previous Hunk",
                                &GoToPreviousHunk,
                                &focus_handle,
                            ))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.dispatch_action(&GoToPreviousHunk, window, cx)),
                            ),
                    )
                    .child(
                        IconButton::new("down", icons::ARROW_DOWN)
                            .icon_size(IconSize::Small)
                            .disabled(!button_states.prev_next)
                            .tooltip(Tooltip::for_action_title_in("Go to Next Hunk", &GoToHunk, &focus_handle))
                            .on_click(cx.listener(|this, _, window, cx| this.dispatch_action(&GoToHunk, window, cx))),
                    ),
            )
            .child(Divider::vertical())
            .child(
                h_group_sm()
                    .when(button_states.selection, |this| {
                        this.child(
                            Button::new("stage", "Toggle Staged")
                                .tooltip(Tooltip::for_action_title_in("Toggle Staged", &ToggleStaged, &focus_handle))
                                .disabled(!button_states.stage && !button_states.unstage)
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.dispatch_action(&ToggleStaged, window, cx)),
                                ),
                        )
                    })
                    .when(!button_states.selection, |this| {
                        this.child(
                            Button::new("stage", "Stage")
                                .disabled(!button_states.stage)
                                .tooltip(Tooltip::for_action_title_in(
                                    "Stage and Go to Next Hunk",
                                    &StageAndNext,
                                    &focus_handle,
                                ))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.dispatch_action(&StageAndNext, window, cx)),
                                ),
                        )
                        .child(
                            Button::new("unstage", "Unstage")
                                .disabled(!button_states.unstage)
                                .tooltip(Tooltip::for_action_title_in(
                                    "Unstage and Go to Next Hunk",
                                    &UnstageAndNext,
                                    &focus_handle,
                                ))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.dispatch_action(&UnstageAndNext, window, cx);
                                })),
                        )
                    }),
            )
            .child(Divider::vertical())
            .when(button_states.unstage_all && !button_states.stage_all, |this| {
                this.child(
                    Button::new("unstage-all", "Unstage All")
                        .width(stage_all_button_width)
                        .tooltip(Tooltip::for_action_title_in("Unstage All Changes", &UnstageAll, &focus_handle))
                        .on_click(cx.listener(|this, _, window, cx| this.unstage_all(window, cx))),
                )
            })
            .when(!button_states.unstage_all || button_states.stage_all, |this| {
                this.child(
                    Button::new("stage-all", "Stage All")
                        .width(stage_all_button_width)
                        .disabled(!button_states.stage_all)
                        .tooltip(Tooltip::for_action_title_in("Stage All Changes", &StageAll, &focus_handle))
                        .on_click(cx.listener(|this, _, window, cx| this.stage_all(window, cx))),
                )
            })
            .child(Divider::vertical())
            .child(
                Button::new("commit", "Commit")
                    .tooltip(Tooltip::for_action_title_in("Commit", &Commit, &focus_handle))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dispatch_action(&Commit, window, cx);
                    })),
            )
    }
}
