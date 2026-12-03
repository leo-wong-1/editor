use std::time::Duration;

use anyhow::anyhow;
use editor::Editor;
use editor::actions::DiffClipboardWithSelectionData;
use git::Worktree;
use git_ui_core::worktree_picker::WorktreePicker;
use git_ui_core::worktree_service;
use workspace::Toast;
use workspace::notifications::NotificationId;

mod blame_ui;

use actions::menu::Cancel;
use actions::menu::Confirm;
use git::Oid;
use git::repository::Branch;
use git::repository::CommitDetails;
use git::repository::RebaseAction;
use git::repository::Upstream;
use git::repository::UpstreamTracking;
use git::repository::UpstreamTrackingStatus;
use git::status::FileStatus;
use gpui::Action;
use gpui::Anchor;
use gpui::AnyView;
use gpui::App;
use gpui::AppContext as _;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::DismissEvent;
use gpui::ElementId;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use gpui::px;
use gpui::rems;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use icons::IconName;
use notifications::status_toast::StatusToast;
use project::git_store::Repository;
use project_diff::ProjectDiff;
use time::OffsetDateTime;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonLike;
use ui::ButtonSize;
use ui::ButtonStyle;
use ui::Clickable as _;
use ui::Color;
use ui::CommonAnimationExt as _;
use ui::ContextMenu;
use ui::Disableable as _;
use ui::ElevationIndex;
use ui::FixedWidth as _;
use ui::Headline;
use ui::HeadlineSize;
use ui::Icon;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::LineHeightStyle;
use ui::PopoverMenu;
use ui::PopoverMenuHandle;
use ui::SelectableButton as _;
use ui::SplitButton;
use ui::StyledExt as _;
use ui::TintColor;
use ui::Tooltip;
use ui::h_flex;
use ui::rems_from_px;
use ui::v_flex;
use workspace::ModalView;
use workspace::OpenMode;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::notifications::DetachAndPromptErr as _;
use workspace::notifications::NotifyTaskExt as _;

use crate::commit_view::CommitView;
use crate::file_list::GitStatusEntry;
use crate::git_panel::GitPanel;
use crate::git_panel::RemoteOperationKind;
use crate::solo_diff_view::SoloDiffView;
use crate::text_diff_view::TextDiffView;

pub mod branch_diff;
pub mod branch_picker;
mod commit_context_menu;
mod commit_details_panel;
mod commit_tooltip;
pub mod commit_view;
mod conflict_view;
mod diff_multibuffer;
pub mod file_list;
pub mod git_graph;
pub mod git_panel;
mod git_panel_view_options;
mod git_picker;
pub mod multi_diff_view;
pub mod project_diff;
pub(crate) mod remote_output;
mod revision_semantics;
pub mod solo_diff_view;
pub mod stash_picker;
mod text_diff_view;

