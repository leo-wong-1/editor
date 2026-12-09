use buffer_diff::BufferDiff;
use exception::Exception;
use futures::FutureExt as _;
use futures::future::LocalBoxFuture;
use git::RepoPath;
use git::status::DiffTreeType;
use git::status::FileStatus;
use git::status::StatusCode;
use git::status::TrackedStatus;
use git::status::TreeDiff;
use git::status::TreeDiffStatus;
use gpui::App;
use gpui::AsyncApp;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::SharedString;
use gpui::Task;
use gpui::WeakEntity;
use language::Buffer;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use sum_tree::SumTree;
use text::BufferId;

use crate::ConflictSet;
use crate::git_store::GitStore;
use crate::git_store::GitStoreEvent;
use crate::git_store::Repository;
use crate::git_store::RepositoryEvent;
use crate::git_store::RepositorySnapshot;
use crate::git_store::StatusEntry;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DiffBase {
    Head,
    Merge { base_ref: SharedString },
}

impl DiffBase {
    const fn is_merge_base(&self) -> bool {
        matches!(self, DiffBase::Merge { .. })
    }
}

pub struct DiffBufferList {
    diff_base: DiffBase,
    repo: Option<Entity<Repository>>,
    git_store: WeakEntity<GitStore>,
    committed_tree_diff: Option<TreeDiff>,
    tree_diff: Option<TreeDiff>,
    statuses_by_path: Option<SumTree<StatusEntry>>,
    tree_diff_base_task: Option<Task<()>>,
    update_needed: watch::Sender<()>,
    _task: Task<()>,
}

pub enum BranchDiffEvent {
    FileListChanged,
    DiffBaseChanged,
}

impl EventEmitter<BranchDiffEvent> for DiffBufferList {}

impl DiffBufferList {
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub fn new(
        source: DiffBase,
        git_store: Entity<GitStore>,
        repo: Option<Entity<Repository>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let repo = repo.or_else(|| git_store.read(cx).active_repository());
        cx.subscribe(&git_store, move |this, _, event, cx| {
            let should_update = match event {
                GitStoreEvent::ActiveRepositoryChanged(new_repo_id) => this.repo.is_none() && new_repo_id.is_some(),
                GitStoreEvent::RepositoryUpdated(
                    event_repo_id,
                    RepositoryEvent::StatusesChanged
                    | RepositoryEvent::HeadChanged
                    | RepositoryEvent::BranchListChanged,
                    _,
                ) => this.repo.as_ref().is_some_and(|repo| repo.read(cx).snapshot().id == *event_repo_id),
                // lint: expect(wildcard_match) only some variants matter here
                _ => false,
            };

            if should_update {
                // Merge-base lists refresh after the tree diff reloads; other
                // bases have no tree diff, so notify consumers immediately.
                if !this.diff_base.is_merge_base() {
                    cx.emit(BranchDiffEvent::FileListChanged);
                }
                this.update_needed.send(()).ok();
            }
        })
        .detach();

        let (send, recv) = watch::channel(());
        let worker = cx.spawn(async move |this, cx| Self::handle_status_updates(this, recv, cx).await);

        Self {
            diff_base: source,
            repo,
            git_store: git_store.downgrade(),
            committed_tree_diff: None,
            tree_diff: None,
            statuses_by_path: None,
            tree_diff_base_task: None,
            _task: worker,
            update_needed: send,
        }
    }

    pub const fn diff_base(&self) -> &DiffBase {
        &self.diff_base
    }

    pub fn set_repo(&mut self, repo: Option<Entity<Repository>>, cx: &mut Context<Self>) {
        let same_repo = match (self.repo.as_ref(), repo.as_ref()) {
            (Some(current), Some(new)) => current.read(cx).id == new.read(cx).id,
            (None, None) => true,
            _ => false,
        };
        if same_repo {
            return;
        }

        self.repo = repo;
        self.committed_tree_diff = None;
        self.tree_diff = None;
        self.statuses_by_path = None;
        self.tree_diff_base_task = None;
        cx.emit(BranchDiffEvent::FileListChanged);
        self.update_needed.send(()).ok();
    }

    pub fn set_diff_base(&mut self, diff_base: DiffBase, cx: &mut Context<Self>) {
        if self.diff_base == diff_base {
            self.update_needed.send(()).ok();
            return;
        }

        self.committed_tree_diff = None;
        self.tree_diff = None;
        self.statuses_by_path = None;
        self.tree_diff_base_task = None;
        self.diff_base = diff_base;

        cx.emit(BranchDiffEvent::DiffBaseChanged);
        self.update_needed.send(()).ok();
    }

    async fn handle_status_updates(this: WeakEntity<Self>, mut recv: watch::Receiver<()>, cx: &mut AsyncApp) {
        if let Err(error) = this.update(cx, DiffBufferList::spawn_reload_tree_diff) {
            log::error!("{error:#}");
        }
        while recv.changed().await.is_ok() {
            let Ok(()) = this.update(cx, |this, cx| {
                if this.repo.is_none() {
                    this.repo = this.git_store.upgrade().and_then(|git_store| git_store.read(cx).active_repository());
                }
                this.spawn_reload_tree_diff(cx);
            }) else {
                return;
            };
        }
    }

