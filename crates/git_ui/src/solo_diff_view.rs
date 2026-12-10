use std::any::Any;
use std::any::TypeId;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use buffer_diff::DiffHunkSecondaryStatus;
use editor::DiffStyleControls;
use editor::DiffViewStyle;
use editor::Editor;
use editor::EditorEvent;
use editor::HiddenDiffHunkRenderer;
use editor::SemanticsProvider;
use editor::SplittableEditor;
use editor::actions::GoToHunk;
use editor::actions::GoToPreviousHunk;
use exception::Exception;
use exception::exception;
use git::Commit;
use git::Oid;
use git::RepoPath;
use git::StageAndNext;
use git::StageFile;
use git::ToggleStaged;
use git::UnstageAndNext;
use git::UnstageFile;
use git::status::StageStatus;
use gpui::Action;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Empty;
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
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::rems;
use language::Buffer;
use language::Capability;
use multi_buffer::EXCERPT_CONTEXT_LINES;
use multi_buffer::MultiBuffer;
use multi_buffer::PathKey;
use path::PathExt as _;
use project::Project;
use project::ProjectPath;
use project::git_store::Repository;
use project::git_store::RepositoryId;
use rope::Point;
use text::Anchor;
use text::OffsetRangeExt as _;
use ui::Button;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::Color;
use ui::DiffStat;
use ui::Disableable as _;
use ui::Divider;
use ui::FixedWidth as _;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::Tooltip;
use ui::h_flex;
use ui::h_group_sm;
use workspace::Item;
use workspace::ItemHandle;
use workspace::ItemNavHistory;
use workspace::Pane;
use workspace::ToolbarItemEvent;
use workspace::ToolbarItemLocation;
use workspace::ToolbarItemView;
use workspace::Workspace;
use workspace::item::ItemEvent;
use workspace::item::SaveOptions;
use workspace::notifications::NotifyTaskExt as _;
use workspace::searchable::Direction;
use workspace::searchable::SearchableItemHandle;

use crate::commit_details_panel::CommitRange;
use crate::file_list::GitStatusEntry;

pub(crate) struct SoloDiffView {
    repository: Entity<Repository>,
    repository_id: RepositoryId,
    repo_path: RepoPath,
    buffer: Entity<Buffer>,
    diff: Entity<buffer_diff::BufferDiff>,
    editor: Entity<SplittableEditor>,
    workspace: WeakEntity<Workspace>,
    showing_full_file: bool,
    /// Set when this shows a commit's file against its parent instead of the
    /// working tree against HEAD.
    commit: Option<CommitFileSource>,
}

/// A commit's file shown in a solo diff: read-only, in a history pane.
pub(crate) struct CommitFileSource {
    pub(crate) sha: SharedString,
    /// Set when the file's diff is a range's, not the commit's own.
    pub(crate) range: Option<CommitRange>,
    /// Lines added and removed by the commit in this file.
    pub(crate) diff_stat: (usize, usize),
}

impl CommitFileSource {
    fn older(&self) -> Option<Oid> {
        self.range.as_ref().map(|range| range.older)
    }

    /// A range's file diff is named by the range: the commit's name is its revision tab's.
    fn tab_name(&self, file_name: &str) -> Option<String> {
        self.range.as_ref().map(|range| format!("{} - {file_name}", range.label(&self.sha)))
    }
}

