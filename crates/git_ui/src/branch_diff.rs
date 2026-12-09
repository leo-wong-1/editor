use std::any::Any;
use std::any::TypeId;
use std::sync::Arc;

use editor::Addon;
use editor::Editor;
use editor::EditorEvent;
use editor::HiddenDiffHunkRenderer;
use editor::SplittableEditor;
use exception::Exception;
use exception::exception;
use git::repository::Branch;
use git::status::FileStatus;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use language::Capability;
use project::Project;
use project::ProjectPath;
use project::git_store::Repository;
use project::git_store::diff_buffer_list;
use project::git_store::diff_buffer_list::DiffBase;
use text::BufferId;
use ui::Button;
use ui::Color;
use ui::Icon;
use ui::IconSize;
use ui::PopoverMenu;
use ui::Tooltip;
use ui::h_flex;
use workspace::ItemHandle;
use workspace::ItemNavHistory;
use workspace::SerializableItem;
use workspace::ToolbarItemEvent;
use workspace::ToolbarItemLocation;
use workspace::ToolbarItemView;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::item::Item;
use workspace::item::ItemEvent;
use workspace::item::SaveOptions;
use workspace::notifications::NotifyTaskExt as _;
use workspace::searchable::SearchableItemHandle;

use crate::branch_picker;
use crate::diff_multibuffer::DiffMultibuffer;
use crate::project_diff::CompareWithBranch;
use crate::project_diff::DiffBranch;
use crate::project_diff::ProjectDiff;

/// The merge base changes in place via the toolbar's branch picker, reloading without
/// reconfiguring the editor, since the merge styling is the same for every base ref.
pub(crate) struct BranchDiff {
    diff: Entity<DiffMultibuffer>,
    workspace: WeakEntity<Workspace>,
}

struct BranchDiffAddon {
    branch_diff: Entity<diff_buffer_list::DiffBufferList>,
}

impl Addon for BranchDiffAddon {
    fn to_any(&self) -> &dyn Any {
        self
    }

    fn override_status_for_buffer_id(&self, buffer_id: BufferId, cx: &App) -> Option<FileStatus> {
        self.branch_diff.read(cx).status_for_buffer_id(buffer_id, cx)
    }
}

impl BranchDiff {
    pub(crate) fn register(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
        workspace_actions.register_action(|workspace, _: &DiffBranch, window, cx| {
            Self::deploy_branch_diff(workspace, window, cx);
        });
        workspace_actions.register_action(Self::compare_with_branch);
        workspace::register_serializable_item::<Self>(cx);
    }

    fn deploy_branch_diff(workspace: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        let project = workspace.project().clone();
        let Some(intended_repo) = project.read(cx).active_repository(cx) else {
            let workspace = cx.entity().downgrade();
            window
                .spawn(cx, async |_cx| {
                    let result: Result<(), Exception> = Err(exception!("No active repository"));
                    result
                })
                .detach_and_notify_err(workspace, window, cx);
            return;
        };

        let default_branch = intended_repo.update(cx, |repo, _| repo.default_branch(true));
        let workspace = cx.entity();
        let workspace_weak = workspace.downgrade();
        window
            .spawn(cx, async move |cx| {
                let base_ref = default_branch.await??;
                workspace.update_in(cx, |workspace, window, cx| {
                    let Some(base_ref) = base_ref else {
                        ProjectDiff::deploy_at(workspace, None, window, cx);
                        return;
                    };
                    Self::deploy_branch_diff_with_base_ref(workspace, project, intended_repo, base_ref, window, cx);
                })?;

                Ok::<_, Exception>(())
            })
            .detach_and_notify_err(workspace_weak, window, cx);
    }

    fn compare_with_branch(
        workspace: &mut Workspace,
        _: &CompareWithBranch,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let project = workspace.project().clone();
        let Some(repository) = project.read(cx).active_repository(cx) else {
            let workspace = cx.entity().downgrade();
            window
                .spawn(cx, async |_cx| {
                    let result: Result<(), Exception> = Err(exception!("No active repository"));
                    result
                })
                .detach_and_notify_err(workspace, window, cx);
            return;
        };
        let selected_branch = workspace.active_item_as::<Self>(cx).and_then(|item| match item.read(cx).diff_base(cx) {
            DiffBase::Merge { base_ref } => Some(base_ref.clone()),
            DiffBase::Head => None,
        });
        let workspace_handle = workspace.weak_handle();
        let on_select = Arc::new({
            let repository = repository.clone();
            let workspace = workspace_handle.clone();
            move |branch: Branch, window: &mut Window, cx: &mut App| {
                let base_ref: SharedString = branch.name().to_owned().into();
                workspace
                    .update(cx, |workspace, cx| {
                        Self::deploy_branch_diff_with_base_ref(
                            workspace,
                            project.clone(),
                            repository.clone(),
                            base_ref,
                            window,
                            cx,
                        );
                    })
                    .ok();
            }
        });

        workspace.toggle_modal(window, cx, |window, cx| {
            branch_picker::select_modal(workspace_handle, Some(repository), selected_branch, on_select, window, cx)
        });
    }