    pub fn status_for_buffer_id(&self, buffer_id: BufferId, cx: &App) -> Option<FileStatus> {
        let git_store = self.git_store.upgrade()?;
        let (repo, path) = git_store.read(cx).repository_and_path_for_buffer_id(buffer_id, cx)?;
        (self.repo() == Some(&repo)).then(|| self.status_for_path(&path, cx)).flatten()
    }

    fn status_for_path(&self, path: &RepoPath, cx: &App) -> Option<FileStatus> {
        let repo_status =
            self.repo.as_ref().and_then(|repo| repo.read(cx).status_for_path(path)).map(|entry| entry.status);
        if repo_status.is_some_and(|status| {
            status_overrides_tree(status, self.committed_tree_diff.as_ref().and_then(|diff| diff.entries.get(path)))
        }) {
            return repo_status;
        }
        self.tree_diff.as_ref().and_then(|diff| diff.entries.get(path)).map(diff_status_to_file_status)
    }

    fn spawn_reload_tree_diff(&mut self, cx: &mut Context<Self>) {
        if !self.diff_base.is_merge_base() {
            return;
        }

        let task = cx.spawn(async move |this, cx| {
            if let Err(error) = Self::reload_tree_diff(this, cx).await {
                log::error!("{error:#}");
            }
        });

        self.tree_diff_base_task = Some(task);
        cx.notify();
    }

    pub fn is_tree_base_loading(&self) -> bool {
        self.tree_diff_base_task.as_ref().is_some_and(|task| !task.is_ready())
    }

    async fn reload_tree_diff(this: WeakEntity<Self>, cx: &mut AsyncApp) -> Result<(), Exception> {
        let tasks = this.update(cx, |this, cx| {
            let DiffBase::Merge { base_ref } = this.diff_base.clone() else {
                return None;
            };
            let Some(repo) = this.repo.as_ref() else {
                this.committed_tree_diff.take();
                this.tree_diff.take();
                this.statuses_by_path.take();
                return None;
            };
            Some(repo.update(cx, |repo, cx| {
                (
                    repo.diff_tree(DiffTreeType::MergeBase { base: base_ref.clone(), head: "HEAD".into() }, cx),
                    repo.diff_tree(DiffTreeType::MergeBaseWithWorktree { base: base_ref }, cx),
                )
            }))
        })?;
        let Some((committed_task, worktree_task)) = tasks else {
            return Ok(());
        };

        let (committed_tree_diff, tree_diff) = futures::try_join!(committed_task, worktree_task)?;
        let committed_tree_diff = committed_tree_diff?;
        let tree_diff = tree_diff?;
        this.update(cx, |this, cx| {
            let statuses_by_path = this
                .repo
                .as_ref()
                .map(|repo| build_statuses(&repo.read(cx).snapshot, &committed_tree_diff, &tree_diff));
            this.committed_tree_diff = Some(committed_tree_diff);
            this.tree_diff = Some(tree_diff);
            this.statuses_by_path = statuses_by_path;
            cx.emit(BranchDiffEvent::FileListChanged);
            cx.notify();
        })
    }

    pub const fn repo(&self) -> Option<&Entity<Repository>> {
        self.repo.as_ref()
    }

    pub fn load_buffers(&mut self, cx: &mut Context<Self>) -> Vec<DiffBuffer> {
        let mut output = Vec::default();
        let Some(repo) = self.repo.clone() else {
            return output;
        };
        if self.diff_base.is_merge_base() && self.tree_diff.is_none() {
            return output;
        }

        let Some(git_store) = self.git_store.upgrade() else {
            return output;
        };
        {
            let mut seen = FxHashSet::default();

            for item in repo.read(cx).cached_status() {
                let status = match self.diff_base {
                    DiffBase::Head => Some(item.status),
                    DiffBase::Merge { .. } => status_overrides_tree(
                        item.status,
                        self.committed_tree_diff.as_ref().and_then(|diff| diff.entries.get(&item.repo_path)),
                    )
                    .then_some(item.status),
                };
                let Some(status) = status.filter(FileStatus::has_changes) else {
                    continue;
                };
                seen.insert(item.repo_path.clone());

                let Some(project_path) = repo.read(cx).repo_path_to_project_path(&item.repo_path, cx) else {
                    continue;
                };
                let branch_diff = self.tree_diff.as_ref().and_then(|tree| tree.entries.get(&item.repo_path)).cloned();
                let task = Self::load_buffer(
                    self.diff_base.clone(),
                    branch_diff,
                    project_path,
                    repo.clone(),
                    git_store.clone(),
                    cx,
                );

                output.push(DiffBuffer { repo_path: item.repo_path, load: task, file_status: status });
            }
            let Some(tree_diff) = self.tree_diff.as_ref() else {
                output.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
                return output;
            };

            for (path, branch_diff) in &tree_diff.entries {
                if seen.contains(path) {
                    continue;
                }

                let Some(project_path) = repo.read(cx).repo_path_to_project_path(path, cx) else {
                    continue;
                };
                let task = Self::load_buffer(
                    self.diff_base.clone(),
                    Some(branch_diff.clone()),
                    project_path,
                    repo.clone(),
                    git_store.clone(),
                    cx,
                );

                output.push(DiffBuffer {
                    repo_path: path.clone(),
                    load: task,
                    file_status: diff_status_to_file_status(branch_diff),
                });
            }
        }
        output.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
        output
    }