impl SoloDiffView {
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub(crate) fn open_or_focus(
        entry: GitStatusEntry,
        repository: Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>, Exception>> {
        let Some(workspace_entity) = workspace.upgrade() else {
            return Task::ready(Err(exception!("workspace was dropped")));
        };

        let existing = workspace_entity
            .read(cx)
            .items_of_type::<SoloDiffView>(cx)
            .find(|item| item.read(cx).matches(&repository, &entry.repo_path, None, cx));
        if let Some(existing) = existing {
            workspace_entity.update(cx, |workspace, cx| {
                workspace.activate_item(&existing, true, true, window, cx);
            });
            existing.focus_handle(cx).focus(window, cx);
            return Task::ready(Ok(existing));
        }

        let Some(project_path) = repository.read(cx).repo_path_to_project_path(&entry.repo_path, cx) else {
            return Task::ready(Err(exception!("could not resolve repository path {:?}", entry.repo_path)));
        };

        let project = workspace_entity.read(cx).project().clone();
        let repo_path = entry.repo_path;
        window.spawn(cx, async move |cx| {
            let buffer = project.update(cx, |project, cx| project.open_buffer(project_path.clone(), cx)).await?;
            let diff = project.update(cx, |project, cx| project.open_uncommitted_diff(buffer.clone(), cx)).await?;

            workspace_entity.update_in(cx, |workspace, window, cx| {
                let workspace_handle = cx.entity();
                let view = cx.new(|cx| {
                    Self::new(project, repository, repo_path, buffer, diff, None, workspace_handle, window, cx)
                });

                workspace.add_item_to_active_pane(Box::new(view.clone()), None, true, window, cx);
                view
            })
        })
    }

    /// `buffer` and `diff` are the commit view's, so nothing is read from git again.
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub(crate) fn open_or_focus_commit_file(
        source: CommitFileSource,
        repository: Entity<Repository>,
        repo_path: RepoPath,
        buffer: Entity<Buffer>,
        diff: Entity<buffer_diff::BufferDiff>,
        semantics_provider: Rc<dyn SemanticsProvider>,
        pane: Entity<Pane>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let existing = workspace.update(cx, |workspace, cx| {
            Self::focus_commit_file(workspace, &repository, &repo_path, &source.sha, source.older(), window, cx)
        });
        if let Some(existing) = existing {
            return existing;
        }

        let project = workspace.read(cx).project().clone();
        let view = cx.new(|cx| {
            let view =
                Self::new(project, repository, repo_path, buffer, diff, Some(source), workspace.clone(), window, cx);
            view.editor.update(cx, |editor, cx| {
                editor.set_diff_hunk_renderer(Some(Arc::new(HiddenDiffHunkRenderer)), cx);
                editor.rhs_editor().update(cx, |editor, _| editor.set_semantics_provider(Some(semantics_provider)));
            });
            view
        });
        workspace.update(cx, |workspace, cx| workspace.set_active_git_history_pane(&pane, window, cx));
        pane.update(cx, |pane, cx| pane.add_item(Box::new(view.clone()), true, true, None, window, cx));
        view
    }

    /// Brings forward the file diff already showing `repo_path` at commit `sha`
    /// (of the range from `older`, if given), if any.
    pub(crate) fn focus_commit_file(
        workspace: &mut Workspace,
        repository: &Entity<Repository>,
        repo_path: &RepoPath,
        sha: &str,
        older: Option<Oid>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Option<Entity<Self>> {
        let (pane, existing) = workspace.git_history_panes().into_iter().find_map(|pane| {
            pane.read(cx)
                .items_of_type::<SoloDiffView>()
                .find(|item| item.read(cx).matches(repository, repo_path, Some((sha, older)), cx))
                .map(|item| (pane.clone(), item))
        })?;
        workspace.reveal_git_history_pane(&pane, window, cx);
        pane.update(cx, |pane, cx| {
            if let Some(ix) = pane.index_for_item(&existing) {
                pane.activate_item(ix, true, true, window, cx);
            }
        });
        Some(existing)
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn new(
        project: Entity<Project>,
        repository: Entity<Repository>,
        repo_path: RepoPath,
        buffer: Entity<Buffer>,
        diff: Entity<buffer_diff::BufferDiff>,
        commit: Option<CommitFileSource>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let repository_id = repository.read(cx).id;
        // Commit files are history: read-only, like the commit diff they come from.
        let capability = if commit.is_some() { Capability::ReadOnly } else { buffer.read(cx).capability() };
        // New file diffs open showing the full file.
        let multibuffer = cx.new(|cx| Self::build_multibuffer(buffer.clone(), diff.clone(), capability, true, cx));
        let editor = cx.new(|cx| {
            let editor = SplittableEditor::new(
                DiffViewStyle::global(cx),
                multibuffer,
                project.clone(),
                workspace.clone(),
                window,
                cx,
            );
            editor.rhs_editor().update(cx, |editor, cx| {
                editor.set_should_serialize(false);
                editor.set_allow_git_diff_scrollbar_markers(true, cx);
                let snapshot = editor.snapshot(cx);
                editor.go_to_hunk_before_or_after_position(
                    &snapshot,
                    Point::new(0, 0),
                    Direction::Next,
                    true,
                    window,
                    cx,
                );
            });
            editor
        });

        Self {
            repository,
            repository_id,
            repo_path,
            buffer,
            diff,
            editor,
            workspace: workspace.downgrade(),
            showing_full_file: true,
            commit,
        }
    }

    fn build_multibuffer(
        buffer: Entity<Buffer>,
        diff: Entity<buffer_diff::BufferDiff>,
        capability: Capability,
        showing_full_file: bool,
        cx: &mut Context<MultiBuffer>,
    ) -> MultiBuffer {
        let (ranges, context_line_count) = Self::excerpt_ranges(&buffer, &diff, showing_full_file, cx);

        let mut multibuffer = MultiBuffer::without_headers(capability);
        multibuffer.set_excerpts_for_buffer(buffer, ranges, context_line_count, cx);
        multibuffer.add_diff(diff, cx);
        multibuffer
    }

    fn excerpt_ranges(
        buffer: &Entity<Buffer>,
        diff: &Entity<buffer_diff::BufferDiff>,
        showing_full_file: bool,
        cx: &App,
    ) -> (Vec<Range<Point>>, u32) {
        if showing_full_file {
            (vec![Point::zero()..buffer.read(cx).max_point()], 0)
        } else {
            (Self::hunk_ranges(buffer, diff, cx), EXCERPT_CONTEXT_LINES)
        }
    }

    fn hunk_ranges(buffer: &Entity<Buffer>, diff: &Entity<buffer_diff::BufferDiff>, cx: &App) -> Vec<Range<Point>> {
        let buffer = buffer.read(cx);
        diff.read(cx)
            .snapshot(cx)
            .hunks_intersecting_range(
                Anchor::min_for_buffer(buffer.buffer_id())..Anchor::max_for_buffer(buffer.buffer_id()),
                buffer,
            )
            .map(|diff_hunk| diff_hunk.buffer_range.to_point(buffer))
            .collect()
    }

    fn set_showing_full_file(&mut self, showing_full_file: bool, cx: &mut Context<Self>) {
        if self.showing_full_file == showing_full_file {
            return;
        }

        let (ranges, context_line_count) = Self::excerpt_ranges(&self.buffer, &self.diff, showing_full_file, cx);

        self.editor.update(cx, |editor, cx| {
            let path = PathKey::for_buffer(&self.buffer, cx);
            editor.remove_excerpts_for_path(&path, cx);
            editor.update_excerpts_for_path(
                path,
                self.buffer.clone(),
                ranges,
                context_line_count,
                self.diff.clone(),
                cx,
            );
            editor.rhs_editor().update(cx, |editor, cx| {
                editor.set_allow_git_diff_scrollbar_markers(showing_full_file, cx);
            });
        });

        self.showing_full_file = showing_full_file;
        cx.notify();
    }

    /// Whether this shows `repo_path` of `repository`, at a commit (with its
    /// range's older end, if any) or, for `None`, in the working tree.
    fn matches(
        &self,
        repository: &Entity<Repository>,
        repo_path: &RepoPath,
        commit: Option<(&str, Option<Oid>)>,
        cx: &App,
    ) -> bool {
        self.repository_id == repository.read(cx).id
            && &self.repo_path == repo_path
            && self.commit.as_ref().map(|commit| (commit.sha.as_ref(), commit.older())) == commit
    }

    pub(crate) const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    fn diff_stat(&self, cx: &App) -> Option<(usize, usize)> {
        match &self.commit {
            Some(commit) => Some(commit.diff_stat),
            None => self
                .repository
                .read(cx)
                .status_for_path(&self.repo_path)
                .and_then(|entry| entry.diff_stat)
                .map(|stat| (stat.added as usize, stat.deleted as usize)),
        }
    }

    /// Opens this commit file's commit diff, scrolled to the file.
    fn show_in_commit_diff(&self, window: &Window, cx: &App) {
        let Some(commit) = &self.commit else {
            return;
        };
        if let Some(older) = commit.older() {
            // lint: expect(module_cycle) a commit diff opens its file diffs, which lead back to it
            crate::commit_view::CommitView::open_range(
                commit.sha.to_string(),
                CommitRange::unloaded(older),
                self.repository.downgrade(),
                self.workspace.clone(),
                Some((self.repo_path.clone(), false)),
                None,
                window,
                cx,
            );
        } else {
            // lint: expect(module_cycle) a commit diff opens its file diffs, which lead back to it
            crate::commit_view::CommitView::open_at_file(
                commit.sha.to_string(),
                self.repository.downgrade(),
                self.workspace.clone(),
                self.repo_path.clone(),
                false,
                None,
                window,
                cx,
            );
        }
    }

    fn button_states(&self, cx: &App) -> SoloDiffButtonStates {
        let editor = self.editor.read(cx).rhs_editor().read(cx);
        let multibuffer = editor.buffer().read(cx);
        let snapshot = multibuffer.snapshot(cx);
        let prev_next = snapshot.diff_hunks().next().is_some();
        let mut selection = true;

        let mut ranges = editor.selections.disjoint_anchor_ranges().collect::<Vec<_>>();
        if !ranges.iter().any(|range| range.start != range.end) {
            selection = false;
            let anchor = editor.selections.newest_anchor().head();
            if let Some((_, excerpt_range)) = snapshot.excerpt_containing(anchor..anchor)
                && let Some(range) = snapshot
                    .anchor_in_buffer(excerpt_range.context.start)
                    .zip(snapshot.anchor_in_buffer(excerpt_range.context.end))
                    .map(|(start, end)| start..end)
            {
                ranges = vec![range];
            } else {
                ranges = Vec::new();
            }
        }

        let mut stage = false;
        let mut unstage = false;
        for hunk in editor.diff_hunks_in_ranges(&ranges, &snapshot) {
            match hunk.status.secondary {
                DiffHunkSecondaryStatus::HasSecondaryHunk | DiffHunkSecondaryStatus::SecondaryHunkAdditionPending => {
                    stage = true;
                }
                DiffHunkSecondaryStatus::OverlapsWithSecondaryHunk => {
                    stage = true;
                    unstage = true;
                }
                DiffHunkSecondaryStatus::NoSecondaryHunk | DiffHunkSecondaryStatus::SecondaryHunkRemovalPending => {
                    unstage = true;
                }
            }
        }

        let stage_status = self
            .repository
            .read(cx)
            .status_for_path(&self.repo_path)
            .map_or(StageStatus::Unstaged, |entry| entry.status.staging());

        SoloDiffButtonStates {
            stage,
            unstage,
            prev_next,
            selection,
            stage_file: stage_status.has_unstaged(),
            unstage_file: stage_status.has_staged(),
        }
    }

    fn dispatch_action(&self, action: &dyn Action, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
        let action = action.boxed_clone();
        cx.defer(move |cx| {
            cx.dispatch_action(action.as_ref());
        });
    }

    fn change_file_stage(&self, stage: bool, window: &mut Window, cx: &mut Context<Self>) {
        let repository = self.repository.clone();
        let repo_path = self.repo_path.clone();
        let workspace = self.workspace.clone();
        let task = cx.spawn(async move |_, cx| {
            repository
                .update(cx, |repository, cx| {
                    if stage {
                        repository.stage_entries(vec![repo_path], cx)
                    } else {
                        repository.unstage_entries(vec![repo_path], cx)
                    }
                })
                .await
                .map_err(|error| {
                    exception!(
                        source = error,
                        "{}",
                        if stage { "failed to stage file" } else { "failed to unstage file" }
                    )
                })
        });
        task.detach_and_notify_err(workspace, window, cx);
    }
}

impl EventEmitter<EditorEvent> for SoloDiffView {}

impl Focusable for SoloDiffView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Item for SoloDiffView {
    type Event = EditorEvent;

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(icons::DIFF).color(Color::Muted))
    }

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        let range_name = self.commit.as_ref().and_then(|commit| commit.tab_name(self.repo_path.file_name()?));
        if let Some(range_name) = range_name {
            return range_name.into();
        }
        self.buffer
            .read(cx)
            .file()
            .map_or_else(|| self.repo_path.as_ref().display().to_owned(), |file| file.file_name(cx).to_owned())
            .into()
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        Some(
            self.buffer
                .read(cx)
                .file()
                .map_or_else(
                    || self.repo_path.as_ref().display().to_owned(),
                    |file| file.full_path(cx).compact().to_string_lossy().into_owned(),
                )
                .into(),
        )
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f);
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.deactivated(window, cx);
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<SplittableEditor>() {
            None
        } else {
            self.editor.act_as_type(type_id, cx)
        }
    }

    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.editor.clone()))
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem)) {
        self.editor.for_each_project_item(cx, f);
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.editor.read(cx).active_project_path(cx)
    }

    fn set_nav_history(&mut self, nav_history: ItemNavHistory, _: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            editor.rhs_editor().update(cx, |editor, _| {
                editor.set_nav_history(Some(nav_history));
            });
        });
    }

    fn navigate(&mut self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.editor
            .update(cx, |editor, cx| editor.rhs_editor().update(cx, |editor, cx| editor.navigate(data, window, cx)))
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            editor.rhs_editor().update(cx, |editor, cx| editor.added_to_workspace(workspace, window, cx));
        });
    }

    fn can_save(&self, cx: &App) -> bool {
        self.editor.read(cx).rhs_editor().read(cx).can_save(cx)
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), Exception>> {
        self.editor.save(options, project, window, cx)
    }
}