pub fn init(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
    editor::set_blame_renderer(blame_ui::GitBlameRenderer, cx);
    commit_view::init(workspace_actions);
    git_graph::init(workspace_actions, cx);

    git_ui_core::set_branch_picker_builder(
        |workspace, repository, window, cx| {
            let picker =
                git_picker::popover(workspace, repository, git_picker::GitPickerTab::Branches, rems(34.), window, cx);
            cx.new(|cx| git_ui_core::GitPickerPopover::new(picker, cx))
        },
        cx,
    );

    git_ui_core::set_file_history_opener(
        |workspace, project_path, window, cx| {
            let Some((repo_id, log_source)) =
                git_graph::resolve_file_history_target_from_project_path(workspace, project_path, cx)
            else {
                return;
            };
            let git_store = workspace.project().read(cx).git_store().clone();
            git_graph::open_or_reuse_graph(workspace, repo_id, git_store, log_source, None, window, cx);
        },
        cx,
    );

    cx.observe_new(|editor: &mut Editor, _, cx| {
        conflict_view::register_editor(editor, editor.buffer().clone(), cx);
    })
    .detach();

    ProjectDiff::register(workspace_actions, cx);
    branch_diff::BranchDiff::register(workspace_actions, cx);
    git_panel::register(workspace_actions);
    git_picker::register(workspace_actions);

    workspace_actions.register_action(|workspace, action: &git::CreateWorktree, window, cx| {
        worktree_service::handle_create_worktree(workspace, action, window, None, cx);
    });
    workspace_actions.register_action(|workspace, action: &git::SwitchWorktree, window, cx| {
        worktree_service::handle_switch_worktree(workspace, action, window, None, cx);
    });

    workspace_actions.register_action(|workspace, _: &Worktree, window, cx| {
        let focused_dock = workspace.focused_dock_position(window, cx);
        let project = workspace.project().clone();
        let workspace_handle = workspace.weak_handle();
        workspace.toggle_modal(window, cx, |window, cx| {
            WorktreePicker::new_modal(project, workspace_handle, focused_dock, window, cx)
        });
    });

    workspace_actions.register_action(|workspace, action: &git::OpenWorktreeInNewWindow, window, cx| {
        let path = action.path.clone();
        workspace.open_workspace_for_paths(OpenMode::NewWindow, vec![path], window, cx).detach_and_log_err(cx);
    });

    workspace_actions.register_action(|workspace, _: &git::Fetch, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.fetch(window, cx);
        });
    });
    workspace_actions.register_action(|workspace, _: &git::Push, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.push(false, window, cx);
        });
    });
    workspace_actions.register_action(|workspace, _: &git::PushWithTags, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.push(true, window, cx);
        });
    });
    workspace_actions.register_action(|workspace, _: &git::Pull, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.pull(window, cx);
        });
    });

    workspace_actions.register_action(|workspace, _: &git::RebaseContinue, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| panel.rebase(RebaseAction::Continue, window, cx));
    });
    workspace_actions.register_action(|workspace, _: &git::RebaseAbort, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| panel.rebase(RebaseAction::Abort, window, cx));
    });

    workspace_actions.register_action(|workspace, action: &git::StashAll, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.stash_all(action, window, cx);
        });
    });
    workspace_actions.register_action(|workspace, action: &git::StashTracked, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.stash_tracked(action, window, cx);
        });
    });
    workspace_actions.register_action(|workspace, action: &git::StashPop, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.stash_pop(action, window, cx);
        });
    });
    workspace_actions.register_action(|workspace, action: &git::StashApply, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.stash_apply(action, window, cx);
        });
    });
    workspace_actions.register_action(|workspace, action: &git::StageAll, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.stage_all(action, window, cx);
        });
    });
    workspace_actions.register_action(|workspace, action: &git::UnstageAll, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.unstage_all(action, window, cx);
        });
    });
    workspace_actions.register_action(|workspace, _: &git::Uncommit, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };
        panel.update(cx, |panel, cx| {
            panel.uncommit(window, cx);
        });
    });
    workspace_actions.register_action(|workspace, _action: &git::Clone, window, cx| {
        let Some(panel) = workspace.panel::<GitPanel>(cx) else {
            return;
        };

        workspace.toggle_modal(window, cx, |window, cx| GitCloneModal::show(panel, window, cx));
    });
    workspace_actions.register_action(|workspace, _: &git::OpenModifiedFiles, window, cx| {
        open_modified_files(workspace, window, cx);
    });
    // Whether the active file has changes is resolved by the handler, not per frame.
    workspace_actions.register_action_if(
        git_graph::has_active_repository,
        |workspace, _: &git::OpenFileDiff, window, cx| {
            if let Some((entry, repository)) = file_diff_entry(workspace, cx) {
                open_file_diff(entry, repository, workspace.weak_handle(), window, cx);
            } else {
                cx.propagate();
            }
        },
    );
    workspace_actions.register_action(|workspace, _: &git::RenameBranch, window, cx| {
        rename_current_branch(workspace, window, cx);
    });
    workspace_actions.register_action(|workspace, _: &git::CreateTagAtHead, window, cx| {
        create_tag_at_head(workspace, window, cx);
    });
    workspace_actions.register_action(|workspace, _: &git::CopyBranchName, _, cx| {
        copy_branch_name(workspace, cx);
    });
    workspace_actions.register_action(show_ref_picker);
    workspace_actions.register_action(|workspace, action: &DiffClipboardWithSelectionData, window, cx| {
        if let Some(task) = TextDiffView::open(action, workspace, window, cx) {
            task.detach();
        }
    });
}

fn open_file_diff(
    entry: GitStatusEntry,
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    window: &Window,
    cx: &mut App,
) {
    window.defer(cx, move |window, cx| {
        SoloDiffView::open_or_focus(entry, repository, workspace.clone(), window, cx)
            .detach_and_notify_err(workspace, window, cx);
    });
}