    fn load_buffer(
        diff_base: DiffBase,
        branch_diff: Option<TreeDiffStatus>,
        project_path: crate::ProjectPath,
        repo: Entity<Repository>,
        git_store: Entity<GitStore>,
        cx: &Context<Self>,
    ) -> LocalBoxFuture<'static, Result<LoadedDiffBuffer, Exception>> {
        let mut cx = cx.to_async();
        async move {
            let cx = &mut cx;
            let buffer = git_store
                .update(cx, |git_store, cx| {
                    git_store.buffer_store.update(cx, |buffer_store, cx| buffer_store.open_buffer(project_path, cx))
                })
                .await?;

            let diff = match diff_base {
                DiffBase::Head => {
                    git_store.update(cx, |git_store, cx| git_store.open_uncommitted_diff(buffer.clone(), cx)).await?
                }
                DiffBase::Merge { .. } => {
                    if let Some(entry) = branch_diff {
                        let oid = match entry {
                            TreeDiffStatus::Added => None,
                            TreeDiffStatus::Modified { old, .. } | TreeDiffStatus::Deleted { old } => Some(old),
                        };
                        git_store
                            .update(cx, |git_store, cx| git_store.open_diff_since(oid, buffer.clone(), repo, cx))
                            .await?
                    } else {
                        git_store
                            .update(cx, |git_store, cx| git_store.open_uncommitted_diff(buffer.clone(), cx))
                            .await?
                    }
                }
            };
            let conflict_set =
                git_store.update(cx, |git_store, cx| git_store.open_conflict_set(buffer.clone(), cx)).await;
            Ok(LoadedDiffBuffer { buffer, diff, conflict_set })
        }
        .boxed_local()
    }
}

fn build_statuses(
    snapshot: &RepositorySnapshot,
    committed_tree_diff: &TreeDiff,
    tree_diff: &TreeDiff,
) -> SumTree<StatusEntry> {
    let mut entries = tree_diff
        .entries
        .iter()
        .map(|(repo_path, status)| {
            (
                repo_path.clone(),
                StatusEntry {
                    repo_path: repo_path.clone(),
                    status: diff_status_to_file_status(status),
                    diff_stat: None,
                },
            )
        })
        .collect::<FxHashMap<_, _>>();
    for entry in snapshot.statuses_by_path.iter() {
        if status_overrides_tree(entry.status, committed_tree_diff.entries.get(&entry.repo_path)) {
            entries.insert(entry.repo_path.clone(), entry.clone());
        }
    }
    let mut entries = entries.into_values().collect::<Vec<_>>();
    entries.sort_by(|left, right| left.repo_path.cmp(&right.repo_path));
    SumTree::from_iter(entries, ())
}

const fn status_overrides_tree(status: FileStatus, committed_status: Option<&TreeDiffStatus>) -> bool {
    status.is_conflicted() || status.is_untracked() && !matches!(committed_status, Some(TreeDiffStatus::Deleted { .. }))
}

const fn diff_status_to_file_status(branch_diff: &TreeDiffStatus) -> FileStatus {
    match branch_diff {
        TreeDiffStatus::Added => {
            FileStatus::Tracked(TrackedStatus { index_status: StatusCode::Added, worktree_status: StatusCode::Added })
        }
        TreeDiffStatus::Modified { .. } => FileStatus::Tracked(TrackedStatus {
            index_status: StatusCode::Modified,
            worktree_status: StatusCode::Modified,
        }),
        TreeDiffStatus::Deleted { .. } => FileStatus::Tracked(TrackedStatus {
            index_status: StatusCode::Deleted,
            worktree_status: StatusCode::Deleted,
        }),
    }
}

#[derive(Debug)]
pub struct LoadedDiffBuffer {
    pub buffer: Entity<Buffer>,
    pub diff: Entity<BufferDiff>,
    pub conflict_set: Entity<ConflictSet>,
}

pub struct DiffBuffer {
    pub repo_path: RepoPath,
    pub file_status: FileStatus,
    /// Not started until polled, so the consumer controls load concurrency.
    pub load: LocalBoxFuture<'static, Result<LoadedDiffBuffer, Exception>>,
}