impl Render for SoloDiffView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.editor.clone()
    }
}

pub struct SoloDiffStyleToolbar {
    solo_diff: Option<WeakEntity<SoloDiffView>>,
}

pub struct SoloDiffGitToolbar {
    solo_diff: Option<WeakEntity<SoloDiffView>>,
}

impl SoloDiffStyleToolbar {
    pub const fn new(_: &mut Context<Self>) -> Self {
        Self { solo_diff: None }
    }

    fn solo_diff(&self) -> Option<Entity<SoloDiffView>> {
        self.solo_diff.as_ref()?.upgrade()
    }

    fn toggle_showing_full_file(&self, cx: &mut Context<Self>) {
        if let Some(solo_diff) = self.solo_diff() {
            solo_diff.update(cx, |solo_diff, cx| {
                solo_diff.set_showing_full_file(!solo_diff.showing_full_file, cx);
            });
        }
    }
}

impl EventEmitter<ToolbarItemEvent> for SoloDiffStyleToolbar {}

impl ToolbarItemView for SoloDiffStyleToolbar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.solo_diff =
            active_pane_item.and_then(|item| item.act_as::<SoloDiffView>(cx)).map(|entity| entity.downgrade());
        if self.solo_diff.is_some() { ToolbarItemLocation::PrimaryLeft } else { ToolbarItemLocation::Hidden }
    }
}