fn file_diff_entry(workspace: &Workspace, cx: &App) -> Option<(GitStatusEntry, Entity<Repository>)> {
    let project_path = workspace.active_item(cx)?.project_path(cx)?;

    workspace.project().read(cx).repositories(cx).values().find_map(|repository| {
        let repo_path = repository.read(cx).project_path_to_repo_path(&project_path, cx)?;
        let status_entry = repository.read(cx).status_for_path(&repo_path)?;
        Some((
            GitStatusEntry {
                repo_path,
                status: status_entry.status,
                staging: status_entry.status.staging(),
                diff_stat: status_entry.diff_stat,
            },
            repository.clone(),
        ))
    })
}

fn open_modified_files(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(panel) = workspace.panel::<GitPanel>(cx) else {
        return;
    };
    let modified_paths: Vec<_> = panel.update(cx, |panel, cx| {
        let Some(repo) = panel.active_repository.as_ref() else {
            return Vec::new();
        };
        let repo = repo.read(cx);
        repo.cached_status()
            .filter_map(|entry| {
                if entry.status.is_modified() { repo.repo_path_to_project_path(&entry.repo_path, cx) } else { None }
            })
            .collect()
    });
    for path in modified_paths {
        workspace.open_path(path, None, true, window, cx).detach();
    }
}

fn git_status_icon(status: FileStatus) -> impl IntoElement {
    GitStatusIcon::new(status)
}

struct RenameBranchModal {
    current_branch: SharedString,
    editor: Entity<Editor>,
    repo: Entity<Repository>,
}

impl RenameBranchModal {
    fn new(current_branch: String, repo: Entity<Repository>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_text(current_branch.clone(), window, cx);
            editor
        });
        Self { current_branch: current_branch.into(), editor, repo }
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let new_name = branch_picker::normalize_branch_name(&self.editor.read(cx).text(cx));
        if new_name.is_empty() || new_name == self.current_branch.as_ref() {
            cx.emit(DismissEvent);
            return;
        }

        let repo = self.repo.clone();
        let current_branch = self.current_branch.to_string();
        cx.spawn(async move |_, cx| {
            match repo.update(cx, |repo, _| repo.rename_branch(current_branch, new_name.clone())).await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => Err(error),
                Err(_) => Err(anyhow!("Operation was canceled")),
            }
        })
        .detach_and_prompt_err("Failed to rename branch", window, cx, |_| None);
        cx.emit(DismissEvent);
    }
}

impl EventEmitter<DismissEvent> for RenameBranchModal {}
impl ModalView for RenameBranchModal {}
impl Focusable for RenameBranchModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

static RENAME_BRANCH_MODAL_ACTIONS: std::sync::LazyLock<gpui::ActionTable<RenameBranchModal>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<RenameBranchModal>::default();
        t.add(RenameBranchModal::cancel);
        t.add(RenameBranchModal::confirm);
        t
    });

impl Render for RenameBranchModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("RenameBranchModal")
            .action_table(&cx.entity(), &RENAME_BRANCH_MODAL_ACTIONS)
            .elevation_2()
            .w(rems(34.))
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .w_full()
                    .gap_1p5()
                    .child(Icon::new(IconName::GitBranch).size(IconSize::XSmall))
                    .child(
                        Headline::new(format!("Rename Branch ({})", self.current_branch)).size(HeadlineSize::XSmall),
                    ),
            )
            .child(div().px_3().pb_3().w_full().child(self.editor.clone()))
    }
}

struct CreateTagModal {
    commit: Oid,
    at_head: bool,
    editor: Entity<Editor>,
    repo: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
}

impl CreateTagModal {
    fn new(
        commit: Oid,
        at_head: bool,
        repo: Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Tag name", window, cx);
            editor
        });
        Self { commit, at_head, editor, repo, workspace }
    }

    fn tag_target_commit_label(&self) -> String {
        let short_sha = self.commit.display_short();

        if self.at_head {
            return format!("{short_sha} (HEAD)");
        }

        short_sha
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let tag_name = self.editor.read(cx).text(cx).trim().to_owned();
        if tag_name.is_empty() {
            return;
        }

        let repo = self.repo.clone();
        let commit = self.commit.to_string();
        let workspace = self.workspace.clone();
        let success_message = format!("Created tag \"{tag_name}\" at {}", self.tag_target_commit_label());
        cx.spawn(async move |_, cx| {
            repo.update(cx, |repo, _| repo.create_tag(tag_name, commit)).await??;

            workspace
                .update(cx, |workspace, cx| {
                    let toast = StatusToast::new(success_message, cx, |this, _| this);
                    workspace.toggle_status_toast(toast, cx);
                })
                .log_err();
            Ok(())
        })
        .detach_and_prompt_err("Failed to create tag", window, cx, |error| Some(error.to_string()));
        cx.emit(DismissEvent);
    }
}

