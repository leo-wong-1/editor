use std::path::PathBuf;
use std::sync::Arc;

use actions::git::NewWorktreeBranchTarget;
use exception::Exception;
use exception::exception;
use fs::Fs;
use futures::channel::oneshot::Receiver;
use futures::future;
use git::repository::CreateWorktreeTarget;
use git::repository::FetchOptions;
use git::repository::Remote;
use gpui::AppContext as _;
use gpui::AsyncWindowContext;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use project::Project;
use project::git_store::Repository;
use rustc_hash::FxHashSet;
use ui::Button;
use ui::Clickable as _;
use ui::Color;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::Label;
use ui::StyledExt as _;
use ui::h_flex;
use workspace::CloseIntent;
use workspace::OpenMode;
use workspace::PreviousWorkspaceState;
use workspace::ToastView;
use workspace::Workspace;
use workspace::dock::DockPosition;
use workspace::notifications::NotificationId;

use crate::notifications::open_output;
use crate::notifications::show_error_toast;
use crate::worktree_names;

/// A remote-tracking branch reference parsed into its remote and branch parts,
/// e.g. `origin/main` -> remote `origin`, branch `main`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RemoteBranchName {
    pub(crate) remote_name: String,
    pub(crate) branch_name: String,
}

impl RemoteBranchName {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        let name = name.strip_prefix("refs/remotes/").unwrap_or(name);
        let (remote_name, branch_name) = name.split_once('/')?;
        if remote_name.is_empty() || branch_name.is_empty() {
            return None;
        }
        Some(Self { remote_name: remote_name.to_owned(), branch_name: branch_name.to_owned() })
    }

    pub(crate) fn display_name(&self) -> String {
        format!("{}/{}", self.remote_name, self.branch_name)
    }
}

/// A "create new worktree" option offered to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorktreeCreateTarget {
    CurrentBranch,
    DefaultBranch(RemoteBranchName),
}

impl WorktreeCreateTarget {
    pub(crate) fn branch_label(&self, has_multiple_repositories: bool, current_branch_name: Option<&str>) -> String {
        match self {
            WorktreeCreateTarget::DefaultBranch(default_branch) => default_branch.display_name(),
            WorktreeCreateTarget::CurrentBranch => {
                if has_multiple_repositories {
                    "current branches".to_owned()
                } else {
                    current_branch_name.unwrap_or("HEAD").to_owned()
                }
            }
        }
    }
}

/// Only creation inherits the source workspace's state (dock layout, open files).
enum WorktreeOperation {
    Create,
    Switch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteBranchFetchMode {
    Fetch,
    UseLocal,
}

impl RemoteBranchFetchMode {
    const fn should_fetch(self) -> bool {
        matches!(self, Self::Fetch)
    }
}

mod error_code {
    use exception::ErrorCode;

    pub(super) const WORKTREE_FETCH_FAILED: ErrorCode = ErrorCode::new("WORKTREE_FETCH_FAILED");
}

/// The fetch failure's causes, one per line, as the toast's output.
fn fetch_output(remote_name: &str, error: &Exception) -> String {
    match &error.source {
        Some(cause) => format!("git fetch {remote_name} failed:\n{cause}"),
        None => format!("git fetch {remote_name} failed:"),
    }
}

struct WorktreeFetchFailedToast {
    workspace: WeakEntity<Workspace>,
    worktree_name: Option<String>,
    branch_target: NewWorktreeBranchTarget,
    focused_dock: Option<DockPosition>,
    remote_branch_name: String,
    operation: SharedString,
    output: String,
    focus_handle: FocusHandle,
}

impl WorktreeFetchFailedToast {
    fn new(
        workspace: WeakEntity<Workspace>,
        worktree_name: Option<String>,
        branch_target: NewWorktreeBranchTarget,
        focused_dock: Option<DockPosition>,
        (remote_name, branch_name): (&str, &str),
        error: &Exception,
        cx: &gpui::Context<Self>,
    ) -> Self {
        Self {
            workspace,
            worktree_name,
            focused_dock,
            remote_branch_name: format!("{remote_name}/{branch_name}"),
            operation: format!("fetch {remote_name}").into(),
            output: fetch_output(remote_name, error),
            branch_target,
            focus_handle: cx.focus_handle(),
        }
    }
}

impl Focusable for WorktreeFetchFailedToast {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<DismissEvent> for WorktreeFetchFailedToast {}

impl ToastView for WorktreeFetchFailedToast {
    fn action(&self) -> Option<workspace::ToastAction> {
        None
    }