impl Render for SoloDiffStyleToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(solo_diff) = self.solo_diff() else {
            return Empty.into_any_element();
        };

        let (editor_entity, showing_full_file, diff_stat) = {
            let solo_diff = solo_diff.read(cx);
            (solo_diff.editor.clone(), solo_diff.showing_full_file, solo_diff.diff_stat(cx))
        };

        let (expand_icon, expand_tooltip) = if showing_full_file {
            (icons::CHEVRON_DOWN_UP, "Show Changes Only")
        } else {
            (icons::CHEVRON_UP_DOWN, "Show Full File")
        };

        // Same order as `editor::DiffStyleToolbar` so the controls line up across diff views.
        h_flex()
            .pl_0p5()
            .gap_1()
            .child(DiffStyleControls::new(editor_entity))
            .child(
                IconButton::new("solo-diff-toggle-excerpts", expand_icon)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::text(expand_tooltip))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_showing_full_file(cx);
                    })),
            )
            .when_some(diff_stat, |this, (added, deleted)| {
                this.child(h_flex().pl_2().child(DiffStat::new("solo-diff-stat", added, deleted)))
            })
            .into_any_element()
    }
}

impl SoloDiffGitToolbar {
    pub const fn new(_: &mut Context<Self>) -> Self {
        Self { solo_diff: None }
    }

