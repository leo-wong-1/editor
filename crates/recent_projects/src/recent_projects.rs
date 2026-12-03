use std::collections::HashMap;
use std::iter;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use actions::OpenRecent;
use actions::git_graph::Open;
use actions::menu;
use fs::Fs;
use fuzzy::StringMatch;
use fuzzy::StringMatchCandidate;
use fuzzy::match_strings;
use gpui::Action as _;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Element as _;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::RenderOnce as _;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::div;
use gpui::px;
use gpui::rems;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use language::WorktreeId;
use picker::Picker;
use picker::PickerDelegate;
use picker::ScrollBehavior;
use picker::highlighted_match_with_paths::HighlightedMatch;
use picker::highlighted_match_with_paths::HighlightedMatchWithPaths;
use project::git_store::Repository;
use project::git_store::RepositoryId;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonLike;
use ui::ButtonStyle;
use ui::Clickable as _;
use ui::Color;
use ui::ContextMenu;
use ui::Divider;
use ui::HighlightedLabel;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::Indicator;
use ui::KeyBinding;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::ListItem;
use ui::ListItemSpacing;
use ui::ListSubHeader;
use ui::PopoverMenu;
use ui::PopoverMenuHandle;
use ui::SelectableButton as _;
use ui::TintColor;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::h_flex;
use ui::v_flex;
use util::disambiguate;
use util::paths::PathExt as _;
use workspace::ModalView;
use workspace::OpenMode;
use workspace::OpenOptions;
use workspace::OpenVisible;
use workspace::ProjectLocation;
use workspace::ProjectsStore;
use workspace::RecentWorkspace;
use workspace::Workspace;
use workspace::WorkspaceMode;
use workspace::notifications::DetachAndPromptErr as _;
use workspace::with_active_or_new_workspace;

actions!(
    recent_projects,
    [
        pub(crate) ToggleActionsMenu,
        pub RemoveSelected,
        pub AddToWorkspace,
    ]
);

#[derive(Clone, Debug)]
struct OpenFolderEntry {
    worktree_id: WorktreeId,
    /// Set for a repository nested inside the folder (submodule, vendored
    /// repository), listed indented under its folder.
    nested_repository: Option<RepositoryId>,
    name: SharedString,
    path: PathBuf,
    branch: Option<SharedString>,
    has_changes: bool,
    is_active: bool,
}

#[derive(Clone, Debug)]
enum ProjectPickerEntry {
    Header(SharedString),
    /// A currently open folder from the active workspace's "Current Folders" section.
    ///
    /// `index` points into `RecentProjectsDelegate::open_folders`, and `positions` stores the
    /// fuzzy-match highlight positions for rendering the folder name.
    OpenFolder {
        index: usize,
        positions: Vec<usize>,
    },
    /// A workspace from the recent-project database's "Recent Projects" section.
    ///
    /// The match's `candidate_id` indexes into `RecentProjectsDelegate::workspaces`. Confirming
    /// one opens that recent workspace in either the current window or a new window, depending on
    /// whether the picker was invoked for new-window behavior and whether this was a primary or
    /// secondary confirm.
    RecentProject(StringMatch),
}

