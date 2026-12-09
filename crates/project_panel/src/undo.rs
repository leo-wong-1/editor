//! Undo and redo execute the inverse of a history entry and record its result in that entry's
//! place, so the cycle can repeat; the cursor separates past entries from future ones.

//! List of "tainted files" that the user may not operate on.
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use exception::Exception;
use exception::exception;
use fs::TrashId;
use futures::channel::mpsc;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::IntoElement as _;
use gpui::PromptLevel;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use language::WorktreeId;
use markdown::Markdown;
use markdown::MarkdownElement;
use path::rel_path::RelPath;
use project::Project;
use project::ProjectPath;
use ui::TextSize;
use workspace::Pane;
use workspace::SaveIntent;
use workspace::Workspace;
use workspace::notifications::NotificationId;
use workspace::notifications::markdown_style;
use workspace::notifications::simple_message_notification::MessageNotification;
use worktree::CreatedEntry;

use crate::ProjectPanel;
use crate::RemovalPrompt;

enum Operation {
    Trash(ProjectPath),
    Rename(ProjectPath, ProjectPath),
    Restore(WorktreeId, TrashId),
    Batch(Vec<Operation>),
    /// Idempotent; only for decomposing a [`Self::Rename`] that has to create
    /// parent directories.
    CreateDir(ProjectPath),
    /// Removes a directory, but only if it is empty.
    /// Meant to only be used when decomposing a [`Self::Rename`].
    RemoveDir(ProjectPath),
}

impl Operation {
    /// `Ok(None)` when the user cancelled, e.g. trashing a file with unsaved edits.
    async fn execute(self, undo_manager: &Inner, cx: &mut AsyncApp) -> Result<Option<Change>, Exception> {
        let change = match self {
            Operation::Trash(project_path) => {
                let Some(trash_id) = undo_manager.trash(&project_path, cx).await? else {
                    return Ok(None);
                };
                Change::Trashed(project_path.worktree_id, trash_id)
            }
            Operation::Batch(operations) => {
                let mut trash_paths = Vec::new();

                for operation in &operations {
                    operation.trash_paths(&mut trash_paths);
                }

                if !trash_paths.is_empty() && !undo_manager.confirm_batch_trash(trash_paths, cx).await? {
                    return Ok(None);
                }

                let mut changes = Vec::new();

                for operation in operations {
                    changes.push(Box::pin(operation.execute_confirmed(undo_manager, cx)).await?);
                }

                Change::Batched(changes)
            }
            // lint: expect(wildcard_match) only some variants matter here
            operation => {
                return operation.execute_confirmed(undo_manager, cx).await.map(Some);
            }
        };

        Ok(Some(change))
    }

    /// Skips confirmation, so a batch that trashes several files asks the user
    /// only once.
    async fn execute_confirmed(self, undo_manager: &Inner, cx: &mut AsyncApp) -> Result<Change, Exception> {
        let change = match self {
            Operation::Trash(project_path) => {
                let trash_id = undo_manager.trash_without_confirmation(&project_path, cx).await?;

                Change::Trashed(project_path.worktree_id, trash_id)
            }
            Operation::Rename(from, to) => {
                undo_manager.rename(&from, &to, cx).await?;
                Change::Renamed(from, to)
            }
            Operation::Restore(worktree_id, trash_id) => {
                let project_path = undo_manager.restore(worktree_id, trash_id, cx).await?;
                Change::Restored(project_path)
            }
            Operation::Batch(operations) => {
                let mut changes = Vec::new();

                for operation in operations {
                    changes.push(Box::pin(operation.execute_confirmed(undo_manager, cx)).await?);
                }

                Change::Batched(changes)
            }
            Operation::CreateDir(path) => {
                undo_manager.create_dir(&path, cx).await?;
                Change::DirCreated(path)
            }
            Operation::RemoveDir(path) => {
                undo_manager.remove_dir(&path, cx).await?;
                Change::DirRemoved(path)
            }
        };

        Ok(change)
    }