    fn solo_diff(&self) -> Option<Entity<SoloDiffView>> {
        self.solo_diff.as_ref()?.upgrade()
    }

    fn dispatch_action(&self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(solo_diff) = self.solo_diff() {
            solo_diff.update(cx, |solo_diff, cx| {
                solo_diff.dispatch_action(action, window, cx);
            });
        }
    }

    fn stage_file(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(solo_diff) = self.solo_diff() {
            solo_diff.update(cx, |solo_diff, cx| {
                solo_diff.change_file_stage(true, window, cx);
            });
        }
    }

    fn unstage_file(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(solo_diff) = self.solo_diff() {
            solo_diff.update(cx, |solo_diff, cx| {
                solo_diff.change_file_stage(false, window, cx);
            });
        }
    }

    /// Commit files are read-only: hunk stepping, and a jump up to the
    /// commit diff, whose own toolbar leads on to the git history.
    fn show_in_commit_diff(&self, window: &Window, cx: &App) {
        if let Some(solo_diff) = self.solo_diff() {
            solo_diff.read(cx).show_in_commit_diff(window, cx);
        }
    }

    fn render_commit(&self, focus_handle: &FocusHandle, cx: &Context<Self>) -> gpui::AnyElement {
        h_flex()
            .gap_1()
            .child(
                IconButton::new("up", icons::ARROW_UP)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::for_action_title_in("Go to Previous Hunk", &GoToPreviousHunk, focus_handle))
                    .on_click(cx.listener(|this, _, window, cx| this.dispatch_action(&GoToPreviousHunk, window, cx))),
            )
            .child(
                IconButton::new("down", icons::ARROW_DOWN)
                    .icon_size(IconSize::Small)
                    .tooltip(Tooltip::for_action_title_in("Go to Next Hunk", &GoToHunk, focus_handle))
                    .on_click(cx.listener(|this, _, window, cx| this.dispatch_action(&GoToHunk, window, cx))),
            )
            .child(Divider::vertical().mx_1())
            .child(
                IconButton::new("show-in-commit-diff", icons::GIT_COMMIT)
                    .shape(ui::IconButtonShape::Square)
                    .tooltip(Tooltip::text("Show in Commit Diff"))
                    .on_click(cx.listener(|this, _, window, cx| this.show_in_commit_diff(window, cx))),
            )
            .into_any_element()
    }
}

