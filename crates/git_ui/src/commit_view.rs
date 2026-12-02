use std::any::Any;
use std::any::TypeId;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Context as _;
use anyhow::Result;
use async_macos::yield_now;
use buffer_diff::BufferDiff;
use editor::Addon;
use editor::DiffViewStyle;
use editor::Editor;
use editor::EditorEvent;
use editor::HiddenDiffHunkRenderer;
use editor::SelectionEffects;
use editor::SplittableEditor;
use editor::actions::GoToHunk;
use editor::actions::GoToPreviousHunk;
use editor::scroll::Autoscroll;
use futures::StreamExt as _;
use futures::channel::oneshot;
use futures::stream;
use git::Oid;
use git::RepoPath;
use git::repository::CommitDetails;
use git::status::FileStatus;
use git::status::StatusCode;
use git::status::TrackedStatus;
use git_ui_core::notifications::show_error_toast;
use gpui::AnyView;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncWindowContext;
use gpui::Context;
use gpui::Entity;
use gpui::EntityId;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::PromptLevel;
use gpui::Render;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::div;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use icons::IconName;
use language::Buffer;
use language::Capability;
use language::DiskState;
use language::File;
use language::LanguageRegistry;
use language::WorktreeId;
use multi_buffer::BufferOffset;
use multi_buffer::EXCERPT_CONTEXT_LINES;
use multi_buffer::MultiBuffer;
use multi_buffer::PathKey;
use notifications::status_toast::StatusToast;
use path::rel_path::RelPath;
use project::Project;
use project::ProjectPath;
use project::git_store::CommitDiff;
use project::git_store::CommitFile;
use project::git_store::Repository;
use project::git_store::UnshallowState;
use rope::Point;
use rope::Rope;
use rustc_hash::FxHashMap;
use text::Buffer as TextBuffer;
use text::LineEnding;
use text::OffsetRangeExt as _;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonStyle;
use ui::Clickable as _;
use ui::Color;
use ui::ContextMenu;
use ui::ContextMenuEntry;
use ui::Disableable as _;
use ui::Divider;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::Tooltip;
use ui::h_flex;
use ui::v_flex;
use util::truncate_and_trailoff;
use workspace::Item;
use workspace::ItemHandle;
use workspace::ItemNavHistory;
use workspace::RevealInProjectPanel;
use workspace::Toast;
use workspace::ToolbarItemEvent;
use workspace::ToolbarItemLocation;
use workspace::ToolbarItemView;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::WorkspaceMode;
use workspace::item::ItemEvent;
use workspace::item::TabTooltipContent;
use workspace::notifications::NotificationId;
use workspace::notifications::NotifyTaskExt as _;
use workspace::pane::SaveIntent;
use workspace::searchable::SearchableItemHandle;

use crate::commit_details_panel::CommitDetailsEvent;
use crate::commit_details_panel::CommitDetailsPanel;
use crate::commit_details_panel::REVEAL_FILE_IN_PROJECT;
use crate::commit_details_panel::file_diff_stats;
use crate::revision_semantics::RevisionSemanticsProvider;
use crate::revision_semantics::project_file_path;
use crate::solo_diff_view::CommitFileSource;
use crate::solo_diff_view::SoloDiffView;

actions!(
    git,
    [
        pub ApplyCurrentStash,
        pub PopCurrentStash,
        pub DropCurrentStash,
    ]
);

pub(crate) fn init(workspace_actions: &mut WorkspaceActions) {
    workspace_actions.register_action(|workspace, _: &ApplyCurrentStash, window, cx| {
        CommitView::apply_stash(workspace, window, cx);
    });
    workspace_actions.register_action(|workspace, _: &DropCurrentStash, window, cx| {
        CommitView::remove_stash(workspace, window, cx);
    });
    workspace_actions.register_action(|workspace, _: &PopCurrentStash, window, cx| {
        CommitView::pop_stash(workspace, window, cx);
    });
}

pub(crate) struct CommitView {
    commit: CommitDetails,
    editor: Entity<SplittableEditor>,
    details: Entity<CommitDetailsPanel>,
    stash: Option<usize>,
    multibuffer: Entity<MultiBuffer>,
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    is_shallow_boundary: bool,
    file_filter: Option<RepoPath>,
    /// Go to definition and find references for the diff and its revision tabs.
    semantics_provider: Rc<RevisionSemanticsProvider>,
    /// Whether every file is built, or building stopped on an error.
    loaded: bool,
    /// Dropped once their file is built, or building has ended: see `file_ready`.
    file_waiters: Vec<(RepoPath, oneshot::Sender<()>)>,
    /// Scrolls to the selected file once it is built: see `follow_selection`.
    _follow_selection_task: Option<Task<()>>,
    _load_diff_task: Task<Result<()>>,
    _details_subscription: Subscription,
    _revision_subscriptions: Vec<Subscription>,
}

/// Keeps a commit view alive while one of its revision tabs is open, since the
/// revision's sidebar acts through it and it may not be open as a tab.
struct CommitViewOwner(Entity<CommitView>);

impl Addon for CommitViewOwner {
    fn to_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) struct GitBlob {
    pub(crate) path: RepoPath,
    pub(crate) worktree_id: WorktreeId,
    pub(crate) is_deleted: bool,
    pub(crate) is_binary: bool,
    pub(crate) display_name: String,
}

pub(crate) fn worktree_id_for_repo_path(
    repository: &Repository,
    project: &Project,
    path: &RepoPath,
    cx: &App,
) -> Option<WorktreeId> {
    repository
        .repo_path_to_project_path(path, cx)
        .map(|project_path| project_path.worktree_id)
        .or_else(|| {
            let (worktree, _) = project.find_worktree(&repository.work_directory_abs_path, cx)?;
            Some(worktree.read(cx).id())
        })
        .or_else(|| project.worktrees(cx).next().map(|worktree| worktree.read(cx).id()))
}

/// Opens the Git Graph Tab at a specific commit.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OpenAtCommit {
    pub(crate) sha: String,
    /// The commit's repository; the active repository when omitted.
    pub(crate) repo_id: Option<u64>,
}
gpui::action!(git_graph, OpenAtCommit, no_build);

pub(crate) fn fetch_unshallow(
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<()>> {
    if repository.read(cx).unshallow_state() != UnshallowState::Idle {
        return Task::ready(Ok(()));
    }
    let fetch = repository.update(cx, |repository, cx| repository.fetch_unshallow(cx));
    window.refresh();
    window.spawn(cx, async move |cx| {
        let result = match fetch.await {
            Ok(result) => result,
            Err(canceled) => Err(anyhow::Error::from(canceled)),
        };
        cx.update(|window, cx| {
            window.refresh();
            let Some(workspace) = workspace.upgrade() else {
                return Ok(());
            };
            match result {
                Ok(_) => {
                    workspace.update(cx, |workspace, cx| {
                        let toast = StatusToast::new("Fetched the missing commit history", cx, |this, _| {
                            this.icon(Icon::new(IconName::GitBranch).size(IconSize::Small).color(Color::Muted))
                        });
                        workspace.toggle_status_toast(toast, cx);
                    });
                    Ok(())
                }
                Err(error) => {
                    show_error_toast(workspace, "fetch --unshallow", error, cx);
                    Err(anyhow::anyhow!("git fetch --unshallow failed"))
                }
            }
        })?
    })
}

/// Opens the project file at `repo_path`, or shows a toast when the commit's
/// file is no longer in the project.
pub(crate) fn open_file_in_project(
    workspace: &WeakEntity<Workspace>,
    repository: &Entity<Repository>,
    repo_path: &RepoPath,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workspace) = workspace.upgrade() else {
        return;
    };
    let project_path = project_file_path(workspace.read(cx).project(), repository, repo_path, cx);
    workspace.update(cx, |workspace, cx| {
        if let Some(project_path) = project_path {
            workspace.open_path_preview(project_path, None, true, false, true, window, cx).detach_and_log_err(cx);
        } else {
            let message = project_file_not_found_message(repo_path);
            workspace.show_toast(Toast::new(NotificationId::unique::<ProjectFileNotFound>(), message), cx);
        }
    });
}

