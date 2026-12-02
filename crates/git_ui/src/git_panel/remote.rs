use std::sync::Arc;

use anyhow::Context as _;
use git::repository::FetchOptions;
use git::repository::RebaseAction;
use git::repository::Remote;
use git::repository::RemoteCommandOutput;
use git::repository::Upstream;
use git::repository::UpstreamTracking;
use git_ui_core::notifications::open_output;
use gpui::App;
use gpui::Context;
use gpui::PromptLevel;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use icons::IconName;
use notifications::status_toast::StatusToast;
use ui::Color;
use ui::Icon;
use ui::IconSize;
use workspace::Workspace;

use super::GitPanel;
use super::RemoteOperationChanged;
use super::RemoteOperationKind;
use crate::remote_output;
use crate::remote_output::RemoteAction;
use crate::remote_output::SuccessMessage;

#[allow(clippy::type_complexity)]
fn clone_and_open(
    repo_url: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &Window,
    cx: &App,
    on_success: Arc<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + Send + Sync + 'static>,
) {
    let destination_prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Select as Repository Destination".into()),
    });

    window
        .spawn(cx, async move |cx| {
            let mut paths = destination_prompt.await.ok()?.ok()??;
            let mut destination_dir = paths.pop()?;

            let repo_name = repo_url
                .split('/')
                .next_back()
                .map_or("repository", |name| name.strip_suffix(".git").unwrap_or(name))
                .to_owned();

            let clone_task = workspace
                .update(cx, |_, cx| {
                    let fs = fs::Fs::global(cx);
                    let destination_dir = destination_dir.clone();
                    let repo_url = repo_url.clone();
                    cx.spawn(async move |_workspace, _cx| fs.git_clone(destination_dir.as_path(), &repo_url).await)
                })
                .ok()?;

            if let Err(error) = clone_task.await {
                workspace
                    .update(cx, |workspace, cx| {
                        let toast = StatusToast::new(error.to_string(), cx, |this, _| {
                            this.icon(Icon::new(IconName::XCircle).size(IconSize::Small).color(Color::Error))
                                .dismiss_button(true)
                        });
                        workspace.toggle_status_toast(toast, cx);
                    })
                    .log_err();
                return None;
            }

            let has_worktrees = workspace
                .read_with(cx, |workspace, cx| workspace.project().read(cx).worktrees(cx).next().is_some())
                .ok()?;

            let prompt_answer = if has_worktrees {
                cx.update(|window, _| {
                    window.prompt(
                        PromptLevel::Info,
                        &format!("Git Clone: {repo_name}"),
                        None,
                        &["Add repo to project", "Open repo in new project"],
                    )
                })
                .ok()?
                .await
                .ok()?
            } else {
                // Don't ask if project is empty
                0
            };

            destination_dir.push(&repo_name);

            match prompt_answer {
                0 => {
                    workspace
                        .update_in(cx, |workspace, window, cx| {
                            let create_task = workspace
                                .project()
                                .update(cx, |project, cx| project.create_worktree(destination_dir.as_path(), true, cx));

                            let workspace_weak = cx.weak_entity();
                            let on_success = Arc::clone(&on_success);
                            cx.spawn_in(window, async move |_window, cx| {
                                if create_task.await.log_err().is_some() {
                                    workspace_weak
                                        .update_in(cx, |workspace, window, cx| {
                                            (on_success)(workspace, window, cx);
                                        })
                                        .ok();
                                }
                            })
                            .detach();
                        })
                        .ok()?;
                }
                1 => {
                    workspace
                        .update(cx, move |_, cx| {
                            let destination_path = destination_dir.clone();
                            let on_success = Arc::clone(&on_success);

                            workspace::open_new(workspace::OpenOptions::default(), cx, move |workspace, window, cx| {
                                cx.activate(true);

                                let create_task = workspace.project().update(cx, |project, cx| {
                                    project.create_worktree(destination_path.as_path(), true, cx)
                                });

                                let workspace_weak = cx.weak_entity();
                                cx.spawn_in(window, async move |_window, cx| {
                                    if create_task.await.log_err().is_some() {
                                        workspace_weak
                                            .update_in(cx, |workspace, window, cx| {
                                                (on_success)(workspace, window, cx);
                                            })
                                            .ok();
                                    }
                                })
                                .detach();
                            })
                            .detach();
                        })
                        .ok();
                }
                _ => {}
            }

            Some(())
        })
        .detach();
}