    fn auto_dismiss(&self) -> bool {
        false
    }
}

impl Render for WorktreeFetchFailedToast {
    fn render(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let workspace_for_retry = self.workspace.clone();
        let worktree_name = self.worktree_name.clone();
        let branch_target = self.branch_target.clone();
        let focused_dock = self.focused_dock;

        let workspace_for_log = self.workspace.clone();
        let operation = self.operation.clone();
        let output = self.output.clone();

        h_flex()
            .id("worktree-fetch-failed-toast")
            .elevation_3()
            .gap_2()
            .py_1p5()
            .pl_2p5()
            .pr_1p5()
            .flex_none()
            .bg(theme::theme().colors().surface_background)
            .shadow_lg()
            .child(Icon::new(icons::X_CIRCLE).size(IconSize::Small).color(Color::Error))
            .child(Label::new(format!("git fetch failed for {}", self.remote_branch_name)))
            .child(
                Button::new("use-local-worktree-base", format!("Use local {}", self.remote_branch_name))
                    .color(Color::Muted)
                    .on_click(cx.listener(move |_, _event, window, cx| {
                        cx.emit(DismissEvent);
                        if let Some(workspace) = workspace_for_retry.upgrade() {
                            workspace.update(cx, |workspace, cx| {
                                let task = create_worktree_workspace_inner(
                                    workspace,
                                    &actions::git::CreateWorktree {
                                        worktree_name: worktree_name.clone(),
                                        branch_target: branch_target.clone(),
                                    },
                                    window,
                                    focused_dock,
                                    RemoteBranchFetchMode::UseLocal,
                                    cx,
                                );
                                cx.spawn(async move |_, _| {
                                    if let Err(error) = task.await {
                                        log::error!("{error:#}");
                                    }
                                })
                                .detach();
                            });
                        }
                    })),
            )
            .child(Button::new("view-worktree-fetch-log", "Show Error Logs").color(Color::Muted).on_click(cx.listener(
                move |_, _event, window, cx| {
                    cx.emit(DismissEvent);
                    let output = output.clone();
                    let operation = operation.clone();
                    workspace_for_log
                        .update(cx, move |workspace, cx| open_output(operation, workspace, &output, window, cx))
                        .ok();
                },
            )))
            .child(
                IconButton::new("dismiss-worktree-fetch-failed-toast", icons::CLOSE)
                    .shape(ui::IconButtonShape::Square)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .on_click(cx.listener(|_, _event, _window, cx| {
                        cx.emit(DismissEvent);
                    })),
            )
    }
}

/// Classifies the project's visible worktrees into git-managed repositories
/// and non-git paths. Each unique repository is returned only once.
fn classify_worktrees(project: &Project, cx: &gpui::App) -> (Vec<Entity<Repository>>, Vec<PathBuf>) {
    let repositories = project.repositories(cx).clone();
    let mut git_repos: Vec<Entity<Repository>> = Vec::new();
    let mut non_git_paths: Vec<PathBuf> = Vec::new();
    let mut seen_repo_ids = FxHashSet::default();

    for worktree in project.visible_worktrees(cx) {
        let wt_path = worktree.read(cx).abs_path();

        let matching_repo = repositories
            .iter()
            .filter_map(|(id, repo)| {
                let work_dir = Arc::clone(&repo.read(cx).work_directory_abs_path);
                wt_path
                    .starts_with(work_dir.as_ref())
                    .then(|| (*id, repo.clone(), work_dir.as_ref().components().count()))
            })
            .max_by(|(left_id, _left_repo, left_depth), (right_id, _right_repo, right_depth)| {
                left_depth.cmp(right_depth).then_with(|| left_id.cmp(right_id))
            });

        if let Some((id, repo, _)) = matching_repo {
            if seen_repo_ids.insert(id) {
                git_repos.push(repo);
            }
        } else {
            non_git_paths.push(wt_path.to_path_buf());
        }
    }

    (git_repos, non_git_paths)
}

/// Resolves a branch target into the ref the new worktree should be based on.
/// Returns `None` for `CurrentBranch`, meaning "use the current HEAD".
fn resolve_worktree_branch_target(branch_target: &NewWorktreeBranchTarget) -> Option<String> {
    match branch_target {
        NewWorktreeBranchTarget::CurrentBranch => None,
        NewWorktreeBranchTarget::ExistingBranch { name } => Some(name.clone()),
        NewWorktreeBranchTarget::RemoteBranch { remote_name, branch_name } => {
            Some(format!("refs/remotes/{remote_name}/{branch_name}"))
        }
    }
}

fn remote_branch_to_fetch(branch_target: &NewWorktreeBranchTarget) -> Option<(&str, &str)> {
    match branch_target {
        NewWorktreeBranchTarget::RemoteBranch { remote_name, branch_name } => Some((remote_name, branch_name)),
        NewWorktreeBranchTarget::CurrentBranch | NewWorktreeBranchTarget::ExistingBranch { .. } => None,
    }
}

async fn fetch_remote_for_worktree_base(
    git_repos: &[Entity<Repository>],
    remote_name: String,
    cx: &mut AsyncWindowContext,
) -> Result<(), Exception> {
    let fetches = cx.update(|_, cx| {
        git_repos
            .iter()
            .map(|repo| {
                repo.update(cx, |repo, cx| {
                    repo.fetch(FetchOptions::Remote(Remote { name: remote_name.clone().into() }), cx)
                })
            })
            .collect::<Vec<_>>()
    })?;

    for fetch in future::join_all(fetches).await {
        fetch??;
    }

    Ok(())
}

/// Linked worktrees of the same repository resolve to the same target path, so it is
/// created once and every contributing work dir remaps onto it; else `git worktree add` fails.
#[allow(clippy::type_complexity)]
fn start_worktree_creations(
    git_repos: &[Entity<Repository>],
    worktree_name: Option<String>,
    existing_worktree_names: &[String],
    existing_worktree_paths: &FxHashSet<PathBuf>,
    base_ref: Option<&str>,
    cx: &mut gpui::App,
) -> Result<(Vec<(Entity<Repository>, PathBuf, Receiver<Result<(), Exception>>)>, Vec<(PathBuf, PathBuf)>), Exception> {
    let mut creation_infos = Vec::new();
    let mut path_remapping = Vec::new();
    let mut scheduled_paths: FxHashSet<PathBuf> = FxHashSet::default();

    let worktree_name = worktree_name.unwrap_or_else(|| {
        let existing_refs: Vec<&str> = existing_worktree_names.iter().map(String::as_str).collect();
        worktree_names::generate_worktree_name(&existing_refs).unwrap_or_else(|| "worktree".to_owned())
    });

    for repo in git_repos {
        let (work_dir, new_path, receiver) = repo.update(cx, |repo, _cx| {
            let new_path = repo.path_for_new_linked_worktree(&worktree_name)?;
            if existing_worktree_paths.contains(&new_path) {
                return Err(exception!("A worktree already exists at {}", new_path.display()));
            }
            let work_dir = Arc::clone(&repo.work_directory_abs_path);
            // Later linked worktrees of the same repository only contribute a remapping.
            let receiver = if scheduled_paths.contains(&new_path) {
                None
            } else {
                let target = CreateWorktreeTarget::Detached { base_sha: base_ref.map(str::to_owned) };
                Some(repo.create_worktree(target, new_path.clone()))
            };
            Ok::<_, Exception>((work_dir, new_path, receiver))
        })?;
        path_remapping.push((work_dir.to_path_buf(), new_path.clone()));
        if let Some(receiver) = receiver {
            scheduled_paths.insert(new_path.clone());
            creation_infos.push((repo.clone(), new_path, receiver));
        }
    }

    Ok((creation_infos, path_remapping))
}

/// On any failure the created worktrees are removed so the project isn't left
/// half-migrated.
#[expect(clippy::type_complexity, reason = "results spell out Exception")]
async fn await_and_rollback_on_failure(
    creation_infos: Vec<(Entity<Repository>, PathBuf, Receiver<Result<(), Exception>>)>,
    fs: Arc<Fs>,
    cx: &mut AsyncWindowContext,
) -> Result<Vec<PathBuf>, Exception> {
    let mut created_paths: Vec<PathBuf> = Vec::new();
    let mut repos_and_paths: Vec<(Entity<Repository>, PathBuf)> = Vec::new();
    let mut first_error: Option<Exception> = None;

    for (repo, new_path, receiver) in creation_infos {
        repos_and_paths.push((repo.clone(), new_path.clone()));
        match receiver.await {
            Ok(Ok(())) => {
                created_paths.push(new_path);
            }
            Ok(Err(err)) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
            Err(_canceled) => {
                if first_error.is_none() {
                    first_error = Some(exception!("Worktree creation was canceled"));
                }
            }
        }
    }

    let Some(err) = first_error else {
        return Ok(created_paths);
    };

    // Rollback all attempted worktrees
    let mut rollback_futures = Vec::new();
    for (rollback_repo, rollback_path) in &repos_and_paths {
        let receiver = cx
            .update(|_, cx| rollback_repo.update(cx, |repo, _cx| repo.remove_worktree(rollback_path.clone(), true)))
            .ok();

        rollback_futures.push((rollback_path.clone(), receiver));
    }

    let mut rollback_failures: Vec<String> = Vec::new();
    for (path, receiver_opt) in rollback_futures {
        let mut git_remove_failed = false;

        if let Some(receiver) = receiver_opt {
            match receiver.await {
                Ok(Ok(())) => {}
                Ok(Err(rollback_err)) => {
                    log::error!("git worktree remove failed for {}: {rollback_err}", path.display());
                    git_remove_failed = true;
                }
                Err(canceled) => {
                    log::error!("git worktree remove failed for {}: {canceled}", path.display());
                    git_remove_failed = true;
                }
            }
        } else {
            log::error!("failed to dispatch git worktree remove for {}", path.display());
            git_remove_failed = true;
        }

        if git_remove_failed
            && let Err(fs_err) =
                fs.remove_dir(&path, fs::RemoveOptions { recursive: true, ignore_if_not_exists: true }).await
        {
            let msg = format!("{}: failed to remove directory: {fs_err}", path.display());
            log::error!("{msg}");
            rollback_failures.push(msg);
        }
    }
    let mut error_message = format!("Failed to create worktree: {err}");
    if !rollback_failures.is_empty() {
        error_message.push_str("\n\nFailed to clean up: ");
        error_message.push_str(&rollback_failures.join(", "));
    }
    Err(exception!("{error_message}"))
}

/// Errors are surfaced to the user via toasts.
pub fn handle_create_worktree(
    workspace: &mut Workspace,
    action: &actions::git::CreateWorktree,
    window: &mut Window,
    fallback_focused_dock: Option<DockPosition>,
    cx: &mut gpui::Context<Workspace>,
) {
    let task = create_worktree_workspace_inner(
        workspace,
        action,
        window,
        fallback_focused_dock,
        RemoteBranchFetchMode::Fetch,
        cx,
    );
    cx.spawn(async move |_, _| {
        if let Err(error) = task.await {
            log::error!("{error:#}");
        }
    })
    .detach();
}

fn create_worktree_workspace_inner(
    workspace: &mut Workspace,
    action: &actions::git::CreateWorktree,
    window: &Window,
    fallback_focused_dock: Option<DockPosition>,
    remote_branch_fetch_mode: RemoteBranchFetchMode,
    cx: &mut gpui::Context<Workspace>,
) -> Task<Result<Entity<Workspace>, Exception>> {
    let project = workspace.project().clone();

    if project.read(cx).repositories(cx).is_empty() {
        return Task::ready(Err(exception!("create_worktree: no git repository in the project")));
    }

    // A concurrent creation is a hard error here; [`handle_create_worktree`] swallows
    // it by logging the error.
    if workspace.active_worktree_creation().label.is_some() {
        return Task::ready(Err(exception!("A worktree creation is already in progress")));
    }

    let previous_state = workspace.capture_state_for_worktree_switch(window, fallback_focused_dock, cx);
    let workspace_handle = workspace.weak_handle();
    let window_handle = window.window_handle().downcast::<Workspace>();

    let (git_repos, non_git_paths) = classify_worktrees(project.read(cx), cx);

    if git_repos.is_empty() {
        let toast_workspace = cx.entity();
        show_error_toast(
            toast_workspace,
            "worktree create",
            &exception!("No git repositories found in the project"),
            cx,
        );
        return Task::ready(Err(exception!("No git repositories found in the project")));
    }

    let worktree_name = action.worktree_name.clone();
    let branch_target = action.branch_target.clone();
    let display_name: SharedString = worktree_name.as_deref().unwrap_or("worktree").to_owned().into();

    workspace.set_active_worktree_creation(Some(display_name), false, cx);

    cx.spawn_in(window, async move |_workspace_entity, cx| {
        let result = do_create_worktree(
            git_repos,
            non_git_paths,
            worktree_name.clone(),
            branch_target.clone(),
            remote_branch_fetch_mode,
            previous_state,
            workspace_handle.clone(),
            window_handle,
            cx,
        )
        .await;

        if let Err(err) = &result {
            log::error!("Failed to create worktree: {err:#}");
            workspace_handle
                .update(cx, |workspace, cx| {
                    workspace.set_active_worktree_creation(None, false, cx);
                    if err.code == Some(error_code::WORKTREE_FETCH_FAILED)
                        && let Some((remote_name, branch_name)) = remote_branch_to_fetch(&branch_target)
                    {
                        let remote_branch = (remote_name.to_owned(), branch_name.to_owned());
                        let toast = cx.new(|cx| {
                            WorktreeFetchFailedToast::new(
                                workspace.weak_handle(),
                                worktree_name,
                                branch_target,
                                fallback_focused_dock,
                                (&remote_branch.0, &remote_branch.1),
                                err,
                                cx,
                            )
                        });
                        workspace.toggle_status_toast(toast, cx);
                    } else {
                        show_error_toast(cx.entity(), "worktree create", err, cx);
                    }
                })
                .ok();
        }

        result
    })
}

pub fn handle_switch_worktree(
    workspace: &mut Workspace,
    action: &actions::git::SwitchWorktree,
    window: &mut Window,
    fallback_focused_dock: Option<DockPosition>,
    cx: &mut gpui::Context<Workspace>,
) {
    let project = workspace.project().clone();

    if project.read(cx).repositories(cx).is_empty() {
        log::error!("switch_to_worktree: no git repository in the project");
        return;
    }

    // Guard against concurrent creation
    if workspace.active_worktree_creation().label.is_some() {
        return;
    }

    let previous_state = workspace.capture_state_for_worktree_switch(window, fallback_focused_dock, cx);
    let workspace_handle = workspace.weak_handle();
    let window_handle = window.window_handle().downcast::<Workspace>();

    let (git_repos, non_git_paths) = classify_worktrees(project.read(cx), cx);

    let git_repo_work_dirs: Vec<PathBuf> =
        git_repos.iter().map(|repo| repo.read(cx).work_directory_abs_path.to_path_buf()).collect();

    let display_name: SharedString = action.display_name.clone().into();

    workspace.set_active_worktree_creation(Some(display_name), true, cx);

    let worktree_path = action.path.clone();

    cx.spawn_in(window, async move |_workspace_entity, cx| {
        let result = do_switch_worktree(
            worktree_path,
            git_repo_work_dirs,
            non_git_paths,
            previous_state,
            workspace_handle.clone(),
            window_handle,
            cx,
        )
        .await;

        if let Err(err) = &result {
            log::error!("Failed to switch worktree: {err:#}");
            workspace_handle
                .update(cx, |workspace, cx| {
                    workspace.set_active_worktree_creation(None, false, cx);
                    show_error_toast(cx.entity(), "worktree switch", err, cx);
                })
                .ok();
        }

        if let Err(error) = result {
            log::error!("{error:#}");
        }
    })
    .detach();
}

async fn do_create_worktree(
    git_repos: Vec<Entity<Repository>>,
    non_git_paths: Vec<PathBuf>,
    worktree_name: Option<String>,
    branch_target: NewWorktreeBranchTarget,
    remote_branch_fetch_mode: RemoteBranchFetchMode,
    previous_state: PreviousWorkspaceState,
    workspace: WeakEntity<Workspace>,
    window_handle: Option<gpui::WindowHandle<Workspace>>,
    cx: &mut AsyncWindowContext,
) -> Result<Entity<Workspace>, Exception> {
    // List existing worktrees from all repos to detect name collisions
    let worktree_receivers: Vec<_> =
        cx.update(|_, cx| git_repos.iter().map(|repo| repo.update(cx, |repo, _cx| repo.worktrees())).collect())?;

    let mut existing_worktree_names = Vec::new();
    let mut existing_worktree_paths = FxHashSet::default();
    for result in future::join_all(worktree_receivers).await {
        match result {
            Ok(Ok(worktrees)) => {
                for worktree in worktrees {
                    if let Some(name) = worktree.path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) {
                        existing_worktree_names.push(name.to_owned());
                    }
                    existing_worktree_paths.insert(worktree.path);
                }
            }
            Ok(Err(err)) => {
                log::error!("{err:#}");
            }
            Err(_) => {}
        }
    }