impl EventEmitter<DismissEvent> for CreateTagModal {}
impl ModalView for CreateTagModal {}
impl Focusable for CreateTagModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

static CREATE_TAG_MODAL_ACTIONS: std::sync::LazyLock<gpui::ActionTable<CreateTagModal>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<CreateTagModal>::default();
        t.add(CreateTagModal::cancel);
        t.add(CreateTagModal::confirm);
        t
    });

impl Render for CreateTagModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = format!("Create Tag at {}", self.tag_target_commit_label());
        v_flex()
            .key_context("CreateTagModal")
            .action_table(&cx.entity(), &CREATE_TAG_MODAL_ACTIONS)
            .elevation_2()
            .w(rems(34.))
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .w_full()
                    .gap_1p5()
                    .child(Icon::new(IconName::GitCommit).size(IconSize::XSmall))
                    .child(Headline::new(title).size(HeadlineSize::XSmall)),
            )
            .child(div().px_3().pb_3().w_full().child(self.editor.clone()))
    }
}

fn rename_current_branch(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(panel) = workspace.panel::<GitPanel>(cx) else {
        return;
    };
    let current_branch: Option<String> = panel.update(cx, |panel, cx| {
        let repo = panel.active_repository.as_ref()?;
        let repo = repo.read(cx);
        repo.branch.as_ref().map(|branch| branch.name().to_owned())
    });

    let Some(current_branch_name) = current_branch else {
        return;
    };

    let repo = panel.read(cx).active_repository.clone();
    let Some(repo) = repo else {
        return;
    };

    workspace.toggle_modal(window, cx, |window, cx| RenameBranchModal::new(current_branch_name, repo, window, cx));
}

fn create_tag_at_head(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(repo) = workspace.project().read(cx).active_repository(cx) else {
        return;
    };
    let Some(commit) = repo.read(cx).head_commit.as_ref().and_then(|commit| Oid::try_from(commit.sha.as_ref()).ok())
    else {
        return;
    };
    create_tag_at_commit(commit, true, repo, workspace, window, cx);
}

pub(crate) fn create_tag_at_commit(
    commit: Oid,
    at_head: bool,
    repo: Entity<Repository>,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let workspace_handle = cx.weak_entity();
    workspace.toggle_modal(window, cx, |window, cx| {
        CreateTagModal::new(commit, at_head, repo, workspace_handle, window, cx)
    });
}

/// Deletes a local tag, e.g. to create it again on another commit. The toast
/// names the commit it was on, should it be wanted back.
pub(crate) fn delete_tag(
    tag_name: SharedString,
    repo: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    window: &Window,
    cx: &App,
) {
    window
        .spawn(cx, async move |cx| {
            repo.update(cx, |repo, _| repo.delete_tag(tag_name.to_string())).await??;

            workspace
                .update(cx, |workspace, cx| {
                    let toast = StatusToast::new(format!("Deleted tag \"{tag_name}\""), cx, |this, _| this);
                    workspace.toggle_status_toast(toast, cx);
                })
                .log_err();
            anyhow::Ok(())
        })
        .detach_and_prompt_err("Failed to delete tag", window, cx, |error| Some(error.to_string()));
}

fn copy_branch_name(workspace: &Workspace, cx: &mut Context<Workspace>) {
    let Some(panel) = workspace.panel::<GitPanel>(cx) else {
        return;
    };
    let branch_name = panel.update(cx, |panel, cx| {
        let repo = panel.active_repository.as_ref()?;
        let repo = repo.read(cx);
        repo.branch.as_ref().map(|branch| branch.name().to_owned())
    });
    if let Some(name) = branch_name {
        cx.write_to_clipboard(ClipboardItem::new_string(name));
    }
}

struct RefPickerModal {
    editor: Entity<Editor>,
    repo: Entity<Repository>,
    workspace: Entity<Workspace>,
    commit_details: Option<CommitDetails>,
    lookup_task: Option<Task<()>>,
    _editor_subscription: Subscription,
}