impl GitPanel {
    /// Fetches every remote.
    pub(crate) fn fetch(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.can_push_and_pull(cx) {
            return;
        }

        let Some(repo) = self.active_repository.clone() else {
            return;
        };
        if !self.start_remote_operation(RemoteOperationKind::Fetch, cx) {
            return;
        }

        let this = cx.weak_entity();
        window
            .spawn(cx, async move |cx| {
                let _clear_pending_remote_operation = cx.on_drop(&this, |this, cx| {
                    this.clear_remote_operation(cx);
                });

                let remote_message = repo.update(cx, |repo, cx| repo.fetch(FetchOptions::All, cx)).await?;
                this.update(cx, |this, cx| match remote_message {
                    Ok(remote_message) => this.show_remote_output(RemoteAction::Fetch, remote_message, cx),
                    Err(e) => {
                        log::error!("Error while fetching {e:?}");
                        this.show_error_toast(RemoteAction::Fetch.name(), e, cx);
                    }
                })
                .ok();
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    }

    pub(crate) fn git_clone(&self, repo: String, window: &Window, cx: &Context<Self>) {
        let workspace = self.workspace.clone();

        clone_and_open(repo.into(), workspace, window, cx, Arc::new(|_workspace: &mut Workspace, _window, _cx| {}));
    }

    pub(crate) fn pull(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.can_push_and_pull(cx) {
            return;
        }
        let Some(repo) = self.active_repository.clone() else {
            return;
        };
        let Some(branch) = repo.read(cx).branch.clone() else {
            return;
        };
        if !self.start_remote_operation(RemoteOperationKind::Pull, cx) {
            return;
        }

        let remote = self.get_remote(false, cx);
        cx.spawn_in(window, async move |this, cx| {
            let _clear_pending_remote_operation = cx.on_drop(&this, |this, cx| {
                this.clear_remote_operation(cx);
            });

            let remote = match remote.await {
                Ok(remote) => remote,
                Err(e) => {
                    log::error!("Failed to get current remote: {e}");
                    this.update(cx, |this, cx| this.show_error_toast("pull", e, cx)).ok();
                    return Ok(());
                }
            };

            // Autostash rewrites files on disk, which would leave dirty buffers
            // in conflict with them.
            let saved = this.update_in(cx, |this, window, cx| this.save_dirty_files(window, cx))??;
            if !saved.await? {
                return Ok(());
            }

            let branch_name = branch.upstream.is_none().then(|| branch.name().to_owned().into());

            let pull = repo.update(cx, |repo, cx| repo.pull(branch_name, remote.name.clone(), cx));

            let remote_message = pull.await?;

            let action = RemoteAction::Pull(remote);
            this.update(cx, |this, cx| match remote_message {
                Ok(remote_message) => this.show_remote_output(action, remote_message, cx),
                Err(e) => {
                    log::error!("Error while pulling {e:?}");
                    this.show_error_toast(action.name(), e, cx);
                }
            })
            .ok();

            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    pub(crate) fn push(&mut self, tags: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.can_push_and_pull(cx) {
            return;
        }
        let Some(repo) = self.active_repository.clone() else {
            return;
        };
        let Some(branch) = repo.read(cx).branch.clone() else {
            return;
        };
        if !self.start_remote_operation(RemoteOperationKind::Push, cx) {
            return;
        }

        let set_upstream = matches!(branch.upstream, Some(Upstream { tracking: UpstreamTracking::Gone, .. }) | None);
        let remote = self.get_remote(true, cx);

        cx.spawn_in(window, async move |this, cx| {
            let _clear_pending_remote_operation = cx.on_drop(&this, |this, cx| {
                this.clear_remote_operation(cx);
            });

            let remote = match remote.await {
                Ok(remote) => remote,
                Err(e) => {
                    log::error!("Failed to get current remote: {e}");
                    this.update(cx, |this, cx| this.show_error_toast("push", e, cx)).ok();
                    return Ok(());
                }
            };

            let push = repo.update(cx, |repo, cx| {
                repo.push(
                    branch.name().to_owned().into(),
                    branch
                        .upstream
                        .as_ref()
                        .filter(|u| matches!(u.tracking, UpstreamTracking::Tracked(_)))
                        .and_then(|u| u.branch_name())
                        .unwrap_or_else(|| branch.name())
                        .to_owned()
                        .into(),
                    remote.name.clone(),
                    set_upstream,
                    tags,
                    cx,
                )
            });

            let remote_output = push.await?;

            let action = RemoteAction::Push(branch.name().to_owned().into(), remote);
            this.update(cx, |this, cx| match remote_output {
                Ok(remote_message) => this.show_remote_output(action, remote_message, cx),
                Err(e) => {
                    log::error!("Error while pushing {e:?}");
                    this.show_error_toast(action.name(), e, cx);
                }
            })?;

            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    /// Updates git's configuration, adding the directory of the current
    /// worktree to the `safe.directory` config, ensuring that, even if the user
    /// that's running the application is not the owner of `.git/`, it can still
    /// read the repository's contents.
    pub(super) fn add_safe_directory(&self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(active_repository) = &self.active_repository else {
            return;
        };

        let path = active_repository.update(cx, |repository, _cx| repository.snapshot().work_directory_abs_path);

        let Some(path_str) = path.to_str() else {
            return;
        };
        let args = vec![
            String::from("--global"),
            String::from("--add"),
            String::from("safe.directory"),
            String::from(path_str),
        ];
        let git_config = self.project.read(cx).git_config(path, args, cx);
        // On success the global git config watcher rescans the repositories.
        cx.spawn(async move |git_panel, cx| {
            if let Err(error) = git_config.await {
                git_panel.update(cx, |git_panel, cx| git_panel.show_error_toast("config", error, cx)).ok();
            }
        })
        .detach();
    }

    pub(super) fn can_push_and_pull(&self, cx: &App) -> bool {
        !self.rebase_in_progress(cx)
    }

    /// A rebase is stopped on conflicts: only resolving, continuing or
    /// aborting applies until it ends.
    pub(super) fn rebase_in_progress(&self, cx: &App) -> bool {
        self.active_repository.as_ref().is_some_and(|repo| repo.read(cx).merge.rebase_in_progress)
    }

    fn save_dirty_files(&self, window: &Window, cx: &mut Context<Self>) -> anyhow::Result<Task<anyhow::Result<bool>>> {
        self.workspace.update(cx, |workspace, cx| workspace.save_dirty_files(window, cx))
    }

    pub(crate) fn rebase(&mut self, action: RebaseAction, window: &Window, cx: &mut Context<Self>) {
        let Some(repo) = self.active_repository.clone() else {
            return;
        };
        if !self.rebase_in_progress(cx) || (action == RebaseAction::Continue && self.has_unstaged_conflicts()) {
            return;
        }
        if !self.start_remote_operation(RemoteOperationKind::Rebase, cx) {
            return;
        }

        cx.spawn_in(window, async move |this, cx| {
            let _clear_pending_remote_operation = cx.on_drop(&this, |this, cx| {
                this.clear_remote_operation(cx);
            });

            // Both ways out rewrite files on disk.
            let saved = this.update_in(cx, |this, window, cx| this.save_dirty_files(window, cx))??;
            if !saved.await? {
                return Ok(());
            }

            let output = repo.update(cx, |repo, _| repo.rebase(action)).await?;
            this.update(cx, |this, cx| match output {
                Ok(output) => this.show_remote_output(RemoteAction::Rebase(action), output, cx),
                Err(e) => this.show_error_toast(action.name(), e, cx),
            })
            .ok();

            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn start_remote_operation(&mut self, kind: RemoteOperationKind, cx: &mut Context<Self>) -> bool {
        if self.pending_remote_operation.is_some() {
            return false;
        }

        self.pending_remote_operation = Some(kind);
        cx.emit(RemoteOperationChanged);
        cx.notify();
        true
    }

    fn clear_remote_operation(&mut self, cx: &mut Context<Self>) {
        self.pending_remote_operation.take();
        cx.emit(RemoteOperationChanged);
        cx.notify();
    }

    /// The remote Pull and Push use: the branch's own, else the repository's
    /// only one, else `origin`.
    fn get_remote(
        &self,
        is_push: bool,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = anyhow::Result<Remote>> + use<> {
        let remotes = self.active_repository.as_ref().context("No active repository").and_then(|repo| {
            repo.update(cx, |repo, _| {
                let branch = repo.branch.as_ref().context("No active branch")?;
                anyhow::Ok(repo.get_remotes(branch.name().to_owned(), is_push))
            })
        });
        async move { only_remote(remotes?.await??) }
    }

    fn show_remote_output(&self, action: RemoteAction, info: RemoteCommandOutput, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };

        workspace.update(cx, |workspace, cx| {
            let SuccessMessage { message, style } = remote_output::format_output(&action, info);
            let workspace_weak = cx.weak_entity();
            let operation = action.name();

            let status_toast = StatusToast::new(message, cx, move |this, _cx| {
                use remote_output::SuccessStyle::Toast;
                use remote_output::SuccessStyle::ToastWithLog;
                let this = this.icon(Icon::new(IconName::GitBranch).size(IconSize::Small).color(Color::Muted));
                match style {
                    Toast => this,
                    ToastWithLog { output } => this.action("View Log", move |window, cx| {
                        let output = output.clone();
                        let output = format!("stdout:\n{}\nstderr:\n{}", output.stdout, output.stderr);
                        workspace_weak
                            .update(cx, move |workspace, cx| open_output(operation, workspace, &output, window, cx))
                            .ok();
                    }),
                }
                .dismiss_button(true)
            });
            workspace.toggle_status_toast(status_toast, cx);
        });
    }
}

/// Pull and Push never ask which remote to use: among several candidates (a branch
/// without a configured remote in a repository with several) it is `origin`, as
/// git itself defaults to, and an error when there is no `origin`.
fn only_remote(mut remotes: Vec<Remote>) -> anyhow::Result<Remote> {
    match remotes.len() {
        0 => anyhow::bail!("No remote: add one with `git remote add <name> <url>`"),
        1 => Ok(remotes.remove(0)),
        _ => remotes
            .into_iter()
            .find(|remote| remote.name == "origin")
            .context("Several remotes, none set for this branch and no `origin`: run `git push -u <remote> <branch>`"),
    }
}

#[cfg(test)]
mod tests {
    use git::repository::Remote;

    use super::only_remote;

    #[test]
    fn only_remote_works() {
        let remote = |name: &'static str| Remote { name: name.into() };
        only_remote(Vec::new()).unwrap_err();
        assert_eq!(only_remote(vec![remote("origin")]).unwrap().name, "origin");
        assert_eq!(only_remote(vec![remote("fork"), remote("origin")]).unwrap().name, "origin");
        only_remote(vec![remote("upstream"), remote("fork")]).unwrap_err();
    }
}