    fn trash_paths<'a>(&'a self, paths: &mut Vec<&'a ProjectPath>) {
        match self {
            Self::Trash(path) => paths.push(path),
            Self::Batch(operations) => {
                for operation in operations {
                    operation.trash_paths(paths);
                }
            }
            Self::Rename(..) | Self::Restore(..) | Self::CreateDir(..) | Self::RemoveDir(..) => {}
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Change {
    Created(ProjectPath),
    Trashed(WorktreeId, TrashId),
    Renamed(ProjectPath, ProjectPath),
    Restored(ProjectPath),
    Batched(Vec<Change>),
    DirCreated(ProjectPath),
    DirRemoved(ProjectPath),
}

impl Change {
    fn into_inverse(self) -> Operation {
        match self {
            Change::Created(project_path) | Change::Restored(project_path) => Operation::Trash(project_path),
            Change::Trashed(worktree_id, trash_id) => Operation::Restore(worktree_id, trash_id),
            Change::Renamed(from, to) => Operation::Rename(to, from),
            Change::DirCreated(path) => Operation::RemoveDir(path),
            Change::DirRemoved(path) => Operation::CreateDir(path),
            // Invert a batch in reverse so dependents go first, e.g. a file is
            // removed before the directory created for it.
            Change::Batched(changes) => Operation::Batch(changes.into_iter().rev().map(Change::into_inverse).collect()),
        }
    }
}

// Imagine pressing undo 10000+ times?!
const MAX_UNDO_OPERATIONS: usize = 10_000;

struct Inner {
    workspace: WeakEntity<Workspace>,
    panel: WeakEntity<ProjectPanel>,
    history: VecDeque<Change>,
    cursor: usize,
    /// Maximum number of operations to keep on the undo history.
    limit: usize,
    can_undo: Arc<AtomicBool>,
    can_redo: Arc<AtomicBool>,
    rx: mpsc::Receiver<UndoMessage>,
}

/// pls arc this.
#[derive(Clone)]
pub(crate) struct UndoManager {
    tx: mpsc::Sender<UndoMessage>,

    can_undo: Arc<AtomicBool>,
    can_redo: Arc<AtomicBool>,
}

impl UndoManager {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, panel: WeakEntity<ProjectPanel>, cx: &App) -> Self {
        let (tx, rx) = mpsc::channel(1024);
        let inner = Inner::new(workspace, panel, rx);

        let this = Self { tx, can_undo: Arc::clone(&inner.can_undo), can_redo: Arc::clone(&inner.can_redo) };

        cx.spawn(async move |cx| inner.manage_undo_and_redo(cx.clone()).await).detach();

        this
    }

    pub(crate) fn undo(&mut self) -> Result<(), Exception> {
        self.tx
            .try_send(UndoMessage::Undo)
            .map_err(|error| exception!("Undo and redo task can not keep up", source = error))
    }
    pub(crate) fn redo(&mut self) -> Result<(), Exception> {
        self.tx
            .try_send(UndoMessage::Redo)
            .map_err(|error| exception!("Undo and redo task can not keep up", source = error))
    }
    pub(crate) fn record(&mut self, changes: impl IntoIterator<Item = Change>) -> Result<(), Exception> {
        self.tx
            .try_send(UndoMessage::Changed(changes.into_iter().collect()))
            .map_err(|error| exception!("Undo and redo task can not keep up", source = error))
    }
    /// just for the UI, an undo may still fail if there are concurrent file
    /// operations happening.
    pub(crate) fn can_undo(&self) -> bool {
        self.can_undo.load(Ordering::Relaxed)
    }
    /// just for the UI, an undo may still fail if there are concurrent file
    /// operations happening.
    pub(crate) fn can_redo(&self) -> bool {
        self.can_redo.load(Ordering::Relaxed)
    }
}

#[derive(Debug)]
enum UndoMessage {
    Changed(Vec<Change>),
    Undo,
    Redo,
}

impl UndoMessage {
    const fn error_title(&self) -> &'static str {
        match self {
            UndoMessage::Changed(_) => "this is a bug in the manage_undo_and_redo task please report",
            UndoMessage::Undo => "Undo Failed",
            UndoMessage::Redo => "Redo Failed",
        }
    }
}

pub(crate) fn project_path_display(project: &Project, project_path: &ProjectPath, cx: &App) -> String {
    project.short_full_path_for_project_path(project_path, cx).unwrap_or_else(|| project_path.path.display().to_owned())
}

pub(crate) fn already_exists_error(err: &Exception) -> bool {
    err.code == Some(fs::error_code::ALREADY_EXISTS)
}

impl Inner {
    async fn manage_undo_and_redo(mut self, mut cx: AsyncApp) {
        loop {
            let Ok(new) = self.rx.recv().await else {
                // project panel got closed
                return;
            };

            let error_title = new.error_title();
            let res = match new {
                UndoMessage::Changed(changes) => {
                    self.record(changes);
                    Ok(())
                }
                UndoMessage::Undo => {
                    let res = self.undo(&mut cx).await;
                    self.panel.update(&mut cx, |_, cx| cx.notify()).ok();
                    res
                }
                UndoMessage::Redo => {
                    let res = self.redo(&mut cx).await;
                    self.panel.update(&mut cx, |_, cx| cx.notify()).ok();
                    res
                }
            };

            if let Err(e) = res {
                Self::show_error(error_title, self.workspace.clone(), format!("{e:#}"), &mut cx);
            }

            self.can_undo.store(self.can_undo(), Ordering::Relaxed);
            self.can_redo.store(self.can_redo(), Ordering::Relaxed);
        }
    }