    fn deploy_branch_diff_with_base_ref(
        workspace: &mut Workspace,
        project: Entity<Project>,
        intended_repo: Entity<Repository>,
        base_ref: SharedString,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let existing = workspace.items_of_type::<Self>(cx).find(|item| {
            let item = item.read(cx);
            matches!(
                item.diff_base(cx),
                DiffBase::Merge { base_ref: existing_base_ref } if existing_base_ref == &base_ref
            ) && item.repo(cx).is_some_and(|repo| repo.read(cx).id == intended_repo.read(cx).id)
        });
        if let Some(existing) = existing {
            workspace.activate_item(&existing, true, true, window, cx);
            return;
        }

        let workspace = cx.entity();
        let workspace_weak = workspace.downgrade();
        window
            .spawn(cx, async move |cx| {
                let this = cx
                    .update(|window, cx| {
                        Self::new_with_branch_base(project, workspace.clone(), base_ref, intended_repo, window, cx)
                    })?
                    .await?;
                workspace
                    .update_in(cx, |workspace, window, cx| {
                        workspace.add_item_to_active_pane(Box::new(this), None, true, window, cx);
                    })
                    .ok();
                Ok::<_, Exception>(())
            })
            .detach_and_notify_err(workspace_weak, window, cx);
    }

    fn new_with_branch_base(
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        base_ref: SharedString,
        repo: Entity<Repository>,
        window: &Window,
        cx: &App,
    ) -> Task<Result<Entity<Self>, Exception>> {
        window.spawn(cx, async move |cx| {
            cx.update(|window, cx| {
                cx.new(|cx| Self::new_with_base_ref(project, workspace, base_ref, Some(repo), None, window, cx))
            })
        })
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn new_with_base_ref(
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        base_ref: SharedString,
        repo: Option<Entity<Repository>>,
        branch_diff: Option<Entity<diff_buffer_list::DiffBufferList>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let branch_diff = branch_diff.unwrap_or_else(|| {
            let git_store = project.read(cx).git_store().clone();
            cx.new(|cx| diff_buffer_list::DiffBufferList::new(DiffBase::Merge { base_ref }, git_store, repo, cx))
        });
        let branch_diff_for_addon = branch_diff.clone();
        let diff = cx.new(|cx| {
            DiffMultibuffer::new(
                branch_diff,
                Capability::ReadWrite,
                "No changes",
                move |editor, cx| {
                    editor.set_diff_hunk_renderer(Some(Arc::new(HiddenDiffHunkRenderer)), cx);
                    editor.rhs_editor().update(cx, move |rhs_editor, _cx| {
                        rhs_editor.set_read_only(false);
                        rhs_editor.register_addon(BranchDiffAddon { branch_diff: branch_diff_for_addon });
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
        cx.subscribe(&diff, |_, _, event: &EditorEvent, cx| cx.emit(event.clone())).detach();
        Self { diff, workspace: workspace.downgrade() }
    }

    fn diff_base<'a>(&'a self, cx: &'a App) -> &'a DiffBase {
        self.diff.read(cx).diff_base(cx)
    }

    fn repo(&self, cx: &App) -> Option<Entity<Repository>> {
        self.diff.read(cx).repo(cx)
    }

    fn set_merge_base(&self, base_ref: SharedString, cx: &mut Context<Self>) {
        self.diff.update(cx, |diff, cx| {
            diff.branch_diff().update(cx, |branch_diff, cx| {
                branch_diff.set_diff_base(DiffBase::Merge { base_ref }, cx);
            });
        });
    }
}

impl EventEmitter<EditorEvent> for BranchDiff {}

impl Focusable for BranchDiff {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.diff.read(cx).focus_handle(cx)
    }
}

impl Item for BranchDiff {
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

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        match self.diff_base(cx) {
            DiffBase::Merge { base_ref } => format!("Changes since {base_ref}").into(),
            DiffBase::Head => "Changes".into(),
        }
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

    fn can_save(&self, _cx: &App) -> bool {
        true
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), Exception>> {
        self.diff.update(cx, |diff, cx| diff.save(options, project, window, cx))
    }

    fn save_as(
        &mut self,
        _: Entity<Project>,
        _: ProjectPath,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Task<Result<(), Exception>> {
        unreachable!()
    }

    fn reload(
        &mut self,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), Exception>> {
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
        } else if type_id == TypeId::of::<DiffMultibuffer>() {
            Some(self.diff.clone().into())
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

impl Render for BranchDiff {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.diff.clone())
    }
}

impl SerializableItem for BranchDiff {
    fn serialized_item_kind() -> &'static str {
        "BranchDiff"
    }

    fn deserialize(
        project: Entity<Project>,
        workspace: WeakEntity<Workspace>,
        state: serde_json::Value,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>, Exception>> {
        window.spawn(cx, async move |cx| {
            let diff_base: DiffBase = serde_json::from_value(state)
                .map_err(|error| exception!(source = error, "deserializing branch diff state"))?;
            let DiffBase::Merge { base_ref } = diff_base else {
                return Err(exception!("expected a merge base for a branch diff"));
            };
            let workspace = workspace.upgrade().ok_or_else(|| exception!("workspace gone"))?;
            cx.update(|window, cx| {
                cx.new(|cx| Self::new_with_base_ref(project, workspace, base_ref, None, None, window, cx))
            })
        })
    }

    fn serialize(&self, _: &Workspace, cx: &App) -> Option<serde_json::Value> {
        let DiffBase::Merge { base_ref } = self.diff_base(cx).clone() else {
            return None;
        };
        serde_json::to_value(DiffBase::Merge { base_ref }).ok()
    }

    fn should_serialize(&self, _: &Self::Event) -> bool {
        false
    }
}

pub struct BranchDiffToolbar {
    branch_diff: Option<WeakEntity<BranchDiff>>,
}

impl BranchDiffToolbar {
    pub const fn new(_cx: &mut Context<Self>) -> Self {
        Self { branch_diff: None }
    }

    fn branch_diff(&self, _: &App) -> Option<Entity<BranchDiff>> {
        self.branch_diff.as_ref()?.upgrade()
    }
}

impl EventEmitter<ToolbarItemEvent> for BranchDiffToolbar {}

impl ToolbarItemView for BranchDiffToolbar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.branch_diff =
            active_pane_item.and_then(|item| item.act_as::<BranchDiff>(cx)).map(|entity| entity.downgrade());
        if self.branch_diff.is_some() { ToolbarItemLocation::PrimaryRight } else { ToolbarItemLocation::Hidden }
    }
}

impl Render for BranchDiffToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(branch_diff) = self.branch_diff(cx) else {
            return div();
        };
        let diff_base = branch_diff.read(cx).diff_base(cx).clone();
        let DiffBase::Merge { base_ref } = diff_base else {
            return div();
        };
        let selected_base_ref = base_ref.clone();
        let base_ref_label = format!("Base: {base_ref}");
        let repository = branch_diff.read(cx).repo(cx);
        let workspace = branch_diff.read(cx).workspace.clone();
        let view_for_picker = branch_diff.downgrade();

        h_flex().my_neg_1().py_1().gap_1p5().flex_wrap().justify_between().child(
            PopoverMenu::new("branch-diff-base-branch-picker")
                .menu(move |window, cx| {
                    let view_for_picker = view_for_picker.clone();
                    let on_select = Arc::new(move |branch: Branch, _window: &mut Window, cx: &mut App| {
                        let base_ref: SharedString = branch.name().to_owned().into();
                        view_for_picker
                            .update(cx, |branch_diff, cx| {
                                branch_diff.set_merge_base(base_ref, cx);
                                cx.notify();
                            })
                            .ok();
                    });

                    Some(branch_picker::select_popover(
                        workspace.clone(),
                        repository.clone(),
                        Some(selected_base_ref.clone()),
                        on_select,
                        window,
                        cx,
                    ))
                })
                .trigger_with_tooltip(
                    Button::new("branch-diff-base-branch", base_ref_label)
                        .end_icon(Icon::new(icons::CHEVRON_DOWN).size(IconSize::XSmall).color(Color::Muted)),
                    Tooltip::text("Select Base Branch"),
                ),
        )
    }
}
