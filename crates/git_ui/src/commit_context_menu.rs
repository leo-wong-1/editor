use std::sync::Arc;

use git::Oid;
use gpui::Action as _;
use gpui::App;
use gpui::AppContext as _;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Rems;
use gpui::Render;
use gpui::SharedString;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::rems;
use gpui_util::ResultExt as _;
use picker::Picker;
use picker::PickerDelegate;
use project::git_store::Repository;
use ui::ContextMenu;
use ui::ContextMenuEntry;
use ui::Label;
use ui::ListItem;
use ui::ListItemSpacing;
use ui::Toggleable as _;
use ui::v_flex;
use workspace::ModalView;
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

// lint: expect(misplaced_item) the commit menu stays with its tag picker, out of the large git_graph.rs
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
                        _ => {
                            let workspace = workspace.clone();
                            menu.entry(format!("{copy_tag_label}…"), None, move |window, cx| {
                                open_commit_tag_picker(tag_names.clone(), &workspace, window, cx);
                            })
                        }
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
                // Several tags: each ref chip's menu deletes its own tag.
                match commit.tag_names.as_slice() {
                    [tag_name] => menu.entry(format!("{delete_tag_label}: {tag_name}"), None, delete(tag_name.clone())),
                    _ => menu,
                }
            })
    })
}

/// A picker to copy one of a commit's several tags.
pub(crate) fn open_commit_tag_picker(
    tag_names: Vec<SharedString>,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    workspace
        .update(cx, |workspace, cx| {
            workspace.toggle_modal(window, cx, |window, cx| CommitTagPicker::new(tag_names, window, cx));
        })
        .ok();
}

struct CommitTagPicker {
    picker: Entity<Picker<CommitTagPickerDelegate>>,
}

impl CommitTagPicker {
    fn new(tag_names: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let delegate = CommitTagPickerDelegate { picker: cx.entity().downgrade(), tag_names, selected_index: 0 };
        let picker = cx.new(|cx| {
            Picker::nonsearchable_uniform_list(delegate, window, cx).initial_width(COMMIT_TAG_LIST_WIDTH_IN_REMS)
        });
        Self { picker }
    }
}

impl EventEmitter<DismissEvent> for CommitTagPicker {}
impl ModalView for CommitTagPicker {}

impl Focusable for CommitTagPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl Render for CommitTagPicker {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().child(self.picker.clone())
    }
}

struct CommitTagPickerDelegate {
    picker: WeakEntity<CommitTagPicker>,
    tag_names: Vec<SharedString>,
    selected_index: usize,
}

impl PickerDelegate for CommitTagPickerDelegate {
    type ListItem = ListItem;

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Copy Tag".into()
    }

    fn match_count(&self) -> usize {
        self.tag_names.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(&mut self, ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) {
        self.selected_index = ix;
    }

    fn update_matches(&mut self, _query: String, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> Task<()> {
        Task::ready(())
    }

    fn confirm(&mut self, _secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        if let Some(tag_name) = self.tag_names.get(self.selected_index) {
            cx.write_to_clipboard(ClipboardItem::new_string(tag_name.to_string()));
        }
        self.dismissed(window, cx);
    }

    fn dismissed(&mut self, _window: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.picker.update(cx, |_this, cx| cx.emit(DismissEvent)).ok();
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        Some(
            ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .child(Label::new(self.tag_names.get(ix)?.clone())),
        )
    }
}