    fn new(workspace: WeakEntity<Workspace>, panel: WeakEntity<ProjectPanel>, rx: mpsc::Receiver<UndoMessage>) -> Self {
        Self::new_with_limit(workspace, panel, MAX_UNDO_OPERATIONS, rx)
    }

    fn new_with_limit(
        workspace: WeakEntity<Workspace>,
        panel: WeakEntity<ProjectPanel>,
        limit: usize,
        rx: mpsc::Receiver<UndoMessage>,
    ) -> Self {
        Self {
            workspace,
            panel,
            history: VecDeque::new(),
            cursor: 0_usize,
            limit,
            can_undo: Arc::new(AtomicBool::new(false)),
            can_redo: Arc::new(AtomicBool::new(false)),
            rx,
        }
    }

    const fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    fn can_redo(&self) -> bool {
        self.cursor < self.history.len()
    }

    async fn undo(&mut self, cx: &mut AsyncApp) -> Result<(), Exception> {
        if !self.can_undo() {
            return Ok(());
        }

        // Step back even if undo fails, as the change is removed before executing,
        // or the cursor could point outside of the history.
        let before_cursor = self.cursor - 1;
        self.cursor -= 1; // take a step back into the past

        // Remove the change before executing its inverse, so a failure doesn't
        // leave the user stuck retrying it.
        let change = self.history.remove(before_cursor).expect("we can undo");
        let operation = change.clone().into_inverse();

        if let Some(undo_change) = operation.execute(self, cx).await? {
            self.history.insert(before_cursor, undo_change);
        } else {
            self.history.insert(before_cursor, change);
            self.cursor += 1;
        }

        Ok(())
    }

    async fn redo(&mut self, cx: &mut AsyncApp) -> Result<(), Exception> {
        if !self.can_redo() {
            return Ok(());
        }

        // Remove the change before executing its inverse, so a failure doesn't
        // leave the user stuck retrying it.
        let change = self.history.remove(self.cursor).expect("we can redo");
        let operation = change.clone().into_inverse();
        match operation.execute(self, cx).await? {
            Some(redo_change) => {
                self.history.insert(self.cursor, redo_change);
                self.cursor += 1;
            }
            None => self.history.insert(self.cursor, change),
        }
        Ok(())
    }

    /// Passed in changes will always be performed as a single step.
    fn record(&mut self, mut changes: Vec<Change>) {
        let change = match changes.len() {
            0 => return,
            1 => changes.remove(0),
            _ => Change::Batched(changes),
        };

        // When recording a new change, discard any changes that could still be
        // redone.
        if self.cursor < self.history.len() {
            self.history.drain(self.cursor..);
        }

        // Ensure that the number of recorded changes does not exceed the
        // maximum amount of tracked changes.
        if self.history.len() >= self.limit {
            self.history.pop_front();
        } else {
            self.cursor += 1;
        }

        self.history.push_back(change);
    }