impl RefPickerModal {
    fn new(
        repo: Entity<Repository>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Enter git ref...", window, cx);
            editor
        });

        let _editor_subscription =
            cx.subscribe_in(&editor, window, |this, _editor, event: &editor::EditorEvent, window, cx| {
                if matches!(event, editor::EditorEvent::BufferEdited(_)) {
                    this.lookup_commit_details(window, cx);
                }
            });

        Self { editor, repo, workspace, commit_details: None, lookup_task: None, _editor_subscription }
    }

    fn lookup_commit_details(&mut self, window: &Window, cx: &mut Context<Self>) {
        let git_ref = self.editor.read(cx).text(cx);
        let git_ref = git_ref.trim().to_owned();

        if git_ref.is_empty() {
            self.commit_details = None;
            cx.notify();
            return;
        }

        let repo = self.repo.clone();
        self.lookup_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;

            let show_result = repo.update(cx, |repo, _| repo.show(git_ref.clone())).await.ok();

            if let Some(show_future) = show_result {
                if let Ok(details) = show_future {
                    this.update(cx, |this, cx| {
                        this.commit_details = Some(details);
                        cx.notify();
                    })
                    .ok();
                } else {
                    this.update(cx, |this, cx| {
                        this.commit_details = None;
                        cx.notify();
                    })
                    .ok();
                }
            }
        }));
    }

    fn cancel(&mut self, _: &Cancel, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        let git_ref = self.editor.read(cx).text(cx);
        let git_ref = git_ref.trim();

        if git_ref.is_empty() {
            cx.emit(DismissEvent);
            return;
        }

        let git_ref_string = git_ref.to_owned();

        let repo = self.repo.clone();
        let workspace = self.workspace.clone();

        window
            .spawn(cx, async move |cx| -> anyhow::Result<()> {
                let show_future = repo.update(cx, |repo, _| repo.show(git_ref_string.clone()));
                let show_result = show_future.await;

                match show_result {
                    Ok(Ok(details)) => {
                        workspace.update_in(cx, |workspace, window, cx| {
                            CommitView::open(
                                details.sha.to_string(),
                                repo.downgrade(),
                                workspace.weak_handle(),
                                None,
                                None,
                                window,
                                cx,
                            );
                        })?;
                    }
                    Ok(Err(_)) | Err(_) => {
                        workspace.update(cx, |workspace, cx| {
                            let error = anyhow::anyhow!("View commit failed");
                            Self::show_git_error_toast(&git_ref_string, error, workspace, cx);
                        });
                    }
                }

                Ok(())
            })
            .detach();
        cx.emit(DismissEvent);
    }

    fn show_git_error_toast(
        _git_ref: &str,
        error: anyhow::Error,
        workspace: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let toast = Toast::new(NotificationId::unique::<()>(), error.to_string());
        workspace.show_toast(toast, cx);
    }
}

impl EventEmitter<DismissEvent> for RefPickerModal {}
impl ModalView for RefPickerModal {}
impl Focusable for RefPickerModal {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

static REF_PICKER_MODAL_ACTIONS: std::sync::LazyLock<gpui::ActionTable<RefPickerModal>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<RefPickerModal>::default();
        t.add(RefPickerModal::cancel);
        t.add(RefPickerModal::confirm);
        t
    });

impl Render for RefPickerModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_commit_details = self.commit_details.is_some();
        let commit_preview = self.commit_details.as_ref().map(|details| {
            let commit_time = OffsetDateTime::from_unix_timestamp(details.commit_timestamp)
                .unwrap_or_else(|_| OffsetDateTime::now_utc());
            let local_offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
            let formatted_time = time_format::format_localized_timestamp(
                commit_time,
                OffsetDateTime::now_utc(),
                local_offset,
                time_format::TimestampFormat::Relative,
            );

            let subject = details.message.lines().next().unwrap_or("").to_owned();
            let author_and_subject = format!("{} • {}", details.author_name, subject);

            h_flex()
                .w_full()
                .gap_6()
                .justify_between()
                .overflow_x_hidden()
                .child(
                    div()
                        .max_w_96()
                        .child(Label::new(author_and_subject).size(LabelSize::Small).truncate().color(Color::Muted)),
                )
                .child(Label::new(formatted_time).size(LabelSize::Small).color(Color::Muted))
        });

        v_flex()
            .key_context("RefPickerModal")
            .action_table(&cx.entity(), &REF_PICKER_MODAL_ACTIONS)
            .elevation_2()
            .w(rems(34.))
            .child(
                h_flex()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .w_full()
                    .gap_1p5()
                    .child(Icon::new(IconName::Hash).size(IconSize::XSmall))
                    .child(Headline::new("View Commit").size(HeadlineSize::XSmall)),
            )
            .child(div().px_3().w_full().child(self.editor.clone()))
            .when_some(commit_preview, |el, preview| el.child(div().px_3().pb_3().w_full().child(preview)))
            .when(!has_commit_details, |el| el.child(div().pb_3()))
    }
}

