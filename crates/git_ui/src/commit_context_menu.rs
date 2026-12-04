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

pub(crate) fn commit_context_menu(
    commit: CommitContextMenuData,
    focus_handle: FocusHandle,
    repository: Option<WeakEntity<Repository>>,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ContextMenu> {
    let sha = commit.sha;
    let header = format!("Commit {}", sha.display_short());
    let tag_names = commit.tag_names;

    // Open, copy, change, then the unprompted delete alone at the bottom.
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
            .separator()
            .map(|menu| copy_short_sha_entry(menu, sha))
            .map(|menu| match tag_names.as_slice() {
                [] => menu,
                [tag_name] => {
                    let tag_name = tag_name.clone();
                    menu.entry(tag_label("Copy", &tag_name), Some(CopyCommitTag.boxed_clone()), move |_window, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(tag_name.to_string()));
                    })
                }
                _ => {
                    let tag_names = tag_names.clone();
                    let workspace = workspace.clone();
                    menu.entry("Copy Tag…", Some(CopyCommitTag.boxed_clone()), move |window, cx| {
                        open_commit_tag_picker(tag_names.clone(), &workspace, window, cx);
                    })
                }
            })
            .separator()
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
            // Several tags: each ref chip's menu deletes its own.
            .when_some(single_tag(&tag_names), |menu, tag_name| {
                menu.separator().entry(tag_label("Delete", &tag_name), None, move |window, cx| {
                    if let Some(repository) = repository.as_ref().and_then(WeakEntity::upgrade) {
                        delete_tag(tag_name.clone(), repository, workspace.clone(), window, cx);
                    }
                })
            })
    })
}

/// The one way any commit menu copies a SHA: always the short form.
pub(crate) fn copy_short_sha_entry(menu: ContextMenu, sha: Oid) -> ContextMenu {
    menu.entry("Copy Short SHA", Some(CopyCommitSha.boxed_clone()), move |_window, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(sha.display_short()));
    })
}

fn single_tag(tag_names: &[SharedString]) -> Option<SharedString> {
    match tag_names {
        [tag_name] => Some(tag_name.clone()),
        _ => None,
    }
}

fn tag_label(verb: &str, tag_name: &str) -> String {
    format!("{verb} Tag \"{tag_name}\"")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_label_quotes_the_tag() {
        assert_eq!(tag_label("Copy", "2.24.0"), "Copy Tag \"2.24.0\"");
        assert_eq!(tag_label("Delete", "v1"), "Delete Tag \"v1\"");
    }

    #[test]
    fn single_tag_only_for_exactly_one() {
        assert_eq!(single_tag(&[]), None);
        assert_eq!(single_tag(&["v1".into()]), Some("v1".into()));
        assert_eq!(single_tag(&["v1".into(), "v2".into()]), None);
    }
}