struct ProjectFileNotFound;

fn project_file_not_found_message(repo_path: &RepoPath) -> String {
    format!("{} is not in the project. It may have been moved or deleted.", repo_path.display())
}

/// The changed file a commit view shows once that file is built.
#[derive(Debug, PartialEq)]
enum InitialFile {
    /// Scroll the diff to the file, leaving focus in the sidebar when set.
    Scroll(RepoPath, bool),
    Revision(RepoPath),
    FileDiff(RepoPath),
}

impl InitialFile {
    const fn path(&self) -> &RepoPath {
        match self {
            InitialFile::Scroll(repo_path, _) | InitialFile::Revision(repo_path) | InitialFile::FileDiff(repo_path) => {
                repo_path
            }
        }
    }
}

/// How many changed files a commit view builds at once.
const FILE_LOAD_CONCURRENCY: usize = 8;

/// Indices of the `files` a commit view shows, limited to `filter`, with
/// `first` moved to the front so it is built before the rest.
fn file_load_order(files: &[CommitFile], filter: Option<&RepoPath>, first: Option<&RepoPath>) -> Vec<usize> {
    let mut order: Vec<usize> =
        (0..files.len()).filter(|&ix| filter.is_none_or(|filter| &files[ix].path == filter)).collect();
    if let Some(first) = first
        && let Some(position) = order.iter().position(|&ix| &files[ix].path == first)
    {
        let ix = order.remove(position);
        order.insert(0, ix);
    }
    order
}

/// One changed file of a commit, built and ready to insert into the diff.
struct LoadedCommitFile {
    repo_path: RepoPath,
    path_key: PathKey,
    buffer: Entity<Buffer>,
    buffer_diff: Entity<BufferDiff>,
    excerpt_ranges: Vec<Range<Point>>,
    status: FileStatus,
    is_binary: bool,
}

struct CommitDiffAddon {
    file_statuses: FxHashMap<text::BufferId, FileStatus>,
    commit_view: WeakEntity<CommitView>,
}

impl Addon for CommitDiffAddon {
    fn to_any(&self) -> &dyn Any {
        self
    }

    fn override_status_for_buffer_id(&self, buffer_id: text::BufferId, _cx: &App) -> Option<FileStatus> {
        self.file_statuses.get(&buffer_id).copied()
    }

    fn open_file_label(&self) -> Option<&'static str> {
        Some("Open Revision")
    }

    fn extend_buffer_header_context_menu(
        &self,
        menu: ContextMenu,
        buffer: &language::BufferSnapshot,
        _window: &mut Window,
        _cx: &mut App,
    ) -> ContextMenu {
        let repo_path = buffer.file().map(|file| RepoPath::from_rel_path(file.path()));
        menu.when_some(repo_path, |menu, repo_path| {
            let commit_view = self.commit_view.clone();
            menu.entry("Open File Diff", None, move |window, cx| {
                if let Some(commit_view) = commit_view.upgrade() {
                    CommitView::open_file_diff(&commit_view, &repo_path, false, window, cx);
                }
            })
        })
    }

    /// "Reveal File in Project" in place of the project tree entries, which act on the project file.
    fn buffer_header_reveal_entries(
        &self,
        buffer: &language::BufferSnapshot,
        _cx: &mut App,
    ) -> Option<Vec<ContextMenuEntry>> {
        let repo_path = buffer.file().map(|file| RepoPath::from_rel_path(file.path()));
        let commit_view = self.commit_view.clone();
        Some(
            repo_path
                .map(|repo_path| {
                    ContextMenuEntry::new(REVEAL_FILE_IN_PROJECT)
                        .action(Box::new(RevealInProjectPanel::default()))
                        .handler(move |window, cx| {
                            commit_view
                                .update(cx, |view, cx| view.reveal_file_in_project(&repo_path, window, cx))
                                .log_err();
                        })
                })
                .into_iter()
                .collect(),
        )
    }
}

const FILE_NAMESPACE_SORT_PREFIX: u64 = 1;

impl CommitView {
    pub(crate) fn open(
        commit_sha: String,
        repo: WeakEntity<Repository>,
        workspace: WeakEntity<Workspace>,
        stash: Option<usize>,
        file_filter: Option<RepoPath>,
        window: &Window,
        cx: &App,
    ) {
        Self::open_with_options(commit_sha, repo, workspace, stash, file_filter, false, None, None, window, cx);
    }

    /// Opens the commit view scrolled to `reveal_file` when given, at the top otherwise.
    pub(crate) fn open_revealing(
        commit_sha: String,
        repo: WeakEntity<Repository>,
        workspace: WeakEntity<Workspace>,
        reveal_file: Option<RepoPath>,
        window: &Window,
        cx: &App,
    ) {
        match reveal_file {
            Some(repo_path) => Self::open_at_file(commit_sha, repo, workspace, repo_path, false, None, window, cx),
            None => Self::open(commit_sha, repo, workspace, None, None, window, cx),
        }
    }

    /// Opens the commit view and scrolls to `repo_path` as soon as its diff is
    /// built, then focuses the diff, or the sidebar for `focus_sidebar`.
    /// `commit_diff` is the commit's already loaded diff, if any.
    pub(crate) fn open_at_file(
        commit_sha: String,
        repo: WeakEntity<Repository>,
        workspace: WeakEntity<Workspace>,
        repo_path: RepoPath,
        focus_sidebar: bool,
        commit_diff: Option<Arc<CommitDiff>>,
        window: &Window,
        cx: &App,
    ) {
        let initial_file = Some(InitialFile::Scroll(repo_path, focus_sidebar));
        CommitView::open_with_options(
            commit_sha,
            repo,
            workspace,
            None,
            None,
            false,
            initial_file,
            commit_diff,
            window,
            cx,
        );
    }

    /// Opens the commit view and `repo_path`'s revision tab as soon as its
    /// diff is built. `commit_diff` is the commit's already loaded diff, if any.
    pub(crate) fn open_revision(
        commit_sha: String,
        repo: WeakEntity<Repository>,
        workspace: WeakEntity<Workspace>,
        repo_path: RepoPath,
        commit_diff: Option<Arc<CommitDiff>>,
        window: &Window,
        cx: &App,
    ) {
        let initial_file = Some(InitialFile::Revision(repo_path));
        CommitView::open_with_options(
            commit_sha,
            repo,
            workspace,
            None,
            None,
            false,
            initial_file,
            commit_diff,
            window,
            cx,
        );
    }

    /// Opens the commit view and `repo_path`'s file diff as soon as its diff
    /// is built. `commit_diff` is the commit's already loaded diff, if any.
    pub(crate) fn open_file_diff_at(
        commit_sha: String,
        repo: WeakEntity<Repository>,
        workspace: WeakEntity<Workspace>,
        repo_path: RepoPath,
        commit_diff: Option<Arc<CommitDiff>>,
        window: &Window,
        cx: &App,
    ) {
        let initial_file = Some(InitialFile::FileDiff(repo_path));
        CommitView::open_with_options(
            commit_sha,
            repo,
            workspace,
            None,
            None,
            false,
            initial_file,
            commit_diff,
            window,
            cx,
        );
    }