fn show_ref_picker(workspace: &mut Workspace, _: &git::ViewCommit, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(repo) = workspace.project().read(cx).active_repository(cx) else {
        return;
    };

    let workspace_entity = cx.entity();
    workspace.toggle_modal(window, cx, |window, cx| RefPickerModal::new(repo, workspace_entity, window, cx));
}

/// What the remote button does for a branch, by how it stands against its
/// upstream.
pub(crate) struct PrimaryRemoteAction {
    pub(crate) label: &'static str,
    /// Shown when there are no ahead / behind counts to show instead.
    pub(crate) icon: Option<IconName>,
    pub(crate) ahead: u32,
    pub(crate) behind: u32,
    pub(crate) action: Box<dyn Action>,
    pub(crate) tooltip: &'static str,
    pub(crate) command: &'static str,
}

pub(crate) fn primary_remote_action(branch: &Branch, show_fetch_button: bool) -> Option<PrimaryRemoteAction> {
    let action = |label, icon, ahead, behind, action: Box<dyn Action>, tooltip, command| {
        Some(PrimaryRemoteAction { label, icon, ahead, behind, action, tooltip, command })
    };
    match branch.upstream.as_ref() {
        Some(Upstream { tracking: UpstreamTracking::Tracked(UpstreamTrackingStatus { ahead, behind }), .. }) => {
            match (*ahead, *behind) {
                (0, 0) if show_fetch_button => action(
                    "Fetch",
                    Some(IconName::ArrowCircle),
                    0,
                    0,
                    Box::new(git::Fetch),
                    "Fetch updates from remote",
                    "git fetch",
                ),
                (0, 0) => None,
                (ahead, 0) => {
                    action("Push", None, ahead, 0, Box::new(git::Push), "Push committed changes to remote", "git push")
                }
                (ahead, behind) => {
                    action("Pull", None, ahead, behind, Box::new(git::Pull), "Pull", "git pull --rebase --autostash")
                }
            }
        }
        Some(Upstream { tracking: UpstreamTracking::Gone, .. }) => action(
            "Republish",
            Some(IconName::ExpandUp),
            0,
            0,
            Box::new(git::Push),
            "Re-publish branch to remote",
            "git push --set-upstream",
        ),
        None => action(
            "Publish",
            Some(IconName::ExpandUp),
            0,
            0,
            Box::new(git::Push),
            "Publish branch to remote",
            "git push --set-upstream",
        ),
    }
}

pub(crate) const fn remote_operation_tooltip(operation: RemoteOperationKind) -> &'static str {
    match operation {
        RemoteOperationKind::Fetch => "Fetch in Progress…",
        RemoteOperationKind::Pull => "Pull in Progress…",
        RemoteOperationKind::Push => "Push in Progress…",
        RemoteOperationKind::Rebase => "Rebase in Progress…",
    }
}

pub(crate) fn git_action_tooltip(
    label: impl Into<SharedString>,
    action: &dyn Action,
    command: impl Into<SharedString>,
    focus_handle: Option<FocusHandle>,
    cx: &mut App,
) -> AnyView {
    let label = label.into();
    let command = command.into();

    if let Some(handle) = focus_handle {
        Tooltip::with_meta_in(label, Some(action), command, &handle, cx)
    } else {
        Tooltip::with_meta(label, Some(action), command, cx)
    }
}