const fn is_selectable_entry(entry: &ProjectPickerEntry) -> bool {
    matches!(entry, ProjectPickerEntry::OpenFolder { .. } | ProjectPickerEntry::RecentProject(_))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProjectPickerStyle {
    Modal,
    Popover,
}

/// The open folders, each followed by the repositories nested in it. Empty
/// when there is nothing to switch between.
fn get_open_folders(workspace: &Workspace, cx: &App) -> Vec<OpenFolderEntry> {
    let project = workspace.project().read(cx);
    let visible_worktrees: Vec<_> = project.visible_worktrees(cx).collect();
    let git_store = project.git_store().read(cx);
    let active_worktree_id = git_store.active_worktree(cx).map(|worktree| worktree.read(cx).id());
    let active_repo_id = git_store.active_repository().map(|repo| repo.read(cx).id);

    let mut all_paths: Vec<PathBuf> = visible_worktrees.iter().map(|wt| wt.read(cx).abs_path().to_path_buf()).collect();
    all_paths.sort_unstable();
    all_paths.dedup();
    let path_details =
        disambiguate::compute_disambiguation_details(&all_paths, |path, detail| project::path_suffix(path, detail));
    let path_detail_map: HashMap<PathBuf, usize> = all_paths.into_iter().zip(path_details).collect();

    let mut folders: Vec<(OpenFolderEntry, Vec<OpenFolderEntry>)> = visible_worktrees
        .into_iter()
        .map(|worktree| {
            let worktree_ref = worktree.read(cx);
            let worktree_id = worktree_ref.id();
            let path = worktree_ref.abs_path().to_path_buf();
            let detail = path_detail_map.get(&path).copied().unwrap_or(0);
            let name = SharedString::from(project::path_suffix(&path, detail));
            let nested: Vec<OpenFolderEntry> = git_store
                .nested_repositories(worktree_id, cx)
                .into_iter()
                .map(|repo| {
                    let repo = repo.read(cx);
                    let repo_path = repo.work_directory_abs_path.to_path_buf();
                    let name = repo_path.strip_prefix(&path).unwrap_or(&repo_path).to_string_lossy().to_string();
                    OpenFolderEntry {
                        worktree_id,
                        nested_repository: Some(repo.id),
                        name: name.into(),
                        path: repo_path,
                        branch: repository_branch(repo),
                        has_changes: repo.status_summary().count > 0,
                        is_active: active_repo_id == Some(repo.id),
                    }
                })
                .collect();
            let folder_repo = git_store.repository_for_worktree(worktree_id, cx);
            let folder_repo = folder_repo.as_ref().map(|repo| repo.read(cx));
            let nested_is_active = nested.iter().any(|entry| entry.is_active);
            let folder = OpenFolderEntry {
                worktree_id,
                nested_repository: None,
                name,
                path,
                branch: folder_repo.and_then(repository_branch),
                has_changes: folder_repo.is_some_and(|repo| repo.status_summary().count > 0),
                is_active: active_worktree_id == Some(worktree_id) && !nested_is_active,
            };
            (folder, nested)
        })
        .collect();

    folders.sort_by_key(|(folder, _)| folder.name.to_lowercase());
    let entries: Vec<OpenFolderEntry> =
        folders.into_iter().flat_map(|(folder, nested)| iter::once(folder).chain(nested)).collect();
    if entries.len() <= 1 { Vec::new() } else { entries }
}

fn repository_branch(repo: &Repository) -> Option<SharedString> {
    repo.branch.as_ref().map(|branch| SharedString::from(branch.name().to_owned()))
}

pub fn init(cx: &mut App) {
    cx.on_action(|open_recent: &OpenRecent, cx| {
        let create_new_window = open_recent.create_new_window;

        match cx.active_window().and_then(|w| w.downcast::<Workspace>()) {
            Some(workspace) => {
                cx.defer(move |cx| {
                    workspace
                        .update(cx, |workspace, window, cx| {
                            let Some(recent_projects) = workspace.active_modal::<RecentProjects>(cx) else {
                                let focus_handle = workspace.focus_handle(cx);
                                RecentProjects::open(workspace, create_new_window, window, focus_handle, cx);
                                return;
                            };

                            recent_projects.update(cx, |recent_projects, cx| {
                                recent_projects.picker.update(cx, |picker, cx| picker.cycle_selection(window, cx));
                            });
                        })
                        .log_err();
                });
            }
            None => {
                with_active_or_new_workspace(cx, move |workspace, window, cx| {
                    let Some(recent_projects) = workspace.active_modal::<RecentProjects>(cx) else {
                        let focus_handle = workspace.focus_handle(cx);
                        RecentProjects::open(workspace, create_new_window, window, focus_handle, cx);
                        return;
                    };

                    recent_projects.update(cx, |recent_projects, cx| {
                        recent_projects.picker.update(cx, |picker, cx| picker.cycle_selection(window, cx));
                    });
                });
            }
        }
    });
}

pub struct RecentProjects {
    picker: Entity<Picker<RecentProjectsDelegate>>,
    _subscriptions: Vec<Subscription>,
}

impl ModalView for RecentProjects {
    fn on_before_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> workspace::DismissDecision {
        let submenu_focused =
            self.picker.update(cx, |picker, cx| picker.delegate.actions_menu_handle.is_focused(window, cx));
        workspace::DismissDecision::Dismiss(!submenu_focused)
    }
}

impl RecentProjects {
    fn new(
        delegate: RecentProjectsDelegate,
        fs: Arc<Fs>,
        rem_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let style = delegate.style;
        let picker = cx.new(|cx| {
            Picker::list(delegate, window, cx).list_measure_all().initial_width(rems(rem_width)).show_scrollbar(true)
        });

        let picker_focus_handle = picker.focus_handle(cx);
        picker.update(cx, |picker, _| {
            picker.delegate.focus_handle = picker_focus_handle;
        });

        let mut subscriptions = vec![cx.subscribe(&picker, |_, _, _, cx| cx.emit(DismissEvent))];

        if style == ProjectPickerStyle::Popover {
            let picker_focus = picker.focus_handle(cx);
            subscriptions.push(cx.on_focus_out(&picker_focus, window, |this, _, window, cx| {
                let submenu_focused =
                    this.picker.update(cx, |picker, cx| picker.delegate.actions_menu_handle.is_focused(window, cx));
                if !submenu_focused {
                    cx.emit(DismissEvent);
                }
            }));
        }
        // Checking which recent folders still exist touches the disk, so swap in the
        // workspaces once that finishes rather than blocking the UI.
        let recent = ProjectsStore::global(cx).recent();
        cx.spawn_in(window, async move |this, cx| {
            let workspaces = workspace::recent_project_workspaces(recent, fs.as_ref()).await;
            this.update_in(cx, move |this, window, cx| {
                this.picker.update(cx, move |picker, cx| {
                    picker.delegate.set_workspaces(workspaces);
                    picker.update_matches(picker.query(cx), window, cx);
                });
            })
            .ok();
        })
        .detach();
        Self { picker, _subscriptions: subscriptions }
    }

    fn open(
        workspace: &mut Workspace,
        create_new_window: Option<bool>,
        window: &mut Window,
        focus_handle: FocusHandle,
        cx: &mut Context<Workspace>,
    ) {
        let weak = cx.entity().downgrade();
        let open_folders = get_open_folders(workspace, cx);
        let fs = Fs::global(cx);

        let create_new_window = create_new_window.unwrap_or(false);

        workspace.toggle_modal(window, cx, |window, cx| {
            let delegate = RecentProjectsDelegate::new(
                weak,
                create_new_window,
                focus_handle,
                open_folders,
                ProjectPickerStyle::Modal,
            );

            Self::new(delegate, fs, 42., window, cx)
        });
    }

    pub fn popover(
        workspace: WeakEntity<Workspace>,
        create_new_window: Option<bool>,
        focus_handle: FocusHandle,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let open_folders = workspace.upgrade().map_or_default(|workspace| get_open_folders(workspace.read(cx), cx));
        let fs = Fs::global(cx);

        let create_new_window = create_new_window.unwrap_or(false);

        cx.new(|cx| {
            let delegate = RecentProjectsDelegate::new(
                workspace,
                create_new_window,
                focus_handle,
                open_folders,
                ProjectPickerStyle::Popover,
            );
            let list = Self::new(delegate, fs, 20., window, cx);
            list.picker.focus_handle(cx).focus(window, cx);
            list
        })
    }

    fn handle_toggle_open_menu(&mut self, _: &ToggleActionsMenu, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            let menu_handle = &picker.delegate.actions_menu_handle;
            if menu_handle.is_deployed() {
                menu_handle.hide(cx);
            } else {
                menu_handle.show(window, cx);
            }
        });
    }

    fn handle_remove_selected(&mut self, _: &RemoveSelected, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            let ix = picker.delegate.selected_index;

            match picker.delegate.filtered_entries.get(ix) {
                Some(ProjectPickerEntry::OpenFolder { index, .. }) => {
                    if let Some(worktree_id) = picker
                        .delegate
                        .open_folders
                        .get(*index)
                        .filter(|folder| folder.nested_repository.is_none())
                        .map(|folder| folder.worktree_id)
                    {
                        RecentProjectsDelegate::remove_open_folder(picker, worktree_id, window, cx);
                    }
                }
                Some(ProjectPickerEntry::RecentProject(_)) => {
                    picker.delegate.delete_recent_project(ix, window, cx);
                }
                _ => {}
            }
        });
    }

    fn handle_add_to_workspace(&mut self, _: &AddToWorkspace, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            let ix = picker.delegate.selected_index;

            if let Some(ProjectPickerEntry::RecentProject(hit)) = picker.delegate.filtered_entries.get(ix)
                && let Some(workspace) = picker.delegate.workspaces.get(hit.candidate_id)
            {
                let paths_to_add = workspace.paths.paths().to_vec();
                picker.delegate.add_paths_to_project(paths_to_add, window, cx);
            }
        });
    }
}