    fn open_with_options(
        commit_sha: String,
        repo: WeakEntity<Repository>,
        workspace: WeakEntity<Workspace>,
        stash: Option<usize>,
        file_filter: Option<RepoPath>,
        ignore_shallow_boundary: bool,
        initial_file: Option<InitialFile>,
        loaded_diff: Option<Arc<CommitDiff>>,
        window: &Window,
        cx: &App,
    ) {
        window
            .spawn(cx, async move |cx| {
                let repo = repo.upgrade()?;
                // From the graph, a revision or file diff opens without the commit view's tab.
                let as_tab = !matches!(initial_file, Some(InitialFile::Revision(_) | InitialFile::FileDiff(_)));
                // A commit never changes, so the view built for it is shown
                // again. Loading past a shallow boundary builds another diff.
                let existing = if ignore_shallow_boundary {
                    None
                } else {
                    workspace
                        .read_with(cx, |workspace, cx| {
                            Self::find(workspace, &repo, &commit_sha, stash, file_filter.as_ref(), cx)
                        })
                        .ok()?
                };
                let commit_view = if let Some(commit_view) = existing {
                    commit_view
                } else {
                    let commit_details = repo.update(cx, |repo, cx| repo.show_commit(commit_sha.clone(), cx));
                    let commit_diff = match loaded_diff {
                        Some(diff) => Task::ready(Ok(diff)),
                        None => repo.update(cx, |repo, cx| {
                            let diff = repo.load_commit_diff(commit_sha.clone(), ignore_shallow_boundary, cx);
                            cx.background_spawn(async move { diff.await.map(Arc::new) })
                        }),
                    };
                    let (commit_diff, commit_details) = futures::join!(commit_diff, commit_details);
                    let commit_diff = commit_diff.log_err()?;
                    let commit_details = commit_details.log_err()?;
                    let first_file = initial_file.as_ref().map(|file| file.path().clone());
                    workspace
                        .update_in(cx, |workspace, window, cx| {
                            let project = workspace.project().clone();
                            let workspace_entity = cx.entity();
                            let workspace_handle = cx.weak_entity();
                            cx.new(|cx| {
                                CommitView::new(
                                    commit_details,
                                    commit_diff,
                                    repo,
                                    project,
                                    workspace_entity,
                                    workspace_handle,
                                    stash,
                                    file_filter,
                                    first_file,
                                    window,
                                    cx,
                                )
                            })
                        })
                        .log_err()?
                };
                workspace
                    .update_in(cx, |workspace, window, cx| {
                        if as_tab {
                            Self::show_tab(&commit_view, workspace, window, cx);
                        }
                        workspace.set_mode(WorkspaceMode::GitHistory, window, cx);
                    })
                    .log_err()?;
                // A view without a tab is held here until the file's tab holds
                // it, so it is released when no tab opens (e.g. a binary file).
                if let Some(initial_file) = initial_file {
                    let ready = commit_view.update(cx, |view, cx| view.file_ready(initial_file.path(), cx));
                    ready.await.ok();
                    cx.update(|window, cx| Self::show_file(&commit_view, &initial_file, window, cx)).log_err()?;
                }
                Some(())
            })
            .detach();
    }

    /// The view already built for this commit, whether it has a tab or is
    /// only held by its revision and file diff tabs.
    fn find(
        workspace: &Workspace,
        repository: &Entity<Repository>,
        sha: &str,
        stash: Option<usize>,
        file_filter: Option<&RepoPath>,
        cx: &App,
    ) -> Option<Entity<Self>> {
        workspace.git_history_panes().into_iter().flat_map(|pane| pane.read(cx).items()).find_map(|item| {
            let commit_view = item
                .downcast::<CommitView>()
                .or_else(|| item.downcast::<Editor>()?.read(cx).addon::<CommitViewOwner>().map(|owner| owner.0.clone()))
                .or_else(|| item.downcast::<SoloDiffView>()?.read(cx).commit_view()?.clone().downcast().ok())?;
            let view = commit_view.read(cx);
            (view.repository == *repository
                && view.commit.sha.as_ref() == sha
                && view.stash == stash
                && view.file_filter.as_ref() == file_filter)
                .then_some(commit_view)
        })
    }

    /// Brings the view's tab forward. A view without a tab gets one: in place
    /// of another view of the same commit (e.g. its diff up to a shallow
    /// boundary), else in the active history pane.
    fn show_tab(this: &Entity<Self>, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if let Some(pane) = workspace.pane_for_item_id(this.entity_id()) {
            workspace.set_active_git_history_pane(&pane, window, cx);
            pane.update(cx, |pane, cx| {
                if let Some(ix) = pane.index_for_item(this) {
                    pane.activate_item(ix, true, true, window, cx);
                }
            });
            return;
        }
        let sha = this.read(cx).commit.sha.clone();
        let replaced = workspace.git_history_panes().into_iter().find_map(|pane| {
            let commit_view =
                pane.read(cx).items_of_type::<CommitView>().find(|view| view.read(cx).commit.sha == sha)?;
            Some((pane.clone(), commit_view))
        });
        let pane = replaced.as_ref().map_or_else(|| workspace.git_history_pane().clone(), |(pane, _)| pane.clone());
        workspace.set_active_git_history_pane(&pane, window, cx);
        pane.update(cx, |pane, cx| {
            let ix = replaced.and_then(|(_, replaced)| {
                let ix = pane.index_for_item(&replaced)?;
                pane.remove_item(replaced.item_id(), false, false, window, cx);
                Some(ix)
            });
            pane.add_item(Box::new(this.clone()), true, true, ix, window, cx);
        });
    }