/// The remote button's dropdown.
pub(crate) fn remote_action_menu(
    keybinding_target: Option<FocusHandle>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ContextMenu> {
    ContextMenu::build(window, cx, |context_menu, _, _| {
        context_menu
            .when_some(keybinding_target, |el, keybinding_target| el.context(keybinding_target))
            .action("Fetch", git::Fetch.boxed_clone())
            .action("Pull", git::Pull.boxed_clone())
            .separator()
            .action("Push", git::Push.boxed_clone())
            .action("Push with Tags", git::PushWithTags.boxed_clone())
    })
}

fn render_remote_button(
    id: impl Into<SharedString>,
    branch: &Branch,
    keybinding_target: Option<FocusHandle>,
    show_fetch_button: bool,
    in_progress_operation: Option<RemoteOperationKind>,
    menu_handle: PopoverMenuHandle<ContextMenu>,
) -> Option<impl IntoElement> {
    let id = id.into();
    let PrimaryRemoteAction { label, icon, ahead, behind, action, tooltip, command } =
        primary_remote_action(branch, show_fetch_button)?;

    fn count(count: u32) -> impl IntoElement {
        h_flex()
            .ml_neg_px()
            .h(rems(0.875))
            .overflow_hidden()
            .px_0p5()
            .child(Label::new(count.to_string()).size(LabelSize::XSmall).line_height_style(LineHeightStyle::UiLabel))
    }

    let is_in_progress = in_progress_operation.is_some();
    let menu_open = menu_handle.is_deployed();

    let left = ButtonLike::new_rounded_left(format!("split-button-left-{id}"))
        .layer(ElevationIndex::ModalSurface)
        .size(ButtonSize::Compact)
        .disabled(is_in_progress)
        .when(icon.is_none(), |this| {
            this.child(
                h_flex()
                    .ml_neg_0p5()
                    .when(behind > 0, |this| {
                        this.child(Icon::new(IconName::ArrowDown).size(IconSize::XSmall)).child(count(behind))
                    })
                    .when(ahead > 0, |this| {
                        this.child(Icon::new(IconName::ArrowUp).size(IconSize::XSmall)).child(count(ahead))
                    }),
            )
        })
        .when_some(icon, |this, icon| {
            if is_in_progress {
                this.child(
                    Icon::new(IconName::LoadCircle)
                        .size(IconSize::XSmall)
                        .color(Color::Disabled)
                        .with_rotate_animation(2),
                )
            } else {
                this.child(Icon::new(icon).size(IconSize::XSmall))
            }
        })
        .child(
            Label::new(label).size(LabelSize::Small).when(is_in_progress, |this| this.color(Color::Disabled)).mr_0p5(),
        )
        .on_click({
            let action = action.boxed_clone();
            move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx)
        })
        .tooltip({
            let keybinding_target = keybinding_target.clone();
            move |_window, cx| match in_progress_operation {
                Some(operation) => Tooltip::simple(remote_operation_tooltip(operation), cx),
                None => git_action_tooltip(tooltip, &*action, command, keybinding_target.clone(), cx),
            }
        });

    let right = PopoverMenu::new(format!("split-button-right-{id}"))
        .trigger(render_split_button_chevron_trigger("split-button-right", menu_open))
        .with_handle(menu_handle)
        .menu(move |window, cx| Some(remote_action_menu(keybinding_target.clone(), window, cx)))
        .anchor(Anchor::TopRight)
        .offset(gpui::Point { x: px(0.), y: px(2.) })
        .into_any_element();

    Some(SplitButton::new(left, right))
}

pub(crate) fn render_split_button_chevron_trigger(id: impl Into<ElementId>, menu_open: bool) -> ButtonLike {
    let chevron_button_size = rems_from_px(20_f32);
    let chevron_icon = if menu_open { IconName::ChevronUp } else { IconName::ChevronDown };

    ButtonLike::new_rounded_right(id)
        .layer(ElevationIndex::ModalSurface)
        .selected_style(ButtonStyle::Tinted(TintColor::Accent))
        .width(chevron_button_size)
        .height(chevron_button_size.into())
        .child(Icon::new(chevron_icon).size(IconSize::XSmall))
}

/// A visual representation of a file's Git status.
#[derive(IntoElement)]
struct GitStatusIcon {
    status: FileStatus,
}

impl GitStatusIcon {
    const fn new(status: FileStatus) -> Self {
        Self { status }
    }
}

impl RenderOnce for GitStatusIcon {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        let status = self.status;

