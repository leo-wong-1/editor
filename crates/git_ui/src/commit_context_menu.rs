use git::Oid;
use gpui::Action as _;
use gpui::App;
use gpui::ClipboardItem;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Rems;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::rems;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use project::git_store::Repository;
use ui::ContextMenu;
use ui::ContextMenuEntry;
use workspace::Workspace;

use crate::commit_view::CommitView;
use crate::create_tag_at_commit;
use crate::delete_tag;

actions!(
    git_graph,
    [
        /// Copies the short SHA of the selected commit to the clipboard.
        pub(crate) CopyCommitSha,
        /// Copies a tag from the selected commit to the clipboard.
        pub(crate) CopyCommitTag,
        /// Opens the commit view for the selected commit.
        pub(crate) OpenCommitView,
    ]
);

const COMMIT_TAG_LIST_WIDTH_IN_REMS: Rems = rems(10.);

pub(crate) struct CommitContextMenuData {
    pub(crate) sha: Oid,
    pub(crate) tag_names: Vec<SharedString>,
}

pub(crate) fn commit_context_menu(
    commit: CommitContextMenuData,
    ref_name: Option<SharedString>,
    focus_handle: FocusHandle,
    repository: Option<WeakEntity<Repository>>,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ContextMenu> {
    let sha = commit.sha;
    let sha_short = sha.display_short();
    let header = match &ref_name {
        Some(ref_name) => format!("Ref {ref_name}"),
        None => format!("Commit {sha_short}"),
    };

    ContextMenu::build(window, cx, move |context_menu, _, _| {
        context_menu
            .context(focus_handle)
            .header(header)
            .entry("Open Diff", Some(OpenCommitView.boxed_clone()), {
                let repository = repository.clone();
                let workspace = workspace.clone();
                move |window, cx| {
                    let Some(repository) = repository.clone() else {
                        return;
                    };
                    CommitView::open(sha.to_string(), repository, workspace.clone(), None, None, window, cx);
                }
            })
            // The short SHA: the full one is in the commit details.
            .entry("Copy SHA", Some(CopyCommitSha.boxed_clone()), move |_window, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(sha.display_short()));
            })
            .when_some(ref_name.clone(), |menu, ref_name| {
                menu.entry("Copy Ref Name", None, move |_window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(ref_name.to_string()));
                })
            })
            .when(ref_name.is_none(), |menu| {
                menu.map(|menu| {
                    let tag_names = commit.tag_names.clone();
                    let copy_tag_label = "Copy Tag";

                    match tag_names.as_slice() {
                        [] => menu.item(
                            ContextMenuEntry::new(copy_tag_label).action(CopyCommitTag.boxed_clone()).disabled(true),
                        ),
                        [tag_name] => {
                            let tag_name = tag_name.clone();
                            let label = format!("{copy_tag_label}: {tag_name}");
                            menu.entry(label, Some(CopyCommitTag.boxed_clone()), move |_window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(tag_name.to_string()));
                            })
                        }
                        _ => menu.submenu(copy_tag_label, move |menu, _window, _cx| {
                            let mut menu = menu.fixed_width(COMMIT_TAG_LIST_WIDTH_IN_REMS.into());

                            for tag_name in tag_names.clone() {
                                let tag_name_to_copy = tag_name.clone();
                                menu = menu.entry(tag_name, None, move |_window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(tag_name_to_copy.to_string()));
                                });
                            }
                            menu
                        }),
                    }
                })
            })
            .entry("Create Tag…", None, {
                let repository = repository.clone();
                let workspace = workspace.clone();
                move |window, cx| {
                    let Some(repository) = repository.as_ref().and_then(WeakEntity::upgrade) else {
                        return;
                    };
                    workspace
                        .update(cx, |workspace, cx| {
                            create_tag_at_commit(sha, false, repository, workspace, window, cx);
                        })
                        .log_err();
                }
            })
            .map(|menu| {
                let delete_tag_label = "Delete Tag";
                let delete = move |tag_name: SharedString| {
                    let repository = repository.clone();
                    let workspace = workspace.clone();
                    move |window: &mut Window, cx: &mut App| {
                        if let Some(repository) = repository.as_ref().and_then(WeakEntity::upgrade) {
                            delete_tag(tag_name.clone(), repository, workspace.clone(), window, cx);
                        }
                    }
                };
                match commit.tag_names.as_slice() {
                    [] => menu,
                    [tag_name] => menu.entry(format!("{delete_tag_label}: {tag_name}"), None, delete(tag_name.clone())),
                    _ => menu.submenu(delete_tag_label, move |menu, _window, _cx| {
                        let mut menu = menu.fixed_width(COMMIT_TAG_LIST_WIDTH_IN_REMS.into());
                        for tag_name in commit.tag_names.clone() {
                            menu = menu.entry(tag_name.clone(), None, delete(tag_name));
                        }
                        menu
                    }),
                }
            })
    })
}