    fn new(
        commit: CommitDetails,
        commit_diff: Arc<CommitDiff>,
        repository: Entity<Repository>,
        project: Entity<Project>,
        workspace_entity: Entity<Workspace>,
        workspace: WeakEntity<Workspace>,
        stash: Option<usize>,
        file_filter: Option<RepoPath>,
        first_file: Option<RepoPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let language_registry = Arc::clone(project.read(cx).languages());
        let is_shallow_boundary = commit_diff.is_shallow_boundary;
        let multibuffer = cx.new(|cx| {
            let mut multibuffer = MultiBuffer::new(Capability::ReadOnly);
            multibuffer.set_all_diff_hunks_expanded(cx);
            multibuffer
        });

        let details = cx.new(|cx| {
            let mut details = CommitDetailsPanel::new(Some(Arc::clone(&language_registry)), cx);
            if let Ok(sha) = commit.sha.parse::<Oid>() {
                details.set_commit(&repository, sha, Vec::new(), gpui::Hsla::default(), cx);
                details.set_diff(Arc::clone(&commit_diff), cx);
            }
            details
        });
        // Not `subscribe_in`: a click in the sidebar opens and activates tabs,
        // which reads this view, so it can't be being updated meanwhile.
        let this = cx.weak_entity();
        let details_subscription = window.subscribe(&details, cx, move |_, event, window, cx| {
            if let Some(this) = this.upgrade() {
                Self::handle_details_event(&this, event, window, cx);
            }
        });
        let workspace_subscription = cx.subscribe_in(&workspace_entity, window, |view, _, event, window, cx| {
            if let workspace::Event::GitHistoryItemAdded { item } = event
                && let Some(editor) = item.downcast::<Editor>()
            {
                view.adopt_revision_editor(&editor, window, cx);
            }
        });

        let semantics_provider = Rc::new(RevisionSemanticsProvider::new(project.downgrade(), repository.downgrade()));
        let commit_view = cx.weak_entity();
        let editor = cx.new(|cx| {
            let mut editor = SplittableEditor::new(
                DiffViewStyle::global(cx),
                multibuffer.clone(),
                project.clone(),
                workspace_entity.clone(),
                window,
                cx,
            );
            editor.set_search_docked(true);
            editor.set_diff_hunk_renderer(Some(Arc::new(HiddenDiffHunkRenderer)), cx);
            editor.rhs_editor().update(cx, |editor, _cx| {
                editor.register_addon(CommitDiffAddon { file_statuses: FxHashMap::default(), commit_view });
                editor.set_semantics_provider(Some(Rc::<RevisionSemanticsProvider>::clone(&semantics_provider)));
            });

            editor
        });
        let commit_sha = Arc::<str>::from(commit.sha.as_ref());

        let repository_clone = repository.clone();
        let project_clone = project.clone();
        let file_filter_clone = file_filter.clone();

        // Files are built concurrently, the requested file first, and each is
        // shown as soon as it is ready so that file does not wait for the
        // rest of the commit.
        let load_diff_task = cx.spawn_in(window, async move |this, cx| {
            let result = async {
                let short_sha = commit_sha.get(0..git::SHORT_SHA_LENGTH).unwrap_or(&commit_sha);
                let order = file_load_order(&commit_diff.files, file_filter_clone.as_ref(), first_file.as_ref());
                let file_cx = cx.clone();
                let mut loaded_files = stream::iter(order)
                    .map(|ix| {
                        load_commit_file(
                            &commit_diff.files[ix],
                            short_sha,
                            &repository_clone,
                            &project_clone,
                            &language_registry,
                            file_cx.clone(),
                        )
                    })
                    .buffered(FILE_LOAD_CONCURRENCY);

                while let Some(file) = loaded_files.next().await {
                    let file = file?;
                    let buffer_id = cx.update(|_, cx| file.buffer.read(cx).buffer_id())?;
                    this.update(cx, |this, cx| {
                        this.editor.update(cx, |editor, cx| {
                            editor.rhs_editor().update(cx, |editor, _cx| {
                                if let Some(addon) = editor.addon_mut::<CommitDiffAddon>() {
                                    addon.file_statuses.insert(buffer_id, file.status);
                                }
                            });
                        });
                    })?;

                    // Batch the insertion of excerpts and yield between batches, to avoid blocking the main thread when a single file has many hunks.
                    const EXCERPT_BATCH_SIZE: usize = 10;
                    let total = file.excerpt_ranges.len();
                    let mut batch_end = 0;
                    while batch_end < total {
                        let is_first_batch = batch_end == 0;
                        batch_end = (batch_end + EXCERPT_BATCH_SIZE).min(total);
                        let ranges = file.excerpt_ranges[..batch_end].to_vec();
                        this.update_in(cx, |this, window, cx| {
                            this.editor.update(cx, |editor, cx| {
                                editor.update_excerpts_for_path(
                                    file.path_key.clone(),
                                    file.buffer.clone(),
                                    ranges,
                                    EXCERPT_CONTEXT_LINES,
                                    file.buffer_diff.clone(),
                                    cx,
                                );
                                if is_first_batch && editor.diff_view_style() == DiffViewStyle::Split {
                                    editor.split(window, cx);
                                }
                            });
                        })?;
                        if batch_end < total {
                            yield_now().await;
                        }
                    }

                    this.update(cx, |this, cx| {
                        if file.is_binary {
                            this.editor.update(cx, |editor, cx| {
                                editor.rhs_editor().update(cx, |editor, cx| editor.fold_buffers([buffer_id], cx));
                            });
                        }
                        this.file_waiters.retain(|(repo_path, _)| repo_path != &file.repo_path);
                    })?;
                }

                anyhow::Ok(())
            }
            .await;
            this.update(cx, |this, _| {
                this.loaded = true;
                this.file_waiters.clear();
            })?;
            result
        });

        Self {
            commit,
            editor,
            details,
            multibuffer,
            stash,
            repository,
            workspace,
            is_shallow_boundary,
            file_filter,
            semantics_provider,
            loaded: false,
            file_waiters: Vec::new(),
            _follow_selection_task: None,
            _load_diff_task: load_diff_task,
            _details_subscription: details_subscription,
            _revision_subscriptions: vec![workspace_subscription],
        }
    }