    async fn rename(&self, from: &ProjectPath, to: &ProjectPath, cx: &mut AsyncApp) -> Result<CreatedEntry, Exception> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Err(exception!("Failed to obtain workspace."));
        };

        let (from_name, to_name) = workspace.update(cx, |workspace, cx| {
            let project = workspace.project().read(cx);

            (project_path_display(project, from, cx), project_path_display(project, to, cx))
        });

        // Rename also moves, so it is a rename only when both paths share a parent.
        let operation = if from.path.parent() == to.path.parent() { "rename" } else { "move" };

        let res: Result<Task<Result<CreatedEntry, Exception>>, Exception> = workspace.update(cx, |workspace, cx| {
            workspace.project().update(cx, |project, cx| {
                let entry_id = project
                    .entry_for_path(from, cx)
                    .map(|entry| entry.id)
                    .ok_or_else(|| exception!(format!("Failed to {operation} `{from_name}`. It no longer exists.")))?;

                Ok(project.rename_entry(entry_id, to.clone(), cx))
            })
        });

        res?.await.map_err(|err| {
            if already_exists_error(&err) {
                exception!(format!(
                    "Failed to {operation} `{from_name}` to `{to_name}`. A file or folder already exists there."
                ))
            } else {
                err
            }
        })
    }

    /// Creates an empty directory at `path`, doing nothing if it already
    /// exists.
    async fn create_dir(&self, path: &ProjectPath, cx: &mut AsyncApp) -> Result<(), Exception> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Err(exception!("Failed to obtain workspace."));
        };

        let task = workspace.update(cx, |workspace, cx| {
            workspace.project().update(cx, |project, cx| {
                if project.entry_for_path(path, cx).is_some() {
                    return None;
                }
                Some(project.create_entry(path.clone(), true, cx))
            })
        });

        if let Some(task) = task {
            task.await?;
        }

        Ok(())
    }

    /// Removes the directory at `path`, but only if it still exists and is
    /// empty; otherwise it is left in place.
    async fn remove_dir(&self, path: &ProjectPath, cx: &mut AsyncApp) -> Result<(), Exception> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Err(exception!("Failed to obtain workspace."));
        };

        let task = workspace.update(cx, |workspace, cx| {
            workspace.project().update(cx, |project, cx| {
                let worktree = project.worktree_for_id(path.worktree_id, cx)?;

                let entry_id = {
                    let worktree = worktree.read(cx);
                    let entry = worktree.entry_for_path(path.path.as_ref())?;
                    if !entry.is_dir() || worktree.child_entries(path.path.as_ref()).next().is_some() {
                        return None;
                    }
                    entry.id
                };

                project.delete_entry(entry_id, cx)
            })
        });

        if let Some(task) = task {
            task.await?;
        }

        Ok(())
    }

    /// The prompt lets the user save or discard unsaved changes. `Ok(None)` if the
    /// user cancels.
    async fn trash(&self, project_path: &ProjectPath, cx: &mut AsyncApp) -> Result<Option<TrashId>, Exception> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Err(exception!("Failed to obtain workspace."));
        };

        let name = workspace.update(cx, |workspace, cx| {
            let project = workspace.project().read(cx);

            project_path_display(project, project_path, cx)
        });

        if !self.confirm_trash(project_path, &name, cx).await? {
            return Ok(None);
        }

        self.trash_without_confirmation(project_path, cx).await.map(Some)
    }

    /// Same as [`Self::trash`] but proceeds without confirming if the user
    /// wishes to trash the file.
    async fn trash_without_confirmation(
        &self,
        project_path: &ProjectPath,
        cx: &mut AsyncApp,
    ) -> Result<TrashId, Exception> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Err(exception!("Failed to obtain workspace."));
        };

        let name = workspace.update(cx, |workspace, cx| {
            let project = workspace.project().read(cx);

            project_path_display(project, project_path, cx)
        });

        let task = workspace.update(cx, |workspace, cx| {
            workspace.project().update(cx, |project, cx| {
                let entry_id = project
                    .entry_for_path(project_path, cx)
                    .map(|entry| entry.id)
                    .ok_or_else(|| exception!(format!("Failed to trash `{name}`. It no longer exists.")))?;

                project.trash_entry(entry_id, cx).ok_or_else(|| exception!(format!("Failed to trash `{name}`.")))
            })
        })?;

        match task.await {
            Ok(trash_id) => Ok(trash_id),
            Err(err) => Err(err).map_err(|error| exception!(format!("Failed to trash `{name}`."), source = error)),
        }
    }

    async fn restore(
        &self,
        worktree_id: WorktreeId,
        trash_id: TrashId,
        cx: &mut AsyncApp,
    ) -> Result<ProjectPath, Exception> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Err(exception!("Failed to obtain workspace."));
        };

        let name = workspace
            .update(cx, |workspace, cx| {
                let project = workspace.project().read(cx);
                let original_path = project.fs().original_path_for_trash_id(trash_id)?;
                let original_name = original_path
                    .file_name()
                    .map_or_else(|| original_path.display().to_string(), |name| name.to_string_lossy().into_owned());

                let project_path = (|| {
                    let worktree = project.worktree_for_id(worktree_id, cx)?;
                    let worktree_abs_path = worktree.read(cx).abs_path();
                    let relative_path = original_path.strip_prefix(worktree_abs_path.as_ref()).ok()?;
                    let relative_path = RelPath::new(relative_path).ok()?;
                    Some(ProjectPath { worktree_id, path: relative_path.into_arc() })
                })();

                Some(
                    project_path.map_or(original_name, |project_path| project_path_display(project, &project_path, cx)),
                )
            })
            .unwrap_or_else(|| "item".to_owned());

        workspace
            .update(cx, |workspace, cx| {
                workspace.project().update(cx, |project, cx| project.restore_entry(worktree_id, trash_id, cx))
            })
            .await
            .map_err(|error| restore_error(&error, &name))
    }

    /// `error` is rendered as markdown, so backticked file names show as inline code.
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn show_error(title: impl Into<SharedString>, workspace: WeakEntity<Workspace>, error: String, cx: &mut AsyncApp) {
        let title = title.into();
        workspace
            .update(cx, move |workspace, cx| {
                let notification_id = NotificationId::Named(SharedString::new_static("project_panel_undo"));

                workspace.show_notification(&notification_id, cx, move |cx| {
                    cx.new(move |cx| {
                        let markdown = cx.new(|cx| Markdown::new(error.into(), None, None, cx));
                        MessageNotification::new_from_builder(cx, move |window, cx| {
                            MarkdownElement::new(markdown.clone(), markdown_style(window))
                                .text_size(TextSize::Default.rems(cx))
                                .into_any_element()
                        })
                        .with_title(title)
                    })
                });
            })
            .ok();
    }

    /// With unsaved changes the prompt asks whether to save or discard them.
    async fn confirm_trash(
        &self,
        project_path: &ProjectPath,
        name: &str,
        cx: &mut AsyncApp,
    ) -> Result<bool, Exception> {
        let open_item = self.workspace.update(cx, |workspace, cx| {
            workspace.panes().iter().find_map(|pane| {
                pane.read(cx).items().find_map(|item| {
                    (item.is_dirty(cx) && item.project_path(cx).iter().any(|item_path| item_path == project_path))
                        .then(|| (pane.clone(), item.boxed_clone()))
                })
            })
        })?;

        let Some((pane, item)) = open_item else {
            return self.trash_prompt(&[name], 0, cx).await;
        };

        let mut async_window_cx = self.panel.update_in(cx, |_panel, window, cx| window.to_async(cx))?;
        let project = self.panel.read_with(cx, |panel, _cx| panel.project.clone())?;

        Pane::save_item(project, pane, item.as_ref(), SaveIntent::Close, &mut async_window_cx).await
    }

    async fn confirm_batch_trash(&self, trash_paths: Vec<&ProjectPath>, cx: &mut AsyncApp) -> Result<bool, Exception> {
        let (names, dirty_buffers) = self.workspace.update(cx, |workspace, cx| {
            let project = workspace.project().read(cx);
            let dirty_buffers =
                project.dirty_buffers(cx).filter(|dirty_path| trash_paths.contains(&dirty_path)).count();
            let names = trash_paths
                .iter()
                .map(|project_path| project_path_display(project, project_path, cx))
                .collect::<Vec<_>>();

            (names, dirty_buffers)
        })?;

        self.trash_prompt(&names, dirty_buffers, cx).await
    }

    async fn trash_prompt<S>(&self, names: &[S], dirty_buffers: usize, cx: &mut AsyncApp) -> Result<bool, Exception>
    where
        S: AsRef<str>,
    {
        let prompt = RemovalPrompt::new(names, dirty_buffers);
        let answer = self
            .panel
            .update_in(cx, |_panel, window, _| {
                window.prompt(PromptLevel::Info, &prompt.message, None, &[prompt.confirmation_label, "Cancel"])
            })?
            .await?;

        Ok(answer == 0)
    }
}