impl EventEmitter<DismissEvent> for RecentProjects {}

impl Focusable for RecentProjects {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

static RECENT_PROJECTS_ACTIONS: std::sync::LazyLock<gpui::ActionTable<RecentProjects>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<RecentProjects>::default();
        t.add(RecentProjects::handle_toggle_open_menu);
        t.add(RecentProjects::handle_remove_selected);
        t.add(RecentProjects::handle_add_to_workspace);
        t
    });

impl Render for RecentProjects {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("RecentProjects")
            .action_table(&cx.entity(), &RECENT_PROJECTS_ACTIONS)
            .child(self.picker.clone())
    }
}

struct RecentProjectsDelegate {
    workspace: WeakEntity<Workspace>,
    open_folders: Vec<OpenFolderEntry>,
    workspaces: Vec<RecentWorkspace>,
    filtered_entries: Vec<ProjectPickerEntry>,
    selected_index: usize,
    render_paths: bool,
    create_new_window: bool,
    snap_selection_to_first_non_header_match: bool,
    focus_handle: FocusHandle,
    style: ProjectPickerStyle,
    actions_menu_handle: PopoverMenuHandle<ContextMenu>,
}

impl RecentProjectsDelegate {
    fn new(
        workspace: WeakEntity<Workspace>,
        create_new_window: bool,
        focus_handle: FocusHandle,
        open_folders: Vec<OpenFolderEntry>,
        style: ProjectPickerStyle,
    ) -> Self {
        let render_paths = style == ProjectPickerStyle::Modal;
        Self {
            workspace,
            open_folders,
            workspaces: Vec::new(),
            filtered_entries: Vec::new(),
            selected_index: 0,
            create_new_window,
            render_paths,
            snap_selection_to_first_non_header_match: true,
            focus_handle,
            style,
            actions_menu_handle: PopoverMenuHandle::default(),
        }
    }

    fn set_workspaces(&mut self, workspaces: Vec<RecentWorkspace>) {
        self.workspaces = workspaces;
    }

    fn open_recent_projects(
        &self,
        candidate_id: usize,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let Some(candidate_workspace) = self.workspaces.get(candidate_id) else {
            return;
        };

        let replace_current_window = self.create_new_window == secondary;
        let candidate_project_location = ProjectLocation::new(&candidate_workspace.paths);
        let candidate_workspace_paths = candidate_workspace.paths.clone();

        workspace.update(cx, |workspace, cx| {
            if workspace.project_location(cx).as_ref() == Some(&candidate_project_location) {
                return;
            }
            let paths = candidate_workspace_paths.paths().to_vec();
            if replace_current_window {
                if let Some(handle) = window.window_handle().downcast::<Workspace>() {
                    cx.defer(move |cx| {
                        if let Some(task) = handle
                            .update(cx, |workspace, window, cx| {
                                workspace.open_project(paths, OpenMode::Activate, window, cx)
                            })
                            .log_err()
                        {
                            task.detach_and_log_err(cx);
                        }
                    });
                }
            } else {
                workspace.open_workspace_for_paths(OpenMode::NewWindow, paths, window, cx).detach_and_prompt_err(
                    "Failed to open project",
                    window,
                    cx,
                    |_| None,
                );
            }
        });
        cx.emit(DismissEvent);
    }

    fn add_paths_to_project(&self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let open_paths_task = workspace.update(cx, |workspace, cx| {
            workspace.open_paths(
                paths,
                OpenOptions { visible: Some(OpenVisible::All), ..Default::default() },
                None,
                window,
                cx,
            )
        });
        cx.spawn_in(window, async move |picker, cx| {
            let _result = open_paths_task.await;
            picker
                .update_in(cx, |picker, window, cx| {
                    let Some(workspace) = picker.delegate.workspace.upgrade() else {
                        return;
                    };
                    picker.delegate.open_folders = get_open_folders(workspace.read(cx), cx);
                    let query = picker.query(cx);
                    picker.update_matches(query, window, cx);
                })
                .ok();
        })
        .detach();
    }