    fn render_shallow_boundary_notice(&self, cx: &App) -> impl IntoElement {
        let commit_sha = self.commit.sha.to_string();
        let repository = self.repository.clone();
        let workspace = self.workspace.clone();
        let stash = self.stash;
        let file_filter = self.file_filter.clone();
        let unshallow_state = self.repository.read(cx).unshallow_state();
        let can_fetch = unshallow_state != UnshallowState::Unshallowed;
        let fetch_in_flight = unshallow_state == UnshallowState::InProgress;
        v_flex()
            .flex_grow(1.)
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                Label::new("This commit is at the boundary of a shallow clone.")
                    .color(Color::Muted),
            )
            .child(
                Label::new(
                    "Its parent history was not fetched, so the changes it introduced cannot be shown.",
                )
                .color(Color::Muted),
            )
            .child(
                h_flex()
                    .gap_2()
                    .when(can_fetch, |this| {
                        let commit_sha = commit_sha.clone();
                        let repository = repository.clone();
                        let workspace = workspace.clone();
                        let file_filter = file_filter.clone();
                        this.child(
                            Button::new(
                                "fetch-unshallow",
                                if fetch_in_flight {
                                    "Fetching…"
                                } else {
                                    "Fetch Missing History"
                                },
                            )
                                .style(ButtonStyle::Filled)
                                .disabled(fetch_in_flight)
                                .tooltip(Tooltip::text(
                                    "Run `git fetch --unshallow` to download the full history, then show this commit's changes.",
                                ))
                                .on_click(move |_, window, cx| {
                                    let fetch = fetch_unshallow(
                                        repository.clone(),
                                        workspace.clone(),
                                        window,
                                        cx,
                                    );
                                    let commit_sha = commit_sha.clone();
                                    let repository = repository.downgrade();
                                    let workspace = workspace.clone();
                                    let file_filter = file_filter.clone();
                                    window
                                        .spawn(cx, async move |cx| {
                                            fetch.await?;
                                            cx.update(|window, cx| {
                                                Self::open_with_options(
                                                    commit_sha,
                                                    repository,
                                                    workspace,
                                                    stash,
                                                    file_filter,
                                                    false,
                                                    None,
                                                    None,
                                                    window,
                                                    cx,
                                                );
                                            })
                                        })
                                        .detach_and_log_err(cx);
                                }),
                        )
                    })
                    .child(
                        Button::new(
                            "load-shallow-snapshot",
                            if file_filter.is_some() {
                                "Load File Snapshot"
                            } else {
                                "Load Full Snapshot"
                            },
                        )
                            .style(ButtonStyle::Outlined)
                            .tooltip(Tooltip::text(if file_filter.is_some() {
                                "Show this file's full contents at this commit as added."
                            } else {
                                "Show every file at this commit as added. This can be slow in large repositories."
                            }))
                            .on_click(move |_, window, cx| {
                                Self::open_with_options(
                                    commit_sha.clone(),
                                    repository.downgrade(),
                                    workspace.clone(),
                                    stash,
                                    file_filter.clone(),
                                    true,
                                    None,
                                    None,
                                    window,
                                    cx,
                                );
                            }),
                    ),
            )
    }

    /// Gives a tab showing one of this commit's file revisions the commit's
    /// sidebar, revealing that file whenever the tab is focused, and the
    /// diff's go to definition through the file's current version.
    fn adopt_revision_editor(&mut self, editor: &Entity<Editor>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.revision_buffer(editor, cx) else {
            return;
        };
        let Some(file) = buffer.read(cx).file() else {
            return;
        };
        let repo_path = RepoPath::from_rel_path(file.path());
        let provider = Rc::clone(&self.semantics_provider);
        let owner = cx.entity();
        editor.update(cx, |editor, _| {
            editor.set_side_card(Some(self.details.clone().into()));
            editor.set_semantics_provider(Some(provider));
            editor.register_addon(CommitViewOwner(owner));
        });
        self.details.update(cx, |details, cx| details.reveal_file(&repo_path, cx));
        let focus_handle = editor.read(cx).focus_handle(cx);
        self._revision_subscriptions.push(cx.on_focus_in(&focus_handle, window, move |this, _, cx| {
            this.details.update(cx, |details, cx| details.reveal_file(&repo_path, cx));
        }));
    }

    /// The buffer of `editor` when it shows one of this commit's file revisions.
    fn revision_buffer(&self, editor: &Entity<Editor>, cx: &App) -> Option<Entity<Buffer>> {
        let buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
        self.multibuffer.read(cx).buffer(buffer.read(cx).buffer_id())
    }

    /// The buffer of `repo_path` at this commit, once that file is built.
    fn file_buffer(&self, repo_path: &RepoPath, cx: &App) -> Option<Entity<Buffer>> {
        self.multibuffer
            .read(cx)
            .all_buffers_iter()
            .find(|buffer| buffer.read(cx).file().is_some_and(|file| file.path() == repo_path.as_ref()))
    }

    /// Resolves, with an error, once `repo_path` is in the diff or building
    /// has ended without it.
    fn file_ready(&mut self, repo_path: &RepoPath, cx: &App) -> oneshot::Receiver<()> {
        let (waiter, ready) = oneshot::channel();
        if !self.loaded && self.file_buffer(repo_path, cx).is_none() {
            self.file_waiters.push((repo_path.clone(), waiter));
        }
        ready
    }

    /// Whether the active history tab is another tab showing this commit's
    /// sidebar: one of its file revisions, or a preview of one.
    fn is_sidebar_beside_other_tab(this: &Entity<Self>, cx: &App) -> bool {
        let view = this.read(cx);
        let Some(workspace) = view.workspace.upgrade() else {
            return false;
        };
        let Some(active_item) = workspace.read(cx).git_history_pane().read(cx).active_item() else {
            return false;
        };
        shows_sidebar_beside_other_tab(
            active_item.item_id(),
            active_item.side_card(cx).map(|side_card| side_card.entity_id()),
            this.entity_id(),
            view.details.entity_id(),
        )
    }

    /// Whether the active history tab is a file diff of this commit, so a
    /// click on a changed file keeps showing file diffs.
    fn is_file_diff_active(&self, cx: &App) -> bool {
        let Some(workspace) = self.workspace.upgrade() else {
            return false;
        };
        let active_item = workspace.read(cx).git_history_pane().read(cx).active_item();
        active_item
            .and_then(|item| item.downcast::<SoloDiffView>())
            .is_some_and(|view| view.read(cx).commit_sha() == Some(self.commit.sha.as_ref()))
    }

    // The functions below open and activate tabs, which reads this view and
    // updates the workspace. So they take the view's handle and run with
    // neither being updated, instead of deferring the tab work.

    fn handle_details_event(this: &Entity<Self>, event: &CommitDetailsEvent, window: &mut Window, cx: &mut App) {
        let reveal = |repo_path: &RepoPath, cx: &mut App| {
            let details = this.read(cx).details.clone();
            details.update(cx, |details, cx| details.reveal_file(repo_path, cx));
        };
        match event {
            CommitDetailsEvent::OpenFile(repo_path) => {
                let focus_sidebar = true;
                reveal(repo_path, cx);
                if this.read(cx).is_file_diff_active(cx) {
                    Self::open_file_diff(this, repo_path, focus_sidebar, window, cx);
                } else if Self::is_sidebar_beside_other_tab(this, cx) {
                    Self::open_file_revision(this, repo_path, focus_sidebar, window, cx);
                } else {
                    Self::scroll_to_file(this, repo_path, focus_sidebar, window, cx);
                }
            }
            // Arrowing through the files moves the diff along, as the git panel
            // does. A revision or file diff tab stays until a file is opened.
            CommitDetailsEvent::SelectFile(repo_path) => {
                Self::follow_selection(this, repo_path, window, cx);
            }
            CommitDetailsEvent::OpenRevision(repo_path) => {
                reveal(repo_path, cx);
                Self::open_file_revision(this, repo_path, false, window, cx);
            }
            CommitDetailsEvent::OpenFileDiff(repo_path) => {
                reveal(repo_path, cx);
                Self::open_file_diff(this, repo_path, false, window, cx);
            }
            CommitDetailsEvent::OpenDiff(repo_path) => {
                reveal(repo_path, cx);
                Self::scroll_to_file(this, repo_path, false, window, cx);
            }
            CommitDetailsEvent::RevealFileInProject(repo_path) => {
                let view = this.read(cx);
                let (workspace, repository) = (view.workspace.clone(), view.repository.clone());
                open_file_in_project(&workspace, &repository, repo_path, window, cx);
            }
            CommitDetailsEvent::DeployRefMenu { .. } => {}
        }
    }

    /// Whether the diff follows the sidebar's selection: not while a revision
    /// or file diff tab is in front.
    fn follows_selection(this: &Entity<Self>, cx: &App) -> bool {
        !this.read(cx).is_file_diff_active(cx) && !Self::is_sidebar_beside_other_tab(this, cx)
    }

    /// Scrolls the diff to `repo_path` as it is selected in the sidebar. A
    /// file not built yet is scrolled to once it is, if it is still the
    /// selection of the focused sidebar; a newer selection replaces the wait.
    fn follow_selection(this: &Entity<Self>, repo_path: &RepoPath, window: &mut Window, cx: &mut App) {
        if !Self::follows_selection(this, cx) {
            return;
        }
        let view = this.read(cx);
        let task = if view.loaded || view.file_buffer(repo_path, cx).is_some() {
            Self::scroll_to_file(this, repo_path, true, window, cx);
            None
        } else {
            let ready = this.update(cx, |view, cx| view.file_ready(repo_path, cx));
            let (this, repo_path) = (this.downgrade(), repo_path.clone());
            Some(window.spawn(cx, async move |cx| {
                ready.await.ok();
                cx.update(|window, cx| {
                    let Some(this) = this.upgrade() else {
                        return;
                    };
                    let details = this.read(cx).details.read(cx);
                    if details.selected_path() == Some(&repo_path)
                        && details.focus_handle(cx).is_focused(window)
                        && Self::follows_selection(&this, cx)
                    {
                        Self::scroll_to_file(&this, &repo_path, true, window, cx);
                    }
                })
                .ok();
            }))
        };
        this.update(cx, |view, _| view._follow_selection_task = task);
    }

    /// Shows `file` as it was asked for when the view was opened. Nothing
    /// opens for a file the commit does not have.
    fn show_file(this: &Entity<Self>, file: &InitialFile, window: &mut Window, cx: &mut App) {
        let details = this.read(cx).details.clone();
        details.update(cx, |details, cx| details.reveal_file(file.path(), cx));
        match file {
            InitialFile::Scroll(repo_path, focus_sidebar) => {
                Self::scroll_to_file(this, repo_path, *focus_sidebar, window, cx);
            }
            InitialFile::Revision(repo_path) => Self::open_file_revision(this, repo_path, false, window, cx),
            InitialFile::FileDiff(repo_path) => Self::open_file_diff(this, repo_path, false, window, cx),
        }
    }

    /// Opens `repo_path` at this commit as a solo diff against its parent,
    /// showing the whole file, in the pane holding this commit view. Reuses
    /// the file's buffer and diff, so that file has to be built.
    /// Focus goes to the file diff, or stays in the sidebar for `focus_sidebar`.
    fn open_file_diff(
        this: &Entity<Self>,
        repo_path: &RepoPath,
        focus_sidebar: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = this.read(cx);
        let Some(buffer) = view.file_buffer(repo_path, cx) else {
            return;
        };
        let Some(diff) = view.multibuffer.read(cx).diff_for(buffer.read(cx).buffer_id()) else {
            return;
        };
        let Some(workspace) = view.workspace.upgrade() else {
            return;
        };
        let diff_stat = view
            .details
            .read(cx)
            .diff()
            .and_then(|commit_diff| commit_diff.files.iter().find(|file| &file.path == repo_path).map(file_diff_stats))
            .unwrap_or_default();
        let source = CommitFileSource {
            sha: view.commit.sha.clone(),
            details: view.details.clone(),
            diff_stat,
            commit_view: this.clone().into(),
        };
        let sidebar_focus = focus_sidebar.then(|| view.details.focus_handle(cx));
        let pane = workspace
            .read(cx)
            .pane_for_item_id(this.entity_id())
            .unwrap_or_else(|| workspace.read(cx).git_history_pane().clone());
        let repository = view.repository.clone();
        let semantics_provider = Rc::<RevisionSemanticsProvider>::clone(&view.semantics_provider);
        let file_diff = SoloDiffView::open_or_focus_commit_file(
            source,
            repository,
            repo_path.clone(),
            buffer,
            diff,
            semantics_provider,
            pane,
            workspace,
            window,
            cx,
        );
        window.focus(&sidebar_focus.unwrap_or_else(|| file_diff.focus_handle(cx)), cx);
    }

    /// Moves the diff's cursor to `repo_path`, scrolls its header to the top
    /// and brings the commit view's tab forward (the click may come from the
    /// sidebar of a revision in front of it, or of one opened without it).
    /// The scroll is anchored inside the file, so files inserted above it
    /// while the diff is still loading don't push it out of view. Focus goes
    /// to the diff, or stays in the sidebar for `focus_sidebar`.
    fn scroll_to_file(
        this: &Entity<Self>,
        repo_path: &RepoPath,
        focus_sidebar: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = this.read(cx);
        let path_key = PathKey::with_sort_prefix(FILE_NAMESPACE_SORT_PREFIX, Arc::clone(repo_path.as_ref()));
        let Some(position) = view.multibuffer.read(cx).location_for_path(&path_key, cx) else {
            return;
        };
        let Some(workspace) = view.workspace.upgrade() else {
            return;
        };
        let focus_handle = if focus_sidebar {
            view.details.focus_handle(cx)
        } else {
            view.editor.read(cx).rhs_editor().read(cx).focus_handle(cx)
        };
        let editor = view.editor.clone();
        editor.update(cx, |editor, cx| {
            editor.rhs_editor().update(cx, |editor, cx| {
                editor.change_selections(SelectionEffects::no_scroll(), window, cx, |s| {
                    s.select_ranges([position..position]);
                });
            });
            editor.scroll_to_path(&path_key, window, cx);
        });
        workspace.update(cx, |workspace, cx| Self::show_tab(this, workspace, window, cx));
        window.focus(&focus_handle, cx);
    }

    /// Opens `repo_path`'s revision tab at its first hunk, moving the diff's
    /// cursor there too. Nothing opens for a binary file. Focus goes to the
    /// revision, or stays in the sidebar for `focus_sidebar`.
    fn open_file_revision(
        this: &Entity<Self>,
        repo_path: &RepoPath,
        focus_sidebar: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = this.read(cx);
        let path_key = PathKey::with_sort_prefix(FILE_NAMESPACE_SORT_PREFIX, Arc::clone(repo_path.as_ref()));
        let multibuffer = view.multibuffer.read(cx);
        let Some(position) = multibuffer.location_for_path(&path_key, cx) else {
            return;
        };
        let Some((buffer, point)) = multibuffer.point_to_buffer_point(position, cx) else {
            return;
        };
        if !buffer.read(cx).file().is_some_and(|file| file.can_open()) {
            return;
        }
        let Some(workspace) = view.workspace.upgrade() else {
            return;
        };
        let offset = BufferOffset(buffer.read(cx).point_to_offset(point));
        let sidebar_focus = focus_sidebar.then(|| view.details.focus_handle(cx));
        let editor = view.editor.read(cx).rhs_editor().clone();
        editor.update(cx, |editor, cx| {
            editor.change_selections(SelectionEffects::scroll(Autoscroll::focused()), window, cx, |s| {
                s.select_ranges([position..position]);
            });
        });
        // The tab is given this commit's sidebar as the workspace reports it added.
        workspace.update(cx, |workspace, cx| {
            let pane = workspace.active_pane().clone();
            Editor::open_buffer_in_workspace(workspace, buffer, vec![offset..offset], None, false, &pane, window, cx);
        });
        if let Some(sidebar_focus) = sidebar_focus {
            window.focus(&sidebar_focus, cx);
        }
    }

    fn reveal_file_in_project(&self, repo_path: &RepoPath, window: &mut Window, cx: &mut Context<Self>) {
        open_file_in_project(&self.workspace, &self.repository, repo_path, window, cx);
    }

    /// `RevealInProjectPanel` (cmd-shift-e) in the diff: the cursor's file, as in an editor.
    fn reveal_in_project_panel(&mut self, _: &RevealInProjectPanel, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.editor.read(cx).active_rhs_buffer(cx).and_then(|buffer| buffer.read(cx).file().cloned())
        else {
            return;
        };
        self.reveal_file_in_project(&RepoPath::from_rel_path(file.path()), window, cx);
    }

    fn apply_stash(workspace: &Workspace, window: &mut Window, cx: &mut App) {
        Self::stash_action(
            workspace,
            "Apply",
            window,
            cx,
            async move |repository, sha, stash, commit_view, workspace, cx| {
                let result = repository.update(cx, |repo, cx| {
                    if !stash_matches_index(sha, stash, repo) {
                        return Err(anyhow::anyhow!("Stash has changed, not applying"));
                    }
                    Ok(repo.stash_apply(Some(stash), cx))
                });

                match result {
                    Ok(task) => task.await?,
                    Err(err) => {
                        Self::close_commit_view(commit_view, workspace, cx).await?;
                        return Err(err);
                    }
                }
                Self::close_commit_view(commit_view, workspace, cx).await?;
                anyhow::Ok(())
            },
        );
    }

    fn pop_stash(workspace: &Workspace, window: &mut Window, cx: &mut App) {
        Self::stash_action(
            workspace,
            "Pop",
            window,
            cx,
            async move |repository, sha, stash, commit_view, workspace, cx| {
                let result = repository.update(cx, |repo, cx| {
                    if !stash_matches_index(sha, stash, repo) {
                        return Err(anyhow::anyhow!("Stash has changed, pop aborted"));
                    }
                    Ok(repo.stash_pop(Some(stash), cx))
                });

                match result {
                    Ok(task) => task.await?,
                    Err(err) => {
                        Self::close_commit_view(commit_view, workspace, cx).await?;
                        return Err(err);
                    }
                }
                Self::close_commit_view(commit_view, workspace, cx).await?;
                anyhow::Ok(())
            },
        );
    }

    fn remove_stash(workspace: &Workspace, window: &mut Window, cx: &mut App) {
        Self::stash_action(
            workspace,
            "Drop",
            window,
            cx,
            async move |repository, sha, stash, commit_view, workspace, cx| {
                let result = repository.update(cx, |repo, cx| {
                    if !stash_matches_index(sha, stash, repo) {
                        return Err(anyhow::anyhow!("Stash has changed, drop aborted"));
                    }
                    Ok(repo.stash_drop(Some(stash), cx))
                });

                match result {
                    Ok(task) => task.await??,
                    Err(err) => {
                        Self::close_commit_view(commit_view, workspace, cx).await?;
                        return Err(err);
                    }
                }
                Self::close_commit_view(commit_view, workspace, cx).await?;
                anyhow::Ok(())
            },
        );
    }

    fn stash_action<AsyncFn>(
        workspace: &Workspace,
        str_action: &str,
        window: &mut Window,
        cx: &mut App,
        callback: AsyncFn,
    ) where
        AsyncFn: AsyncFnOnce(
                Entity<Repository>,
                &SharedString,
                usize,
                Entity<CommitView>,
                WeakEntity<Workspace>,
                &mut AsyncWindowContext,
            ) -> Result<()>
            + 'static,
    {
        let Some(commit_view) =
            workspace.git_history_pane().read(cx).active_item().and_then(|item| item.downcast::<CommitView>())
        else {
            return;
        };
        let Some(stash) = commit_view.read(cx).stash else {
            return;
        };
        let sha = commit_view.read(cx).commit.sha.clone();
        let answer = window.prompt(
            PromptLevel::Info,
            &format!("{str_action} stash@{{{stash}}}?"),
            None,
            &[str_action, "Cancel"],
        );

        let workspace_weak = workspace.weak_handle();
        let commit_view_entity = commit_view;

        window
            .spawn(cx, async move |cx| {
                if answer.await != Ok(0) {
                    return anyhow::Ok(());
                }

                let Some(workspace) = workspace_weak.upgrade() else {
                    return Ok(());
                };

                let repo = workspace.update(cx, |workspace, cx| workspace.project().read(cx).active_repository(cx));

                let Some(repo) = repo else {
                    return Ok(());
                };

                callback(repo, &sha, stash, commit_view_entity, workspace_weak, cx).await?;
                anyhow::Ok(())
            })
            .detach_and_notify_err(workspace.weak_handle(), window, cx);
    }

    async fn close_commit_view(
        commit_view: Entity<CommitView>,
        workspace: WeakEntity<Workspace>,
        cx: &mut AsyncWindowContext,
    ) -> Result<()> {
        workspace
            .update_in(cx, |workspace, window, cx| {
                let commit_view_id = commit_view.entity_id();
                let pane = workspace
                    .git_history_panes()
                    .into_iter()
                    .find(|pane| pane.read(cx).items().any(|item| item.item_id() == commit_view_id))
                    .unwrap_or_else(|| workspace.git_history_pane())
                    .clone();
                pane.update(cx, |pane, cx| pane.close_item_by_id(commit_view_id, SaveIntent::Skip, window, cx))
            })?
            .await?;
        anyhow::Ok(())
    }
}