    if remote_branch_fetch_mode.should_fetch()
        && let Some((remote_name, branch_name)) = remote_branch_to_fetch(&branch_target)
    {
        let remote_name = remote_name.to_owned();
        let branch_name = branch_name.to_owned();
        if let Err(error) = fetch_remote_for_worktree_base(&git_repos, remote_name.clone(), cx).await {
            return Err(exception!(
                code = error_code::WORKTREE_FETCH_FAILED,
                source = error,
                "git fetch {remote_name} failed while creating worktree from {remote_name}/{branch_name}"
            ));
        }
    }

    let base_ref = resolve_worktree_branch_target(&branch_target);

    let (creation_infos, path_remapping) = cx.update(|_, cx| {
        start_worktree_creations(
            &git_repos,
            worktree_name,
            &existing_worktree_names,
            &existing_worktree_paths,
            base_ref.as_deref(),
            cx,
        )
    })??;

    let fs = cx.update(|_, cx| Fs::global(cx))?;

    let created_paths = await_and_rollback_on_failure(creation_infos, fs, cx).await?;

    let mut all_paths = created_paths;
    let has_non_git = !non_git_paths.is_empty();
    all_paths.extend(non_git_paths.iter().cloned());

    open_worktree_workspace(
        all_paths,
        path_remapping,
        non_git_paths,
        has_non_git,
        previous_state,
        workspace,
        window_handle,
        WorktreeOperation::Create,
        cx,
    )
    .await
}

async fn do_switch_worktree(
    worktree_path: PathBuf,
    git_repo_work_dirs: Vec<PathBuf>,
    non_git_paths: Vec<PathBuf>,
    previous_state: PreviousWorkspaceState,
    workspace: WeakEntity<Workspace>,
    window_handle: Option<gpui::WindowHandle<Workspace>>,
    cx: &mut AsyncWindowContext,
) -> Result<Entity<Workspace>, Exception> {
    let path_remapping: Vec<(PathBuf, PathBuf)> =
        git_repo_work_dirs.iter().map(|work_dir| (work_dir.clone(), worktree_path.clone())).collect();

    let mut all_paths = vec![worktree_path];
    let has_non_git = !non_git_paths.is_empty();
    all_paths.extend(non_git_paths.iter().cloned());

    open_worktree_workspace(
        all_paths,
        path_remapping,
        non_git_paths,
        has_non_git,
        previous_state,
        workspace,
        window_handle,
        WorktreeOperation::Switch,
        cx,
    )
    .await
}

/// Core workspace opening logic shared by both create and switch flows.
/// Returns the newly opened workspace entity.
async fn open_worktree_workspace(
    all_paths: Vec<PathBuf>,
    path_remapping: Vec<(PathBuf, PathBuf)>,
    non_git_paths: Vec<PathBuf>,
    has_non_git: bool,
    previous_state: PreviousWorkspaceState,
    workspace: WeakEntity<Workspace>,
    window_handle: Option<gpui::WindowHandle<Workspace>>,
    operation: WorktreeOperation,
    cx: &mut AsyncWindowContext,
) -> Result<Entity<Workspace>, Exception> {
    let window_handle = window_handle.ok_or_else(|| exception!("No window handle available for workspace creation"))?;

    let focused_dock = previous_state.focused_dock;

    let is_creating_new_worktree = matches!(operation, WorktreeOperation::Create);

    // Only a freshly-created worktree inherits the source workspace's open
    // files and dock layout.
    let transfer_state = is_creating_new_worktree;

    let source_workspace = workspace.upgrade().ok_or_else(|| exception!("workspace was released"))?;
    let should_continue = source_workspace
        .update_in(cx, |workspace, window, cx| workspace.prepare_to_close(CloseIntent::ReplaceWindow, window, cx))?
        .await?;
    if !should_continue {
        source_workspace.update(cx, |workspace, cx| workspace.set_active_worktree_creation(None, false, cx));
        return Ok(source_workspace);
    }

    #[allow(clippy::type_complexity)]
    let init = transfer_state.then(
        || -> Box<dyn FnOnce(&mut Workspace, &mut Window, &mut gpui::Context<Workspace>) + Send> {
            let dock_structure = previous_state.dock_structure;
            Box::new(move |workspace, window, cx| workspace.set_dock_structure(dock_structure, window, cx))
        },
    );

    let new_workspace = cx
        .update(|_, cx| Workspace::new_local(all_paths.clone(), Some(window_handle), init, OpenMode::Activate, cx))?
        .await?
        .workspace;

    let panels_task = new_workspace.update(cx, |workspace, _cx| workspace.take_panels_task());

    if let Some(task) = panels_task
        && let Err(error) = task.await
    {
        log::error!("{error:#}");
    }

    new_workspace.update(cx, |workspace, cx| workspace.project().read(cx).wait_for_initial_scan(cx)).await;

    new_workspace
        .update(cx, |workspace, cx| {
            let repos = workspace.project().read(cx).repositories(cx).values().cloned().collect::<Vec<_>>();

            let tasks = repos.into_iter().map(|repo| repo.update(cx, |repo, _| repo.barrier()));
            future::join_all(tasks)
        })
        .await;

    if transfer_state {
        cx.update(|window, cx| {
            new_workspace.update(cx, |workspace, cx| {
                if has_non_git {
                    struct WorktreeCreationToast;
                    let toast_id = NotificationId::unique::<WorktreeCreationToast>();
                    workspace.show_toast(
                        workspace::Toast::new(
                            toast_id,
                            "Some project folders are not git repositories. \
                             They were included as-is without creating a worktree.",
                        ),
                        cx,
                    );
                }

                // Remap every previously-open file path into the new worktree.
                let remap_path = |original_path: PathBuf| -> Option<PathBuf> {
                    let best_match = path_remapping
                        .iter()
                        .filter_map(|(old_root, new_root)| {
                            original_path
                                .strip_prefix(old_root)
                                .ok()
                                .map(|relative| (old_root.components().count(), new_root.join(relative)))
                        })
                        .max_by_key(|(depth, _)| *depth);

                    if let Some((_, remapped_path)) = best_match {
                        return Some(remapped_path);
                    }

                    for non_git in &non_git_paths {
                        if original_path.starts_with(non_git) {
                            return Some(original_path);
                        }
                    }
                    None
                };

                let remapped_active_path = previous_state.active_file_path.and_then(remap_path);

                let mut paths_to_open: Vec<PathBuf> = Vec::new();
                let mut seen = FxHashSet::default();
                for path in previous_state.open_file_paths {
                    if let Some(remapped) = remap_path(path)
                        && remapped_active_path.as_ref() != Some(&remapped)
                        && seen.insert(remapped.clone())
                    {
                        paths_to_open.push(remapped);
                    }
                }

                if let Some(active) = &remapped_active_path
                    && seen.insert(active.clone())
                {
                    paths_to_open.push(active.clone());
                }

                if !paths_to_open.is_empty() {
                    let should_focus_center = focused_dock.is_none();
                    let open_task = workspace.open_paths(
                        paths_to_open,
                        workspace::OpenOptions { focus: Some(false), ..Default::default() },
                        None,
                        window,
                        cx,
                    );
                    cx.spawn_in(window, async move |workspace, cx| {
                        let result: Result<(), Exception> = async {
                            for item in open_task.await.into_iter().flatten() {
                                if let Err(error) = item {
                                    log::error!("{error:#}");
                                }
                            }
                            if should_focus_center {
                                workspace.update_in(cx, |workspace, window, cx| {
                                    workspace.focus_center_pane(window, cx);
                                })?;
                            }
                            Ok::<_, Exception>(())
                        }
                        .await;
                        if let Err(error) = result {
                            log::error!("{error:#}");
                        }
                    })
                    .detach();
                }
            });
        })?;
    }

    // Clear the creation status on the SOURCE workspace so its title bar
    // stops showing the loading indicator immediately.
    workspace
        .update(cx, |ws, cx| {
            ws.set_active_worktree_creation(None, false, cx);
        })
        .ok();

    cx.update(|window, cx| {
        if is_creating_new_worktree && let Some(dock_position) = focused_dock {
            new_workspace.update(cx, |workspace, cx| {
                let dock = workspace.dock_at_position(dock_position);
                if let Some(panel) = dock.read(cx).active_panel() {
                    panel.activation_focus_handle(cx).focus(window, cx);
                }
            });
        }
    })?;

    Ok(new_workspace)
}

#[cfg(test)]
mod tests {
    use exception::exception;

    use super::fetch_output;

    #[test]
    fn fetch_output_lists_causes_under_the_fetch() {
        let cause = exception!(source = exception!("exit status: 128"), "fatal: could not read");
        let error = exception!(source = cause, "git fetch origin failed");
        assert_eq!(fetch_output("origin", &error), "git fetch origin failed:\nfatal: could not read\nexit status: 128");
    }
}