    /// Returns the new selection index after the entry at `deleted_index`
    /// is removed.
    ///
    /// - Prefers the nearest entry matching `prefer_section` so the user
    ///   stays in the same section they were navigating.
    /// - Falls back to any other selectable entry so the picker doesn't
    ///   land on a header.
    fn replacement_index_after_deletion(
        &self,
        deleted_index: usize,
        prefer_previous: bool,
        prefer_section: fn(&ProjectPickerEntry) -> bool,
    ) -> Option<usize> {
        let replacement_index = |matches_entry: fn(&ProjectPickerEntry) -> bool| {
            let next_index = self
                .filtered_entries
                .iter()
                .enumerate()
                .skip(deleted_index)
                .find_map(|(index, entry)| matches_entry(entry).then_some(index));
            let previous_index = self
                .filtered_entries
                .iter()
                .enumerate()
                .take(deleted_index.min(self.filtered_entries.len()))
                .rev()
                .find_map(|(index, entry)| matches_entry(entry).then_some(index));

            if prefer_previous { previous_index.or(next_index) } else { next_index.or(previous_index) }
        };

        replacement_index(prefer_section).or_else(|| replacement_index(is_selectable_entry))
    }

    fn update_picker_after_recent_project_deletion(
        picker: &mut Picker<Self>,
        deleted_index: usize,
        workspaces: Vec<RecentWorkspace>,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let prefer_previous = picker.is_scrolled_to_end() == Some(true);
        picker.delegate.set_workspaces(workspaces);
        picker.delegate.snap_selection_to_first_non_header_match = false;
        picker.update_matches_with_options(picker.query(cx), ScrollBehavior::PreserveOffset, window, cx);
        if let Some(replacement_index) =
            picker.delegate.replacement_index_after_deletion(deleted_index, prefer_previous, |entry| {
                matches!(entry, ProjectPickerEntry::RecentProject(_))
            })
        {
            picker.set_selected_index(replacement_index, None, false, window, cx);
        }
    }

    fn delete_recent_project(&self, ix: usize, window: &Window, cx: &Context<Picker<Self>>) {
        if let Some(ProjectPickerEntry::RecentProject(selected_match)) = self.filtered_entries.get(ix) {
            let Some(recent_workspace) = self.workspaces.get(selected_match.candidate_id).cloned() else {
                return;
            };
            let fs = Fs::global(cx);
            cx.spawn_in(window, async move |this, cx| {
                workspace::delete_recent_workspace_group(&recent_workspace, fs.as_ref(), cx).await;
                let recent = cx.update(|_, cx| ProjectsStore::global(cx).recent()).unwrap_or_default();
                let workspaces = workspace::recent_project_workspaces(recent, fs.as_ref()).await;
                this.update_in(cx, move |picker, window, cx| {
                    Self::update_picker_after_recent_project_deletion(picker, ix, workspaces, window, cx);
                })
                .ok();
            })
            .detach();
        }
    }

    fn remove_open_folder(
        picker: &mut Picker<Self>,
        worktree_id: WorktreeId,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) {
        let Some(workspace) = picker.delegate.workspace.upgrade() else {
            return;
        };

        workspace.update(cx, |workspace, cx| {
            let project = workspace.project().clone();
            project.update(cx, |project, cx| {
                project.remove_worktree(worktree_id, cx);
            });
        });

        picker.delegate.open_folders = get_open_folders(workspace.read(cx), cx);
        let query = picker.query(cx);
        picker.update_matches(query, window, cx);
    }

    fn is_current_workspace(&self, recent: &RecentWorkspace, cx: &Context<Picker<Self>>) -> bool {
        let Some(workspace) = self.workspace.upgrade() else {
            return false;
        };
        workspace.read(cx).project_location(cx) == Some(ProjectLocation::new(&recent.paths))
    }

    fn is_open_folder(&self, workspace: &RecentWorkspace) -> bool {
        workspace.paths.paths().iter().any(|workspace_path| {
            self.open_folders.iter().any(|folder| folder.nested_repository.is_none() && workspace_path == &folder.path)
        })
    }

    fn is_valid_recent_candidate(&self, workspace: &RecentWorkspace, cx: &Context<Picker<Self>>) -> bool {
        !self.is_current_workspace(workspace, cx) && !self.is_open_folder(workspace)
    }

    /// A row of circles, one per theme accent colour, starting on the menu's
    /// text edge, setting the window's border colour; the picked one is
    /// ringed, and clicking it again clears the colour.
    fn render_border_colors(&self, cx: &Context<Picker<Self>>) -> impl IntoElement + use<> {
        let theme = theme::theme();
        let current = self.workspace.upgrade().and_then(|workspace| workspace.read(cx).border_color());
        h_flex().pl(px(1.)).py_1().gap_1().children((0_u32..).zip(theme.accents().0).map(|(index, accent)| {
            let selected = current == Some(index);
            div()
                .id(("border-color", index as usize))
                .p(px(2.))
                .rounded_full()
                .border_1()
                .border_color(if selected { theme.colors().text } else { gpui::transparent_black() })
                .cursor_pointer()
                .child(div().size_4().rounded_full().bg(accent))
                .on_click(cx.listener(move |picker, _, window, cx| {
                    let color = toggled_color(current, index);
                    picker
                        .delegate
                        .workspace
                        .update(cx, |workspace, cx| workspace.set_border_color(color, window, cx))
                        .ok();
                    cx.notify();
                }))
        }))
    }
}