impl File for GitBlob {
    fn as_local(&self) -> Option<&dyn language::LocalFile> {
        None
    }

    fn disk_state(&self) -> DiskState {
        DiskState::Historic { was_deleted: self.is_deleted }
    }

    fn path(&self) -> &Arc<RelPath> {
        self.path.as_ref()
    }

    fn full_path(&self, _: &App) -> PathBuf {
        self.path.as_std_path().to_path_buf()
    }

    fn file_name<'a>(&'a self, _: &'a App) -> &'a str {
        self.display_name.as_ref()
    }

    fn worktree_id(&self, _: &App) -> WorktreeId {
        self.worktree_id
    }

    fn can_open(&self) -> bool {
        !self.is_binary
    }
}

/// Builds `file`'s buffer, its diff against the parent commit and the ranges
/// of its hunks.
async fn load_commit_file(
    file: &CommitFile,
    short_sha: &str,
    repository: &Entity<Repository>,
    project: &Entity<Project>,
    language_registry: &Arc<LanguageRegistry>,
    mut cx: AsyncWindowContext,
) -> Result<LoadedCommitFile> {
    let is_binary = file.is_binary;
    let new_text =
        if is_binary { "(binary file not shown)".to_owned() } else { file.new_text.clone().unwrap_or_default() };
    let old_text = if is_binary { None } else { file.old_text.clone() };
    let worktree_id = repository
        .read_with(&cx, |repository, cx| worktree_id_for_repo_path(repository, project.read(cx), &file.path, cx))
        .context("project has no worktrees")?;
    let file_name = file.path.file_name().map_or_else(|| file.path.display().to_owned(), |name| name.to_owned());
    let blob = Arc::new(GitBlob {
        path: file.path.clone(),
        is_deleted: file.new_text.is_none(),
        is_binary,
        worktree_id,
        display_name: format!("{short_sha} - {file_name}"),
    }) as Arc<dyn File>;

    let buffer = build_buffer(new_text, blob, language_registry, &mut cx).await?;
    let buffer_diff = if is_binary {
        cx.update(|_, cx| {
            let snapshot = buffer.read(cx).snapshot();
            cx.new(|cx| {
                BufferDiff::new_unchanged(
                    &snapshot,
                    snapshot.language().cloned(),
                    Some(Arc::clone(language_registry)),
                    cx,
                )
            })
        })?
    } else {
        build_buffer_diff(old_text, &buffer, language_registry, &mut cx).await?
    };

    let (path_key, excerpt_ranges) = cx.update(|_, cx| {
        let snapshot = buffer.read(cx).snapshot();
        let path_key = PathKey::with_sort_prefix(FILE_NAMESPACE_SORT_PREFIX, Arc::clone(file.path.as_ref()));
        let full_range = vec![Point::zero()..snapshot.max_point()];
        let excerpt_ranges = if is_binary {
            full_range
        } else {
            let diff_snapshot = buffer_diff.read(cx).snapshot(cx);
            let mut hunks = diff_snapshot.hunks(&snapshot).peekable();
            if hunks.peek().is_none() {
                full_range
            } else {
                hunks.map(|hunk| hunk.buffer_range.to_point(&snapshot)).collect()
            }
        };
        (path_key, excerpt_ranges)
    })?;

    let status_code = match (&file.old_text, &file.new_text) {
        (None, _) => StatusCode::Added,
        (_, None) => StatusCode::Deleted,
        _ => StatusCode::Modified,
    };
    let status =
        FileStatus::Tracked(TrackedStatus { index_status: status_code, worktree_status: StatusCode::Unmodified });

    Ok(LoadedCommitFile {
        repo_path: file.path.clone(),
        path_key,
        buffer,
        buffer_diff,
        excerpt_ranges,
        status,
        is_binary,
    })
}