impl EventEmitter<ToolbarItemEvent> for SoloDiffGitToolbar {}

impl ToolbarItemView for SoloDiffGitToolbar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.solo_diff =
            active_pane_item.and_then(|item| item.act_as::<SoloDiffView>(cx)).map(|entity| entity.downgrade());
        if self.solo_diff.is_some() { ToolbarItemLocation::PrimaryRight } else { ToolbarItemLocation::Hidden }
    }
}

struct SoloDiffButtonStates {
    stage: bool,
    unstage: bool,
    prev_next: bool,
    selection: bool,
    stage_file: bool,
    unstage_file: bool,
}

impl Render for SoloDiffGitToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(solo_diff) = self.solo_diff() else {
            return Empty.into_any_element();
        };

        let focus_handle = solo_diff.focus_handle(cx);
        let solo_diff = solo_diff.read(cx);
        if solo_diff.commit.is_some() {
            return self.render_commit(&focus_handle, cx);
        }
        let button_states = solo_diff.button_states(cx);

        h_flex()
            .my_neg_1()
            .py_1()
            .gap_1p5()
            .flex_wrap()
            .justify_between()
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
                    .when(button_states.selection, |el| {
                        el.child(
                            Button::new("stage", "Toggle Staged")
                                .disabled(!button_states.stage && !button_states.unstage)
                                .tooltip(Tooltip::for_action_title_in("Toggle Staged", &ToggleStaged, &focus_handle))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.dispatch_action(&ToggleStaged, window, cx)),
                                ),
                        )
                    })
                    .when(!button_states.selection, |el| {
                        el.child(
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
            .child(if button_states.unstage_file && !button_states.stage_file {
                Button::new("unstage-file", "Unstage All")
                    .width(rems(5.))
                    .tooltip(Tooltip::for_action_title_in("Unstage All", &UnstageFile, &focus_handle))
                    .on_click(cx.listener(|this, _, window, cx| this.unstage_file(window, cx)))
            } else {
                Button::new("stage-file", "Stage All")
                    .width(rems(5.))
                    .disabled(!button_states.stage_file)
                    .tooltip(Tooltip::for_action_title_in("Stage All", &StageFile, &focus_handle))
                    .on_click(cx.listener(|this, _, window, cx| this.stage_file(window, cx)))
            })
            .child(Divider::vertical())
            .child(
                Button::new("commit", "Commit")
                    .tooltip(Tooltip::for_action_title_in("Commit", &Commit, &focus_handle))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dispatch_action(&Commit, window, cx);
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::CommitFileSource;
    use super::CommitRange;

    #[test]
    fn commit_file_source_names_a_range_by_its_ends() {
        let older = "1111111111111111111111111111111111111111".parse().unwrap();
        let sha = "2222222222222222222222222222222222222222".into();
        let mut source = CommitFileSource { sha, range: None, diff_stat: (0, 0) };
        assert_eq!(source.older(), None);
        assert_eq!(source.tab_name("a.txt"), None);

        source.range = Some(CommitRange::unloaded(older));
        assert_eq!(source.older(), Some(older));
        assert_eq!(source.tab_name("a.txt").as_deref(), Some("1111111..2222222 - a.txt"));
    }
}