/// The colour to set when `clicked` is clicked: none when it is already the
/// current one.
fn toggled_color(current: Option<u32>, clicked: u32) -> Option<u32> {
    (current != Some(clicked)).then_some(clicked)
}

impl EventEmitter<DismissEvent> for RecentProjectsDelegate {}
impl PickerDelegate for RecentProjectsDelegate {
    type ListItem = AnyElement;

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Search projects…".into()
    }

    fn match_count(&self) -> usize {
        self.filtered_entries.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(&mut self, ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) {
        self.selected_index = ix;
    }

    fn can_select(&self, ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> bool {
        matches!(
            self.filtered_entries.get(ix),
            Some(ProjectPickerEntry::OpenFolder { .. } | ProjectPickerEntry::RecentProject(_))
        )
    }

    fn update_matches(&mut self, query: String, _: &mut Window, cx: &mut Context<Picker<Self>>) -> Task<()> {
        let query = query.trim_start();
        let case = fuzzy::Case::smart_if_uppercase_in(query);
        let is_empty_query = query.is_empty();

        let folder_matches = if self.open_folders.is_empty() {
            Vec::new()
        } else {
            let candidates: Vec<_> = self
                .open_folders
                .iter()
                .enumerate()
                .map(|(id, folder)| StringMatchCandidate::new(id, folder.name.as_ref()))
                .collect();

            match_strings(&candidates, query, case, fuzzy::LengthPenalty::On, 100)
        };

        // Build candidates for recent projects (not current, not sibling, not open folder)
        let recent_candidates: Vec<_> = self
            .workspaces
            .iter()
            .enumerate()
            .filter(|(_, workspace)| self.is_valid_recent_candidate(workspace, cx))
            .map(|(id, workspace)| {
                let combined_string = workspace
                    .identity_paths
                    .ordered_paths()
                    .map(|path| path.compact().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .concat();
                StringMatchCandidate::new(id, &combined_string)
            })
            .collect();

        let recent_matches = match_strings(&recent_candidates, query, case, fuzzy::LengthPenalty::On, 100);

        let mut entries = Vec::new();

        if !self.open_folders.is_empty() {
            let matched_folders: Vec<_> = if is_empty_query {
                (0..self.open_folders.len()).map(|i| (i, Vec::new())).collect()
            } else {
                folder_matches.iter().map(|m| (m.candidate_id, m.positions.clone())).collect()
            };

            if !matched_folders.is_empty() {
                entries.push(ProjectPickerEntry::Header("Current Folders".into()));
                for (index, positions) in matched_folders {
                    entries.push(ProjectPickerEntry::OpenFolder { index, positions });
                }
            }
        }

        let has_recent_to_show =
            if is_empty_query { !recent_candidates.is_empty() } else { !recent_matches.is_empty() };

        if has_recent_to_show {
            entries.push(ProjectPickerEntry::Header("Recent Projects".into()));

            if is_empty_query {
                for (id, workspace) in self.workspaces.iter().enumerate() {
                    if self.is_valid_recent_candidate(workspace, cx) {
                        entries.push(ProjectPickerEntry::RecentProject(StringMatch {
                            candidate_id: id,
                            score: 0.0,
                            positions: Vec::new(),
                            string: SharedString::default(),
                        }));
                    }
                }
            } else {
                for m in recent_matches {
                    entries.push(ProjectPickerEntry::RecentProject(m));
                }
            }
        }

        self.filtered_entries = entries;

        if self.snap_selection_to_first_non_header_match {
            self.selected_index =
                self.filtered_entries.iter().position(|e| !matches!(e, ProjectPickerEntry::Header(_))).unwrap_or(0);
        }
        self.snap_selection_to_first_non_header_match = true;
        Task::ready(())
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        match self.filtered_entries.get(self.selected_index) {
            Some(ProjectPickerEntry::OpenFolder { index, .. }) => {
                let Some(folder) = self.open_folders.get(*index) else {
                    return;
                };
                let worktree_id = folder.worktree_id;
                let nested_repository = folder.nested_repository;
                if let Some(workspace) = self.workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| {
                        let git_store = workspace.project().read(cx).git_store().clone();
                        git_store.update(cx, |git_store, cx| match nested_repository {
                            Some(repo_id) => git_store.set_active_repository(repo_id, cx),
                            None => git_store.set_active_worktree(worktree_id, cx),
                        });
                        // In Git History, picking a folder (even the current
                        // one) brings its repository graph to the front.
                        if workspace.mode() == WorkspaceMode::GitHistory {
                            window.dispatch_action(Box::new(Open), cx);
                        }
                    });
                }
                cx.emit(DismissEvent);
            }
            Some(ProjectPickerEntry::RecentProject(selected_match)) => {
                let candidate_id = selected_match.candidate_id;
                self.open_recent_projects(candidate_id, secondary, window, cx);
            }
            _ => {}
        }
    }

    fn dismissed(&mut self, _window: &mut Window, _: &mut Context<Picker<Self>>) {}

    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        let text = if self.workspaces.is_empty() && self.open_folders.is_empty() {
            "Recently opened projects will show up here".into()
        } else {
            "No matches".into()
        };
        Some(text)
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        match self.filtered_entries.get(ix)? {
            ProjectPickerEntry::Header(title) => Some(
                v_flex()
                    .w_full()
                    .gap_1()
                    .when(ix > 0, |this| this.mt_1().child(Divider::horizontal()))
                    .child(ListSubHeader::new(title.clone()).inset(true))
                    .into_any_element(),
            ),
            ProjectPickerEntry::OpenFolder { index, positions } => {
                let folder = self.open_folders.get(*index)?;
                let name = folder.name.clone();
                let path = folder.path.compact();
                let branch = folder.branch.clone();
                let is_active = folder.is_active;
                let worktree_id = folder.worktree_id;
                let is_nested = folder.nested_repository.is_some();
                let has_changes = folder.has_changes;
                let positions = positions.clone();
                let show_path = self.style == ProjectPickerStyle::Modal;

                let secondary_actions = h_flex()
                    .gap_1()
                    .when(!is_nested, |this| {
                        this.child(
                            IconButton::new(("remove-folder", worktree_id.to_usize()), icons::CLOSE)
                                .icon_size(IconSize::Small)
                                .tooltip({
                                    let focus_handle = self.focus_handle.clone();
                                    move |_, cx| {
                                        Tooltip::for_action_in(
                                            "Remove Folder from Project",
                                            &RemoveSelected,
                                            &focus_handle,
                                            cx,
                                        )
                                    }
                                })
                                .on_click(cx.listener(move |picker, _, window, cx| {
                                    RecentProjectsDelegate::remove_open_folder(picker, worktree_id, window, cx);
                                })),
                        )
                    })
                    .into_any_element();

                let tooltip_path: SharedString = path.to_string_lossy().to_string().into();
                let tooltip_branch = branch.clone();

                Some(
                    ListItem::new(ix)
                        .toggle_state(selected)
                        .inset(true)
                        .spacing(ListItemSpacing::Sparse)
                        .child(
                            h_flex()
                                .id("open_folder_item")
                                .w_full()
                                .min_w_0()
                                .gap_2p5()
                                .when(is_nested, gpui::Styled::pl_5)
                                .when(is_nested, |this| this.child(Icon::new(icons::FILE_GIT).color(Color::Muted)))
                                .child(
                                    v_flex()
                                        .min_w_0()
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .child(HighlightedLabel::new(name.to_string(), positions))
                                                .when_some(branch, |this, branch| {
                                                    this.child(Label::new(branch).color(Color::Muted).truncate())
                                                })
                                                .when(is_active, |this| {
                                                    this.child(
                                                        Icon::new(icons::CHECK)
                                                            .size(IconSize::Small)
                                                            .color(Color::Accent),
                                                    )
                                                })
                                                .when(has_changes, |this| {
                                                    this.child(Indicator::dot().color(Color::Warning))
                                                }),
                                        )
                                        .when(show_path, |this| {
                                            this.child(
                                                Label::new(path.to_string_lossy().to_string())
                                                    .size(LabelSize::Small)
                                                    .color(Color::Muted),
                                            )
                                        }),
                                )
                                .when(!show_path, |this| {
                                    this.tooltip(move |_, cx| {
                                        if let Some(branch) = tooltip_branch.clone() {
                                            Tooltip::with_meta(
                                                format!("{name}/{branch}"),
                                                None,
                                                tooltip_path.clone(),
                                                cx,
                                            )
                                        } else {
                                            Tooltip::simple(tooltip_path.clone(), cx)
                                        }
                                    })
                                }),
                        )
                        .end_slot(secondary_actions)
                        .show_end_slot_on_hover()
                        .into_any_element(),
                )
            }
            ProjectPickerEntry::RecentProject(hit) => {
                let workspace = self.workspaces.get(hit.candidate_id)?;
                let raw_paths = &workspace.paths;
                let identity_paths = &workspace.identity_paths;
                let paths_to_add = raw_paths.paths().to_vec();
                let ordered_paths: Vec<_> =
                    identity_paths.ordered_paths().map(|p| p.compact().to_string_lossy().to_string()).collect();
                let tooltip_path: SharedString = ordered_paths.join("\n").into();

                let mut path_start_offset = 0;
                let (match_labels, paths): (Vec<_>, Vec<_>) = identity_paths
                    .ordered_paths()
                    .map(|p| p.compact())
                    .map(|path| {
                        let highlighted_text = highlights_for_path(path.as_ref(), &hit.positions, path_start_offset);
                        path_start_offset += highlighted_text.1.text.len();
                        highlighted_text
                    })
                    .unzip();

                let tooltip_title =
                    if paths.len() > 1 { "Add Folders to this Project" } else { "Add Folder to this Project" };

                let highlighted_match = HighlightedMatchWithPaths {
                    match_label: HighlightedMatch::join(match_labels.into_iter().flatten(), ", "),
                    paths,
                    active: false,
                };

                let focus_handle = self.focus_handle.clone();
                let secondary_confirm_tooltip =
                    if self.create_new_window { "Open Project in This Window" } else { "Open Project in New Window" };
                let primary_confirm_tooltip =
                    if self.create_new_window { "Open Project in New Window" } else { "Open Project in This Window" };
                let secondary_confirm_icon =
                    if self.create_new_window { icons::THIS_WINDOW } else { icons::ARROW_UP_RIGHT };

                let secondary_actions = h_flex()
                    .gap_px()
                    .map(|this| {
                        this.child(
                            IconButton::new("add_to_workspace", icons::FOLDER_INCLUDE)
                                .icon_size(IconSize::Small)
                                .tooltip({
                                    let focus_handle = self.focus_handle.clone();
                                    move |_, cx| {
                                        Tooltip::with_meta_in(
                                            tooltip_title,
                                            Some(&AddToWorkspace),
                                            "As a multi-root folder",
                                            &focus_handle,
                                            cx,
                                        )
                                    }
                                })
                                .on_click({
                                    let paths_to_add = paths_to_add.clone();
                                    cx.listener(move |picker, _event, window, cx| {
                                        cx.stop_propagation();
                                        window.prevent_default();
                                        picker.delegate.add_paths_to_project(paths_to_add.clone(), window, cx);
                                    })
                                }),
                        )
                    })
                    .child(
                        IconButton::new("alternate_open", secondary_confirm_icon)
                            .icon_size(IconSize::Small)
                            .tooltip({
                                move |_, cx| {
                                    Tooltip::for_action_in(
                                        secondary_confirm_tooltip,
                                        &menu::SecondaryConfirm,
                                        &focus_handle,
                                        cx,
                                    )
                                }
                            })
                            .on_click(cx.listener(move |this, _event, window, cx| {
                                cx.stop_propagation();
                                window.prevent_default();
                                this.delegate.set_selected_index(ix, window, cx);
                                this.delegate.confirm(true, window, cx);
                            })),
                    )
                    .child(
                        IconButton::new("delete", icons::CLOSE)
                            .icon_size(IconSize::Small)
                            .tooltip({
                                let focus_handle = self.focus_handle.clone();
                                move |_, cx| {
                                    Tooltip::for_action_in(
                                        "Remove from Recent Projects",
                                        &RemoveSelected,
                                        &focus_handle,
                                        cx,
                                    )
                                }
                            })
                            .on_click(cx.listener(move |this, _event, window, cx| {
                                cx.stop_propagation();
                                window.prevent_default();
                                this.delegate.delete_recent_project(ix, window, cx);
                            })),
                    )
                    .into_any_element();

                Some(
                    ListItem::new(ix)
                        .toggle_state(selected)
                        .inset(true)
                        .spacing(ListItemSpacing::Sparse)
                        .child(
                            h_flex()
                                .id("project_info_container")
                                .w_full()
                                .min_w_0()
                                .gap_2p5()
                                .flex_grow_1()
                                .child({
                                    let mut highlighted = highlighted_match;
                                    if !self.render_paths {
                                        highlighted.paths.clear();
                                    }
                                    highlighted.render(window, cx)
                                })
                                .tooltip(move |_, cx| {
                                    Tooltip::with_meta(primary_confirm_tooltip, None, tooltip_path.clone(), cx)
                                }),
                        )
                        .end_slot(secondary_actions)
                        .show_end_slot_on_hover()
                        .into_any_element(),
                )
            }
        }
    }

    fn render_footer(&self, _: &mut Window, cx: &mut Context<Picker<Self>>) -> Option<AnyElement> {
        let focus_handle = self.focus_handle.clone();
        let popover_style = matches!(self.style, ProjectPickerStyle::Popover);

        let is_already_open_entry =
            matches!(self.filtered_entries.get(self.selected_index), Some(ProjectPickerEntry::OpenFolder { .. }));

        if popover_style {
            return Some(
                v_flex()
                    .flex_1()
                    .p_1p5()
                    .gap_1()
                    .border_t_1()
                    .border_color(theme::theme().colors().border_variant)
                    .child({
                        ButtonLike::new("open_local_folder")
                            .child(h_flex().w_full().gap_1().justify_between().child(Label::new("Open Folders")).child(
                                KeyBinding::for_action_in(
                                    &workspace::Open { create_new_window: Some(self.create_new_window) },
                                    &focus_handle,
                                    cx,
                                ),
                            ))
                            .on_click({
                                let workspace = self.workspace.clone();
                                let create_new_window = self.create_new_window;
                                move |_, window, cx| {
                                    open_local_project(workspace.clone(), create_new_window, window, cx);
                                }
                            })
                    })
                    .child(Divider::horizontal())
                    .child(self.render_border_colors(cx))
                    .into_any(),
            );
        }

        let selected_entry = self.filtered_entries.get(self.selected_index);

        let selected_is_nested_repository = match selected_entry {
            Some(ProjectPickerEntry::OpenFolder { index, .. }) => {
                self.open_folders.get(*index).is_some_and(|folder| folder.nested_repository.is_some())
            }
            _ => false,
        };
        let secondary_footer_actions: Option<AnyElement> = match selected_entry {
            Some(ProjectPickerEntry::OpenFolder { .. }) if selected_is_nested_repository => None,
            Some(ProjectPickerEntry::OpenFolder { .. }) => Some(
                Button::new("remove_selected", "Remove Folder")
                    .key_binding(KeyBinding::for_action_in(&RemoveSelected, &focus_handle, cx))
                    .on_click(|_, window, cx| window.dispatch_action(RemoveSelected.boxed_clone(), cx))
                    .into_any_element(),
            ),
            Some(ProjectPickerEntry::RecentProject(_)) => Some(
                Button::new("delete_recent", "Remove")
                    .key_binding(KeyBinding::for_action_in(&RemoveSelected, &focus_handle, cx))
                    .on_click(|_, window, cx| window.dispatch_action(RemoveSelected.boxed_clone(), cx))
                    .into_any_element(),
            ),
            _ => None,
        };

        Some(
            h_flex()
                .flex_1()
                .p_1p5()
                .gap_1()
                .justify_end()
                .border_t_1()
                .border_color(theme::theme().colors().border_variant)
                .when_some(secondary_footer_actions, gpui::ParentElement::child)
                .map(|this| {
                    if is_already_open_entry {
                        this.child(
                            Button::new("activate", "Activate")
                                .key_binding(KeyBinding::for_action_in(&menu::Confirm, &focus_handle, cx))
                                .on_click(|_, window, cx| window.dispatch_action(menu::Confirm.boxed_clone(), cx)),
                        )
                    } else if self.create_new_window {
                        this.child(
                            Button::new("open_here", "This Window")
                                .key_binding(KeyBinding::for_action_in(&menu::SecondaryConfirm, &focus_handle, cx))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(menu::SecondaryConfirm.boxed_clone(), cx);
                                }),
                        )
                        .child(
                            Button::new("open_new_window", "Open")
                                .key_binding(KeyBinding::for_action_in(&menu::Confirm, &focus_handle, cx))
                                .on_click(|_, window, cx| window.dispatch_action(menu::Confirm.boxed_clone(), cx)),
                        )
                    } else {
                        this.child(
                            Button::new("open_new_window", "New Window")
                                .key_binding(KeyBinding::for_action_in(&menu::SecondaryConfirm, &focus_handle, cx))
                                .on_click(|_, window, cx| {
                                    window.dispatch_action(menu::SecondaryConfirm.boxed_clone(), cx);
                                }),
                        )
                        .child(
                            Button::new("open_here", "Open")
                                .key_binding(KeyBinding::for_action_in(&menu::Confirm, &focus_handle, cx))
                                .on_click(|_, window, cx| window.dispatch_action(menu::Confirm.boxed_clone(), cx)),
                        )
                    }
                })
                .child(Divider::vertical())
                .child(
                    PopoverMenu::new("actions-menu-popover")
                        .with_handle(self.actions_menu_handle.clone())
                        .anchor(gpui::Anchor::BottomRight)
                        .offset(gpui::Point { x: px(0.0), y: px(-2.0) })
                        .trigger(
                            Button::new("actions-trigger", "Actions")
                                .selected_style(ButtonStyle::Tinted(TintColor::Accent))
                                .key_binding(KeyBinding::for_action_in(&ToggleActionsMenu, &focus_handle, cx)),
                        )
                        .menu({
                            let focus_handle = focus_handle.clone();
                            let workspace_handle = self.workspace.clone();
                            let create_new_window = self.create_new_window;
                            let open_action = workspace::Open { create_new_window: Some(create_new_window) };
                            let show_add_to_workspace =
                                matches!(selected_entry, Some(ProjectPickerEntry::RecentProject(_)));

                            move |window, cx| {
                                Some(ContextMenu::build(window, cx, {
                                    let focus_handle = focus_handle.clone();
                                    let workspace_handle = workspace_handle.clone();
                                    let open_action = open_action.clone();
                                    move |menu, _, _| {
                                        menu.context(focus_handle)
                                            .when(show_add_to_workspace, |menu| {
                                                menu.action("Add Folder to this Project", AddToWorkspace.boxed_clone())
                                                    .separator()
                                            })
                                            .entry("Open Folders", Some(open_action.boxed_clone()), {
                                                let workspace_handle = workspace_handle.clone();
                                                move |window, cx| {
                                                    open_local_project(
                                                        workspace_handle.clone(),
                                                        create_new_window,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            })
                                    }
                                }))
                            }
                        }),
                )
                .into_any(),
        )
    }
}