pub(crate) async fn build_buffer(
    mut text: String,
    blob: Arc<dyn File>,
    language_registry: &Arc<LanguageRegistry>,
    cx: &mut AsyncWindowContext,
) -> Result<Entity<Buffer>> {
    let line_ending = LineEnding::detect(&text);
    LineEnding::normalize(&mut text);
    let text = Rope::from(text);
    let language = cx.update(|_, cx| language_registry.language_for_file(&blob, Some(&text), cx))?;
    let language = if let Some(language_id) = language {
        language_registry.load_language(language_id).await.ok().and_then(|e| e.log_err())
    } else {
        None
    };
    let buffer = cx.new(|cx| {
        let buffer = TextBuffer::new_normalized(cx.entity_id().as_non_zero_u64().into(), line_ending, text);
        let mut buffer = Buffer::build(buffer, Some(blob), Capability::ReadWrite, cx);
        buffer.set_language_registry(Arc::clone(language_registry));
        buffer.set_language_async(language, cx);
        buffer
    });
    Ok(buffer)
}

async fn build_buffer_diff(
    mut old_text: Option<String>,
    buffer: &Entity<Buffer>,
    language_registry: &Arc<LanguageRegistry>,
    cx: &mut AsyncWindowContext,
) -> Result<Entity<BufferDiff>> {
    if let Some(old_text) = &mut old_text {
        LineEnding::normalize(old_text);
    }

    let language = cx.update(|_, cx| buffer.read(cx).language().cloned())?;
    let buffer = cx.update(|_, cx| buffer.read(cx).snapshot())?;

    let diff = cx.new(|cx| BufferDiff::new(&buffer.text, language, Some(Arc::clone(language_registry)), cx));

    diff.update(cx, |diff, cx| {
        diff.set_base_text(old_text.map(|old_text| Arc::from(old_text.as_str())), buffer.text.clone(), cx)
    })
    .await;

    Ok(diff)
}

impl EventEmitter<EditorEvent> for CommitView {}

impl Focusable for CommitView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Item for CommitView {
    type Event = EditorEvent;

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::GitCommit).color(Color::Muted))
    }

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        let short_sha = self.commit.sha.get(0..7).unwrap_or(&*self.commit.sha);
        let subject =
            truncate_and_trailoff(self.commit.message.split('\n').next().expect("split yields at least one item"), 20);
        format!("{short_sha} — {subject}").into()
    }

    fn tab_tooltip_content(&self, _: &App) -> Option<TabTooltipContent> {
        let short_sha = self.commit.sha.get(0..16).unwrap_or(&*self.commit.sha);
        let subject = self.commit.message.split('\n').next().expect("split yields at least one item");

        Some(TabTooltipContent::Custom(Box::new(Tooltip::element({
            let subject = subject.to_owned();
            let short_sha = short_sha.to_owned();

            move |_, _| {
                v_flex()
                    .child(Label::new(subject.clone()))
                    .child(Label::new(short_sha.clone()).color(Color::Muted).size(LabelSize::Small))
                    .into_any_element()
            }
        }))))
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f);
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.deactivated(window, cx));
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
            Some(self.editor.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.editor.read(cx).rhs_editor().clone().into())
        } else {
            None
        }
    }

    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.editor.clone()))
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem)) {
        self.editor.read(cx).for_each_project_item(cx, f);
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
        self.editor.update(cx, |editor, cx| editor.navigate(data, window, cx))
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.added_to_workspace(workspace, window, cx));
    }

    fn side_card(&self, _: &App) -> Option<AnyView> {
        Some(self.details.clone().into())
    }
}