        let (icon_name, color) = if status.is_conflicted() {
            (IconName::Warning, theme::theme().colors().version_control_conflict)
        } else if status.is_deleted() {
            (IconName::SquareMinus, theme::theme().colors().version_control_deleted)
        } else if status.is_modified() {
            (IconName::SquareDot, theme::theme().colors().version_control_modified)
        } else {
            (IconName::SquarePlus, theme::theme().colors().version_control_added)
        };

        Icon::new(icon_name).color(Color::Custom(color))
    }
}

// View this component preview using `workspace: open component-preview`

struct GitCloneModal {
    panel: Entity<GitPanel>,
    repo_input: Entity<Editor>,
    focus_handle: FocusHandle,
}

impl GitCloneModal {
    pub(crate) fn show(panel: Entity<GitPanel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let repo_input = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Enter repository URL…", window, cx);
            editor
        });
        let focus_handle = repo_input.focus_handle(cx);

        window.focus(&focus_handle, cx);

        Self { panel, repo_input, focus_handle }
    }
}

impl Focusable for GitCloneModal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

static GIT_CLONE_MODAL_ACTIONS: std::sync::LazyLock<gpui::ActionTable<GitCloneModal>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<GitCloneModal>::default();
        t.add(|_, _: &Cancel, _, cx| {
            cx.emit(DismissEvent);
        });
        t.add(|this, _: &Confirm, window, cx| {
            let repo = this.repo_input.read(cx).text(cx);
            this.panel.update(cx, |panel, cx| {
                panel.git_clone(repo, window, cx);
            });
            cx.emit(DismissEvent);
        });
        t
    });

impl Render for GitCloneModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .elevation_3()
            .w(rems(34.))
            .flex_1()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .p_2()
                    .border_b_1()
                    .border_color(theme::theme().colors().border_variant)
                    .child(self.repo_input.clone()),
            )
            .child(
                h_flex()
                    .w_full()
                    .p_2()
                    .gap_0p5()
                    .rounded_b_sm()
                    .bg(theme::theme().colors().editor_background)
                    .child(
                        Label::new("Clone a repository from GitHub or other sources.")
                            .color(Color::Muted)
                            .size(LabelSize::Small),
                    )
                    .child(
                        Button::new("learn-more", "Learn More")
                            .label_size(LabelSize::Small)
                            .end_icon(Icon::new(IconName::ArrowUpRight).size(IconSize::XSmall))
                            .on_click(|_, _, cx| {
                                cx.open_url("https://github.com/git-guides/git-clone");
                            }),
                    ),
            )
            .action_table(&cx.entity(), &GIT_CLONE_MODAL_ACTIONS)
    }
}

impl EventEmitter<DismissEvent> for GitCloneModal {}

impl ModalView for GitCloneModal {}

#[cfg(test)]
mod tests {
    use git::repository::Branch;
    use git::repository::Upstream;
    use git::repository::UpstreamTracking;
    use git::repository::UpstreamTrackingStatus;

    use super::primary_remote_action;

    #[test]
    fn primary_remote_action_works() {
        let branch = |tracking: Option<UpstreamTracking>| Branch {
            is_head: true,
            ref_name: "refs/heads/main".into(),
            upstream: tracking.map(|tracking| Upstream { ref_name: "refs/remotes/origin/main".into(), tracking }),
            most_recent_commit: None,
        };
        let tracked = |ahead, behind| branch(Some(UpstreamTracking::Tracked(UpstreamTrackingStatus { ahead, behind })));
        let summary = |branch: &Branch, show_fetch_button| {
            primary_remote_action(branch, show_fetch_button)
                .map(|action| (action.label, action.ahead, action.behind, action.command))
        };

        assert_eq!(summary(&tracked(0, 0), true), Some(("Fetch", 0, 0, "git fetch")));
        assert_eq!(summary(&tracked(0, 0), false), None);
        assert_eq!(summary(&tracked(2, 0), false), Some(("Push", 2, 0, "git push")));
        assert_eq!(summary(&tracked(2, 1), false), Some(("Pull", 2, 1, "git pull --rebase --autostash")));
        assert_eq!(summary(&tracked(0, 1), false), Some(("Pull", 0, 1, "git pull --rebase --autostash")));
        assert_eq!(
            summary(&branch(Some(UpstreamTracking::Gone)), false),
            Some(("Republish", 0, 0, "git push --set-upstream"))
        );
        assert_eq!(summary(&branch(None), false), Some(("Publish", 0, 0, "git push --set-upstream")));
    }
}