// Compute the highlighted text for the name and path
pub(crate) fn highlights_for_path(
    path: &Path,
    match_positions: &[usize],
    path_start_offset: usize,
) -> (Option<HighlightedMatch>, HighlightedMatch) {
    let path_string = path.to_string_lossy();
    let path_text = path_string.to_string();
    let path_byte_len = path_text.len();
    // Get the subset of match highlight positions that line up with the given path.
    // Also adjusts them to start at the path start
    let path_positions = match_positions
        .iter()
        .copied()
        .skip_while(|position| *position < path_start_offset)
        .take_while(|position| *position < path_start_offset + path_byte_len)
        .map(|position| position - path_start_offset)
        .collect::<Vec<_>>();

    // Again subset the highlight positions to just those that line up with the file_name
    // again adjusted to the start of the file_name
    let file_name_text_and_positions = path.file_name().map(|file_name| {
        let file_name_text = file_name.to_string_lossy().into_owned();
        let file_name_start_byte = path_byte_len - file_name_text.len();
        let highlight_positions = path_positions
            .iter()
            .copied()
            .skip_while(|position| *position < file_name_start_byte)
            .take_while(|position| *position < file_name_start_byte + file_name_text.len())
            .map(|position| position - file_name_start_byte)
            .collect::<Vec<_>>();
        HighlightedMatch { text: file_name_text, highlight_positions, color: Color::Default }
    });

    (
        file_name_text_and_positions,
        HighlightedMatch { text: path_text, highlight_positions: path_positions, color: Color::Default },
    )
}