fn restore_error(error: &Exception, name: &str) -> Exception {
    if error.code == Some(trash::error_code::RESTORE_COLLISION) {
        exception!(format!("Failed to restore `{name}`. Something already exists at its original location."))
    } else {
        exception!(format!("Failed to restore `{name}`. It may have been permanently deleted."))
    }
}

#[cfg(test)]
mod tests {
    use exception::exception;

    use super::already_exists_error;
    use super::restore_error;

    #[test]
    fn restore_error_tells_collision_from_other_failures() {
        let collision = exception!("taken", code = trash::error_code::RESTORE_COLLISION);
        let error = exception!("restore", source = collision);
        assert_eq!(
            restore_error(&error, "a").message,
            "Failed to restore `a`. Something already exists at its original location."
        );
        assert_eq!(
            restore_error(&exception!("gone"), "a").message,
            "Failed to restore `a`. It may have been permanently deleted."
        );
    }

    #[test]
    fn already_exists_error_finds_code_in_stack() {
        let exists = exception!("exists", code = fs::error_code::ALREADY_EXISTS);
        assert!(already_exists_error(&exception!("renaming", source = exists)));
        assert!(!already_exists_error(&exception!("missing", code = fs::error_code::NOT_FOUND)));
        assert!(!already_exists_error(&exception!("already exists")));
    }
}