static COMMIT_VIEW_ACTIONS: std::sync::LazyLock<gpui::ActionTable<CommitView>> = std::sync::LazyLock::new(|| {
    let mut t = gpui::ActionTable::<CommitView>::default();
    t.add(CommitView::reveal_in_project_panel);
    t
});

impl Render for CommitView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_stash = self.stash.is_some();

        v_flex()
            .key_context(if is_stash { "StashDiff" } else { "CommitDiff" })
            .action_table(&cx.entity(), &COMMIT_VIEW_ACTIONS)
            .size_full()
            .bg(theme::theme().colors().editor_background)
            // Wait for the first file, but not for text: a deleted file's buffer is empty.
            .when(!self.multibuffer.read(cx).is_empty(), |this| {
                this.child(div().flex_grow(1.).child(self.editor.clone()))
            })
            .when(self.is_shallow_boundary, |this| this.child(self.render_shallow_boundary_notice(cx)))
    }
}

pub struct CommitViewToolbar {
    commit_view: Option<WeakEntity<CommitView>>,
}

impl CommitViewToolbar {
    pub const fn new() -> Self {
        Self { commit_view: None }
    }
}

impl Default for CommitViewToolbar {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<ToolbarItemEvent> for CommitViewToolbar {}

impl Render for CommitViewToolbar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(commit_view) = self.commit_view.as_ref().and_then(|w| w.upgrade()) else {
            return div();
        };

        let commit_view_ref = commit_view.read(cx);
        let is_stash = commit_view_ref.stash.is_some();
        let sha_for_graph = commit_view_ref.commit.sha.to_string();
        let repo_id_for_graph = commit_view_ref.repository.read(cx).id.0;
        let focus_handle = commit_view_ref.editor.focus_handle(cx);
        let hunk_button = |id: &'static str, icon, title: &'static str, action: &'static dyn gpui::Action| {
            let focus_handle = focus_handle.clone();
            IconButton::new(id, icon)
                .icon_size(IconSize::Small)
                .tooltip(Tooltip::for_action_title_in(title, action, &focus_handle))
                .on_click(move |_, window, cx| {
                    focus_handle.focus(window, cx);
                    focus_handle.dispatch_action(action, window, cx);
                })
        };

        // Stepping between hunks is reading, so it stays although staging is left out.
        h_flex()
            .gap_1()
            .child(hunk_button("up", IconName::ArrowUp, "Go to Previous Hunk", &GoToPreviousHunk))
            .child(hunk_button("down", IconName::ArrowDown, "Go to Next Hunk", &GoToHunk))
            .when(!is_stash, |this| {
                this.child(Divider::vertical().mx_1()).child(
                    IconButton::new("show-in-git-history", IconName::GitGraph)
                        .shape(ui::IconButtonShape::Square)
                        .tooltip(Tooltip::text("Show in Git History"))
                        .on_click(move |_, window, cx| {
                            window.dispatch_action(
                                Box::new(OpenAtCommit { sha: sha_for_graph.clone(), repo_id: Some(repo_id_for_graph) }),
                                cx,
                            );
                        }),
                )
            })
    }
}

impl ToolbarItemView for CommitViewToolbar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        if let Some(entity) = active_pane_item.and_then(|i| i.act_as::<CommitView>(cx)) {
            self.commit_view = Some(entity.downgrade());
            return ToolbarItemLocation::PrimaryRight;
        }
        self.commit_view = None;
        ToolbarItemLocation::Hidden
    }
}

fn stash_matches_index(sha: &str, stash_index: usize, repo: &Repository) -> bool {
    repo.stash_entries.entries.get(stash_index).is_some_and(|entry| entry.oid.to_string() == sha)
}

/// Whether a click on a file in the commit sidebar should open its revision
/// rather than scroll the commit view: the active tab shows this commit's
/// sidebar (`details_id`) but isn't the commit view itself.
fn shows_sidebar_beside_other_tab(
    active_item_id: EntityId,
    side_card_id: Option<EntityId>,
    commit_view_id: EntityId,
    details_id: EntityId,
) -> bool {
    active_item_id != commit_view_id && side_card_id == Some(details_id)
}

#[cfg(test)]
mod tests {
    use editor::Addon as _;
    use git::RepoPath;
    use gpui::WeakEntity;
    use project::git_store::CommitFile;
    use rustc_hash::FxHashMap;

    use super::CommitDiffAddon;
    use super::InitialFile;
    use super::file_load_order;
    use super::project_file_not_found_message;
    use super::shows_sidebar_beside_other_tab;

    fn commit_file(path: &str) -> CommitFile {
        CommitFile {
            path: RepoPath::new(path).unwrap(),
            old_text: Some("old".to_owned()),
            new_text: Some("new".to_owned()),
            is_binary: false,
        }
    }

    #[test]
    fn shows_sidebar_beside_other_tab_works() {
        let [commit_view, details, revision, other_details] = [1_u64, 2, 3, 4].map(gpui::EntityId::from);
        // A revision or preview showing this commit's sidebar opens revisions.
        assert!(shows_sidebar_beside_other_tab(revision, Some(details), commit_view, details));
        // The commit view itself scrolls its diff.
        assert!(!shows_sidebar_beside_other_tab(commit_view, Some(details), commit_view, details));
        // Another commit's sidebar, or none, isn't this commit's.
        assert!(!shows_sidebar_beside_other_tab(revision, Some(other_details), commit_view, details));
        assert!(!shows_sidebar_beside_other_tab(revision, None, commit_view, details));
    }

    #[test]
    fn project_file_not_found_message_works() {
        let repo_path = RepoPath::new("crates/util/src/shell.rs").unwrap();
        assert_eq!(
            project_file_not_found_message(&repo_path),
            "crates/util/src/shell.rs is not in the project. It may have been moved or deleted."
        );
    }

    #[test]
    fn commit_diff_addon_open_file_label() {
        let addon = CommitDiffAddon { file_statuses: FxHashMap::default(), commit_view: WeakEntity::new_invalid() };
        assert_eq!(addon.open_file_label(), Some("Open Revision"));
    }

    #[test]
    fn initial_file_path() {
        let path = RepoPath::new("src/lib.rs").unwrap();
        assert_eq!(InitialFile::Scroll(path.clone(), true).path(), &path);
        assert_eq!(InitialFile::Revision(path.clone()).path(), &path);
        assert_eq!(InitialFile::FileDiff(path.clone()).path(), &path);
    }

    #[test]
    fn file_load_order_works() {
        let files = vec![commit_file("a.rs"), commit_file("b.rs"), commit_file("c.rs")];
        let b = RepoPath::new("b.rs").unwrap();
        let c = RepoPath::new("c.rs").unwrap();
        let missing = RepoPath::new("missing.rs").unwrap();

        assert_eq!(file_load_order(&files, None, None), vec![0, 1, 2]);
        assert_eq!(file_load_order(&files, None, Some(&c)), vec![2, 0, 1]);
        assert_eq!(file_load_order(&files, None, Some(&missing)), vec![0, 1, 2]);
        assert_eq!(file_load_order(&files, Some(&b), None), vec![1]);
        assert_eq!(file_load_order(&files, Some(&b), Some(&c)), vec![1]);
        assert!(file_load_order(&[], None, Some(&b)).is_empty());
    }
}