fn open_local_project(workspace: WeakEntity<Workspace>, create_new_window: bool, window: &mut Window, cx: &mut App) {
    use gpui::PathPromptOptions;
    use project::DirectoryLister;

    let Some(workspace) = workspace.upgrade() else {
        return;
    };

    let paths = workspace.update(cx, |workspace, cx| {
        workspace.prompt_for_open_path(
            PathPromptOptions { files: true, directories: true, multiple: true, prompt: None },
            DirectoryLister(workspace.project().clone()),
            window,
            cx,
        )
    });

    let workspace_window = window.window_handle().downcast::<Workspace>();
    window
        .spawn(cx, async move |cx| {
            let Some(paths) = paths.await.log_err().flatten() else {
                return;
            };
            if !create_new_window && let Some(handle) = workspace_window {
                if let Some(task) = handle
                    .update(cx, |workspace, window, cx| workspace.open_project(paths, OpenMode::Activate, window, cx))
                    .log_err()
                {
                    task.await.log_err();
                }
                return;
            }
            if let Some(task) = workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.open_workspace_for_paths(OpenMode::NewWindow, paths, window, cx)
                })
                .log_err()
            {
                task.await.log_err();
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::toggled_color;

    #[test]
    fn toggled_color_clears_the_current_color() {
        assert_eq!(toggled_color(None, 2), Some(2));
        assert_eq!(toggled_color(Some(4), 2), Some(2));
        assert_eq!(toggled_color(Some(2), 2), None);
    }
}
