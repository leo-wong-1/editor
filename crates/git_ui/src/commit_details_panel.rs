use std::collections::BTreeMap;
use std::mem;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use file_icons::FileIcons;
use git::Oid;
use git::RepoPath;
use git::repository::CommitFileStatus;
use git::status::FileStatus;
use git::status::StatusCode;
use git::status::TrackedStatus;
use gpui::Anchor;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Div;
use gpui::ElementId;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::Focusable as _;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::ScrollHandle;
use gpui::ScrollStrategy;
use gpui::Stateful;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::UniformListScrollHandle;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::anchored;
use gpui::deferred;
use gpui::div;
use gpui::px;
use gpui::uniform_list;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use icons::IconName;
use language::LanguageRegistry;
use language::line_diff;
use markdown::Markdown;
use markdown::MarkdownElement;
use markdown::MarkdownStyle;
use project::git_store::CommitDataState;
use project::git_store::CommitDiff;
use project::git_store::CommitFile;
use project::git_store::Repository;
use project::git_store::RepositoryId;
use rustc_hash::FxHashMap;
use time::OffsetDateTime;
use time::UtcOffset;
use time::macros::format_description;
use ui::Button;
use ui::ButtonCommon as _;
use ui::Chip;
use ui::Clickable as _;
use ui::Color;
use ui::ContextMenu;
use ui::DiffStat;
use ui::Disclosure;
use ui::Divider;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::IndentGuideColors;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::WithScrollbar as _;
use ui::h_flex;
use ui::v_flex;
use workspace::CopyPath;
use workspace::CopyRelativePath;
use workspace::RevealInProjectPanel;

use crate::file_list::INDENT_GUIDE_LEFT_OFFSET;
use crate::file_list::LIST_ITEM_HEIGHT;
use crate::file_list::TREE_INDENT;
use crate::git_status_icon;

/// Shared with the commit diff's buffer header menu.
pub(crate) const REVEAL_FILE_IN_PROJECT: &str = "Reveal File in Project";

const COPIED_STATE_DURATION: Duration = Duration::from_secs(2);

pub(crate) enum CommitDetailsEvent {
    /// A changed file was clicked.
    OpenFile(RepoPath),
    /// "Open Diff" on a changed file's context menu: the commit diff at that file.
    OpenDiff(RepoPath),
    /// "Open File Diff" on a changed file's context menu.
    OpenFileDiff(RepoPath),
    /// "Open Revision" on a changed file's context menu.
    OpenRevision(RepoPath),
    /// "Reveal File in Project" on a changed file's context menu.
    RevealFileInProject(RepoPath),
    /// A ref chip was right-clicked.
    DeployRefMenu { position: Point<Pixels>, name: SharedString },
}

/// The commit card: author, refs, SHA, message and changed files of one commit.
/// Shown beside the git graph for the selected row and as the side card of a
/// commit view.
pub(crate) struct CommitDetailsPanel {
    repository: WeakEntity<Repository>,
    languages: Option<Arc<LanguageRegistry>>,
    sha: Option<Oid>,
    ref_names: Vec<SharedString>,
    ref_color: Hsla,
    files: Option<Vec<ChangedFileEntry>>,
    /// Kept so opening a file in the commit view skips reloading it from git.
    diff: Option<Arc<CommitDiff>>,
    diff_stats: (usize, usize),
    message: Option<Entity<Markdown>>,
    message_scroll_handle: ScrollHandle,
    search_highlight: Option<String>,
    files_scroll_handle: UniformListScrollHandle,
    view_mode: ChangedFilesViewMode,
    expanded_dirs: FxHashMap<RepoPath, bool>,
    /// The file whose revision is open in the active tab.
    revealed_path: Option<RepoPath>,
    scroll_to_revealed: bool,
    metadata_collapsed: bool,
    message_collapsed: bool,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    _message_task: Option<Task<()>>,
    _diff_task: Option<Task<()>>,
}

impl EventEmitter<CommitDetailsEvent> for CommitDetailsPanel {}

impl CommitDetailsPanel {
    pub(crate) fn new(languages: Option<Arc<LanguageRegistry>>) -> Self {
        Self {
            repository: WeakEntity::new_invalid(),
            languages,
            sha: None,
            ref_names: Vec::new(),
            ref_color: Hsla::default(),
            files: None,
            diff: None,
            diff_stats: (0, 0),
            message: None,
            message_scroll_handle: ScrollHandle::new(),
            search_highlight: None,
            files_scroll_handle: UniformListScrollHandle::new(),
            view_mode: ChangedFilesViewMode::default(),
            expanded_dirs: FxHashMap::default(),
            revealed_path: None,
            scroll_to_revealed: false,
            metadata_collapsed: false,
            message_collapsed: false,
            context_menu: None,
            _message_task: None,
            _diff_task: None,
        }
    }

    pub(crate) const fn sha(&self) -> Option<Oid> {
        self.sha
    }

    /// Shows `sha`, loading its message. Changed files come from `set_diff` or
    /// `load_diff`. View mode and collapsed sections are kept.
    pub(crate) fn set_commit(
        &mut self,
        repository: &Entity<Repository>,
        sha: Oid,
        ref_names: Vec<SharedString>,
        ref_color: Hsla,
        cx: &mut Context<Self>,
    ) {
        self.ref_names = ref_names;
        self.ref_color = ref_color;
        if self.sha == Some(sha) && self.repository == repository.downgrade() {
            cx.notify();
            return;
        }
        self.repository = repository.downgrade();
        self.sha = Some(sha);
        self.files = None;
        self.diff = None;
        self.diff_stats = (0, 0);
        self.message = None;
        self.expanded_dirs.clear();
        self.revealed_path = None;
        self.files_scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        self._diff_task = None;
        self._message_task = None;

        match repository.update(cx, |repo, cx| repo.fetch_commit_data(sha, true, cx).clone()) {
            CommitDataState::Loaded(data) => self.set_message(data.message.clone(), cx),
            CommitDataState::Loading(Some(receiver)) => {
                self._message_task = Some(cx.spawn(async move |this, cx| {
                    if let Ok(data) = receiver.await {
                        this.update(cx, |this, cx| {
                            if this.sha == Some(data.sha) {
                                this.set_message(data.message.clone(), cx);
                            }
                        })
                        .log_err();
                    }
                }));
            }
            CommitDataState::Loading(None) => {}
        }
        cx.notify();
    }

    /// Loads the changed files of the current commit from the repository.
    pub(crate) fn load_diff(&mut self, cx: &mut Context<Self>) {
        let (Some(sha), Some(repository)) = (self.sha, self.repository.upgrade()) else {
            return;
        };
        let diff_task = repository.update(cx, |repo, cx| repo.load_commit_diff(sha.to_string(), false, cx));
        self._diff_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(diff) = diff_task.await {
                this.update(cx, |this, cx| {
                    if this.sha == Some(sha) {
                        this.set_diff(Arc::new(diff), cx);
                    }
                })
                .ok();
            }
        }));
    }

    pub(crate) fn set_diff(&mut self, diff: Arc<CommitDiff>, cx: &mut Context<Self>) {
        self.files = Some(diff.files.iter().map(ChangedFileEntry::from_commit_file).collect());
        self.diff_stats = compute_diff_stats(&diff);
        self.diff = Some(diff);
        cx.notify();
    }

    /// The repository of the shown commit, while it is still open.
    pub(crate) fn repository_id(&self, cx: &App) -> Option<RepositoryId> {
        self.repository.upgrade().map(|repository| repository.read(cx).id)
    }

    /// The current commit's loaded diff, if it has finished loading.
    pub(crate) fn diff(&self) -> Option<Arc<CommitDiff>> {
        self.diff.clone()
    }

    /// Highlights `repo_path` in the changed files, expanding its folders and
    /// scrolling it into view.
    pub(crate) fn reveal_file(&mut self, repo_path: &RepoPath, cx: &mut Context<Self>) {
        for dir in ancestor_dirs(repo_path) {
            self.expanded_dirs.insert(dir, true);
        }
        self.revealed_path = Some(repo_path.clone());
        self.scroll_to_revealed = true;
        cx.notify();
    }

    /// Highlights `query` matches in the commit message.
    pub(crate) fn set_search_highlight(&mut self, query: Option<&str>, cx: &mut Context<Self>) {
        self.search_highlight = query.map(str::to_owned);
        self.apply_search_highlight(cx);
    }

    pub(crate) fn toggle_view_mode(&mut self, cx: &mut Context<Self>) {
        self.view_mode = self.view_mode.toggled();
        self.files_scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn deploy_file_context_menu(
        &mut self,
        position: Point<Pixels>,
        repo_path: RepoPath,
        window: &mut Window,
        cx: &mut Context<CommitDetailsPanel>,
    ) {
        let panel = cx.weak_entity();
        let abs_path =
            self.repository.upgrade().map(|repository| repository.read(cx).repo_path_to_abs_path(&repo_path));
        let context_menu = ContextMenu::build(window, cx, move |menu, _, _| {
            let emit = |event: fn(RepoPath) -> CommitDetailsEvent| {
                let panel = panel.clone();
                let repo_path = repo_path.clone();
                move |_: &mut Window, cx: &mut App| {
                    panel.update(cx, |_, cx| cx.emit(event(repo_path.clone()))).ok();
                }
            };
            let relative_path = repo_path.display().to_owned();
            menu.entry("Open Diff", None, emit(CommitDetailsEvent::OpenDiff))
                .entry("Open File Diff", None, emit(CommitDetailsEvent::OpenFileDiff))
                .entry("Open Revision", None, emit(CommitDetailsEvent::OpenRevision))
                .separator()
                .when_some(abs_path, |menu, abs_path| {
                    menu.entry("Copy Path", Some(Box::new(CopyPath)), move |_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_path.to_string_lossy().into_owned()));
                    })
                })
                .entry("Copy Relative Path", Some(Box::new(CopyRelativePath)), move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(relative_path.clone()));
                })
                .separator()
                .entry(
                    REVEAL_FILE_IN_PROJECT,
                    Some(Box::new(RevealInProjectPanel::default())),
                    emit(CommitDetailsEvent::RevealFileInProject),
                )
        });
        window.focus(&context_menu.focus_handle(cx), cx);
        let subscription = cx.subscribe(&context_menu, |this: &mut CommitDetailsPanel, _, _: &DismissEvent, cx| {
            this.context_menu.take();
            cx.notify();
        });
        self.context_menu = Some((context_menu, position, subscription));
        cx.notify();
    }

    fn set_message(&mut self, message: SharedString, cx: &mut Context<Self>) {
        let languages = self.languages.clone();
        self.message = Some(cx.new(|cx| Markdown::new(message, languages, None, cx)));
        self.message_scroll_handle = ScrollHandle::new();
        self._message_task = None;
        self.apply_search_highlight(cx);
        cx.notify();
    }

    fn apply_search_highlight(&self, cx: &mut Context<Self>) {
        let Some(message) = self.message.as_ref() else {
            return;
        };
        let highlight = self.search_highlight.clone();
        message.update(cx, |message, cx| {
            let ranges = highlight.map_or_default(|query| search_match_ranges(message.source(), &query));
            if ranges.is_empty() {
                message.clear_search_highlights(cx);
            } else {
                message.set_search_highlights(ranges, None, cx);
            }
        });
    }

    fn render_header(&self, sha: Oid, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let data = self.repository.upgrade().map(|repository| {
            repository.update(cx, |repository, cx| repository.fetch_commit_data(sha, false, cx).clone())
        });
        let (author_name, author_email, commit_timestamp) = match &data {
            Some(CommitDataState::Loaded(data)) => {
                (data.author_name.clone(), data.author_email.clone(), Some(data.commit_timestamp))
            }
            _ => ("Loading…".into(), "".into(), None),
        };
        let date_string = commit_timestamp.map_or_default(format_timestamp);
        let full_sha: SharedString = sha.to_string().into();
        let short_sha: SharedString = full_sha.chars().take(7).collect::<String>().into();
        let head_branch_name: Option<SharedString> = self.repository.upgrade().and_then(|repository| {
            repository.read(cx).branch.as_ref().map(|branch| SharedString::from(branch.name().to_owned()))
        });
        let background = theme::theme().colors().editor_background;

        v_flex()
            .relative()
            .w_full()
            .p_2()
            .gap_2()
            .child(
                div().absolute().top_2().left_2().child(
                    Disclosure::new("toggle-commit-metadata", !self.metadata_collapsed)
                        .tooltip({
                            let label =
                                if self.metadata_collapsed { "Show Commit Details" } else { "Hide Commit Details" };
                            move |_window, cx: &mut App| Tooltip::simple(label, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.metadata_collapsed = !this.metadata_collapsed;
                            cx.notify();
                        })),
                ),
            )
            .map(|this| {
                if self.metadata_collapsed {
                    return this.child(
                        h_flex()
                            .w_full()
                            .px_6()
                            .gap_1()
                            .justify_center()
                            .overflow_hidden()
                            .child(Label::new(author_name).size(LabelSize::Small).truncate())
                            .child(Label::new(short_sha).size(LabelSize::Small).color(Color::Muted)),
                    );
                }
                this.child(
                    v_flex()
                        .py_1()
                        .w_full()
                        .items_center()
                        .child(Label::new(author_name))
                        .child(Label::new(date_string).color(Color::Muted).size(LabelSize::Small)),
                )
                .children((!self.ref_names.is_empty()).then(|| {
                    h_flex().gap_1().flex_wrap().justify_center().children(self.ref_names.iter().map(|name| {
                        let is_head = is_head_ref(name, head_branch_name.as_ref());
                        let name_for_menu = name.clone();
                        let this = cx.weak_entity();
                        render_ref_chip(
                            name.clone(),
                            SharedString::from(format!("commit-details-ref-{name}")),
                            self.ref_color,
                            is_head,
                            background,
                            move |position, _window, cx| {
                                this.update(cx, |_, cx| {
                                    cx.emit(CommitDetailsEvent::DeployRefMenu {
                                        position,
                                        name: name_for_menu.clone(),
                                    });
                                })
                                .ok();
                            },
                        )
                    }))
                }))
                .child(
                    v_flex()
                        .ml_neg_1()
                        .gap_1p5()
                        .when(!author_email.is_empty(), |this| {
                            this.child(render_copy_button(
                                "author-email-copy",
                                author_email.clone(),
                                IconName::Envelope,
                                "Copy Email",
                                "Email Copied!",
                                window,
                                cx,
                            ))
                        })
                        .child(render_copy_button(
                            "sha-copy",
                            full_sha,
                            IconName::Hash,
                            "Copy Commit SHA",
                            "Commit SHA Copied!",
                            window,
                            cx,
                        )),
                )
            })
    }

    fn render_message(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(message) = self.message.as_ref() else {
            return gpui::Empty.into_any_element();
        };

        let message_style = commit_message_style(editor::hover_markdown_style(window));
        let line_height = message_style.base_text_style.line_height_in_pixels(window.rem_size());
        let collapsed = self.message_collapsed;

        div()
            // Grid instead of flexbox: inside this side panel taffy can't compute
            // a concrete width for flex children, which breaks text reflow.
            .w_full()
            .py_2()
            .pl_2()
            .grid()
            .grid_cols(1)
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .child(
                        Disclosure::new("toggle-commit-message", !collapsed)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.message_collapsed = !this.message_collapsed;
                                cx.notify();
                            }))
                            .tooltip({
                                let label = if collapsed { "Show Commit Message" } else { "Hide Commit Message" };
                                move |_window, cx: &mut App| Tooltip::simple(label, cx)
                            }),
                    )
                    .child(Label::new("Message").size(LabelSize::Small).color(Color::Muted)),
            )
            .when(!collapsed, |this| {
                this.child(
                    div()
                        .relative()
                        .w_full()
                        .child(
                            div()
                                .id("commit-message")
                                .text_sm()
                                .w_full()
                                .max_h(line_height * 12.)
                                .overflow_y_scroll()
                                .track_scroll(&self.message_scroll_handle)
                                .child(MarkdownElement::new(message.clone(), message_style)),
                        )
                        .vertical_scrollbar_for(&self.message_scroll_handle, window, cx),
                )
            })
            .into_any_element()
    }

    fn render_changed_files(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut files = self.files.clone().unwrap_or_default();
        let changed_files_count = files.len();
        let (lines_added, lines_removed) = self.diff_stats;
        let is_tree_view = self.view_mode.is_tree();
        if !is_tree_view {
            files.sort_by_key(|file| file.commit_status);
        }
        let flat_entries = Rc::new(files);
        let tree_entries: Rc<Vec<ChangedFileTreeEntry>> = if is_tree_view {
            Rc::new(build_changed_file_tree_entries(flat_entries.as_ref().clone(), &self.expanded_dirs))
        } else {
            Rc::default()
        };
        // Keep a pending reveal until the changed files have loaded.
        if self.files.is_some()
            && mem::take(&mut self.scroll_to_revealed)
            && let Some(ix) = self
                .revealed_path
                .as_ref()
                .and_then(|path| revealed_entry_index(is_tree_view, &flat_entries, &tree_entries, path))
        {
            self.files_scroll_handle.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        let revealed_path = self.revealed_path.clone();

        let view_toggle = IconButton::new("toggle-changed-files-view", IconName::ListTree)
            .icon_size(IconSize::Small)
            .toggle_state(is_tree_view)
            .tooltip({
                let tooltip = if is_tree_view { "Show Flat View" } else { "Show Tree View" };
                move |_, cx| Tooltip::for_action(tooltip, &ToggleChangedFilesView, cx)
            })
            .on_click(cx.listener(|this, _, _window, cx| this.toggle_view_mode(cx)));

        v_flex()
            .min_w_0()
            .flex_1()
            .overflow_hidden()
            .child(
                h_flex()
                    .p_2()
                    .pr_3()
                    .pb_1()
                    .gap_1()
                    .w_full()
                    .justify_between()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Label::new(format!(
                                    "{} Changed {}",
                                    changed_files_count,
                                    if changed_files_count == 1 { "File" } else { "Files" }
                                ))
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                            )
                            .child(Divider::vertical())
                            .child(view_toggle),
                    )
                    .child(DiffStat::new("commit-diff-stat", lines_added, lines_removed)),
            )
            .child(
                div()
                    .id("changed-files-container")
                    .flex_1()
                    .min_h_0()
                    .child({
                        let entry_count = if is_tree_view { tree_entries.len() } else { flat_entries.len() };
                        let panel = cx.weak_entity();
                        let indent_tree_entries = Rc::clone(&tree_entries);

                        uniform_list("changed-files-list", entry_count, move |range, _window, cx| {
                            let is_revealed =
                                |entry: &ChangedFileEntry| revealed_path.as_ref() == Some(&entry.repo_path);
                            range
                                .map(|ix| {
                                    if is_tree_view {
                                        match &tree_entries[ix] {
                                            ChangedFileTreeEntry::Directory(entry) => {
                                                entry.render(ix, panel.clone(), cx)
                                            }
                                            ChangedFileTreeEntry::File(entry) => entry.entry.render(
                                                ix,
                                                entry.depth,
                                                None,
                                                is_revealed(&entry.entry),
                                                panel.clone(),
                                                cx,
                                            ),
                                        }
                                    } else {
                                        let directory_label = (!flat_entries[ix].dir_path.is_empty())
                                            .then(|| flat_entries[ix].dir_path.clone());
                                        flat_entries[ix].render(
                                            ix,
                                            0,
                                            directory_label,
                                            is_revealed(&flat_entries[ix]),
                                            panel.clone(),
                                            cx,
                                        )
                                    }
                                })
                                .collect()
                        })
                        .when(is_tree_view, |list| {
                            list.with_decoration(
                                ui::indent_guides(px(TREE_INDENT), IndentGuideColors::panel())
                                    .with_left_offset(INDENT_GUIDE_LEFT_OFFSET)
                                    .with_compute_indents_fn(cx.entity(), move |_, range, _window, _cx| {
                                        range
                                            .map(|ix| match indent_tree_entries.get(ix) {
                                                Some(ChangedFileTreeEntry::Directory(entry)) => entry.depth,
                                                Some(ChangedFileTreeEntry::File(entry)) => entry.depth,
                                                None => 0,
                                            })
                                            .collect()
                                    }),
                            )
                        })
                        .size_full()
                        .track_scroll(&self.files_scroll_handle)
                    })
                    .vertical_scrollbar_for(&self.files_scroll_handle, window, cx),
            )
    }
}

impl Render for CommitDetailsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(sha) = self.sha else {
            return div().into_any_element();
        };

        v_flex()
            .size_full()
            .child(self.render_header(sha, window, cx))
            .child(Divider::horizontal())
            .child(self.render_message(window, cx))
            .child(Divider::horizontal())
            .child(self.render_changed_files(window, cx))
            .children(self.context_menu.as_ref().map(|(menu, position, _)| {
                deferred(anchored().position(*position).anchor(Anchor::TopLeft).child(menu.clone())).with_priority(1)
            }))
            .into_any_element()
    }
}

struct CopiedState {
    copied_at: Option<Instant>,
}

impl CopiedState {
    const fn new(_window: &mut Window, _cx: &mut Context<Self>) -> Self {
        Self { copied_at: None }
    }

    fn is_copied(&self) -> bool {
        self.copied_at.is_some_and(|copied_at| copied_at.elapsed() < COPIED_STATE_DURATION)
    }

    fn mark_copied(&mut self) {
        self.copied_at = Some(Instant::now());
    }
}

fn render_copy_button(
    id: &'static str,
    text: SharedString,
    icon: IconName,
    tooltip_label: &'static str,
    copied_label: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let copied_state: Entity<CopiedState> = window.use_keyed_state(id, cx, CopiedState::new);
    let is_copied = copied_state.read(cx).is_copied();
    let (icon, icon_color, tooltip_label) =
        if is_copied { (IconName::Check, Color::Success, copied_label) } else { (icon, Color::Muted, tooltip_label) };

    Button::new(id, text.clone())
        .start_icon(Icon::new(icon).size(IconSize::Small).color(icon_color))
        .label_size(LabelSize::Small)
        .truncate(true)
        .color(Color::Muted)
        .tooltip({
            let text = text.clone();
            move |_, cx| Tooltip::with_meta(tooltip_label, None, text.clone(), cx)
        })
        .on_click(move |_, _, cx| {
            copied_state.update(cx, |state, _cx| state.mark_copied());
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
            let state_id = copied_state.entity_id();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(COPIED_STATE_DURATION).await;
                cx.update(|cx| cx.notify(state_id));
            })
            .detach();
        })
}

actions!(
    git_graph,
    [
        /// Toggles the selected commit's changed files between flat and tree views.
        pub(crate) ToggleChangedFilesView,
    ]
);

pub(crate) fn format_timestamp(timestamp: i64) -> String {
    let Ok(datetime) = OffsetDateTime::from_unix_timestamp(timestamp) else {
        return "Unknown".to_owned();
    };

    let local_offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    let local_datetime = datetime.to_offset(local_offset);

    local_datetime
        .format(&format_description!(version = 3, "[day] [month repr:short] [year] [hour]:[minute]"))
        .unwrap_or_default()
}

/// Byte ranges of non-overlapping `query` occurrences in `text`, ignoring case, matching what
/// `git log --grep --fixed-strings --regexp-ignore-case` searched for.
pub(crate) fn search_match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }

    let mut ranges = Vec::new();
    let mut start = 0;
    while let Some(rest) = text.get(start..).filter(|rest| !rest.is_empty()) {
        if let Some(len) = case_insensitive_prefix_len(rest, query) {
            ranges.push(start..start + len);
            start += len;
        } else {
            start += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    ranges
}

/// Byte length of the prefix of `haystack` that equals `needle` ignoring case.
fn case_insensitive_prefix_len(haystack: &str, needle: &str) -> Option<usize> {
    let mut haystack_chars = haystack.char_indices();
    for needle_char in needle.chars() {
        let (_, haystack_char) = haystack_chars.next()?;
        if !haystack_char.to_lowercase().eq(needle_char.to_lowercase()) {
            return None;
        }
    }
    Some(haystack_chars.next().map_or(haystack.len(), |(index, _)| index))
}

/// Checks whether a ref name from git's `%D` decoration
///  format refers to the currently checked-out branch.
pub(crate) fn is_head_ref(ref_name: &str, head_branch_name: Option<&SharedString>) -> bool {
    head_branch_name
        .is_some_and(|head| ref_name == head.as_ref() || ref_name.strip_prefix("HEAD -> ") == Some(head.as_ref()))
}

pub(crate) fn render_ref_chip(
    name: SharedString,
    id: SharedString,
    accent_color: Hsla,
    is_head: bool,
    background: Hsla,
    on_secondary_click: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let tooltip_text = name.clone();

    div()
        .id(id)
        .min_w_0()
        .overflow_hidden()
        .child(Chip::new(name).label_size(LabelSize::Small).truncate().map(|chip| {
            if is_head {
                chip.icon(IconName::Check)
                    .bg_color(background.blend(accent_color.opacity(0.25)))
                    .border_color(accent_color.opacity(0.5))
            } else {
                chip.icon(IconName::GitBranch)
                    .icon_color(Color::Custom(accent_color))
                    .bg_color(background.blend(accent_color.opacity(0.08)))
                    .border_color(accent_color.opacity(0.25))
            }
        }))
        .on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            on_secondary_click(event.position, window, cx);
        })
        .tooltip(move |_window, cx| Tooltip::simple(tooltip_text.clone(), cx))
        .into_any_element()
}

/// Commit bodies are hard-wrapped, so single newlines must stay line breaks.
fn commit_message_style(base: MarkdownStyle) -> MarkdownStyle {
    MarkdownStyle { soft_break_as_hard_break: true, ..base }
}

fn compute_diff_stats(diff: &CommitDiff) -> (usize, usize) {
    diff.files.iter().map(file_diff_stats).fold((0, 0), |(added, removed), (a, r)| (added + a, removed + r))
}

/// Lines added and removed by a commit in one file.
pub(crate) fn file_diff_stats(file: &CommitFile) -> (usize, usize) {
    let old_text = file.old_text.as_deref().unwrap_or("");
    let new_text = file.new_text.as_deref().unwrap_or("");
    line_diff(old_text, new_text).iter().fold((0, 0), |(added, removed), (old_range, new_range)| {
        (added + (new_range.end - new_range.start) as usize, removed + (old_range.end - old_range.start) as usize)
    })
}

#[derive(Clone, Debug, PartialEq)]
struct ChangedFileEntry {
    status: FileStatus,
    commit_status: CommitFileStatus,
    file_name: SharedString,
    dir_path: SharedString,
    repo_path: RepoPath,
}

impl ChangedFileEntry {
    fn from_commit_file(file: &CommitFile) -> Self {
        let file_name: SharedString = file.path.file_name().map_or_default(|n| n.to_owned()).into();
        let dir_path: SharedString = file.path.parent().map_or_default(|p| p.as_unix_str().to_owned()).into();

        let status_code = match (&file.old_text, &file.new_text) {
            (None, Some(_)) => StatusCode::Added,
            (Some(_), None) => StatusCode::Deleted,
            _ => StatusCode::Modified,
        };

        let status =
            FileStatus::Tracked(TrackedStatus { index_status: status_code, worktree_status: StatusCode::Unmodified });

        Self { status, commit_status: file.status(), file_name, dir_path, repo_path: file.path.clone() }
    }

    fn render(
        &self,
        ix: usize,
        depth: usize,
        directory_label: Option<SharedString>,
        is_revealed: bool,
        panel: WeakEntity<CommitDetailsPanel>,
        _: &App,
    ) -> AnyElement {
        let file_name = self.file_name.clone();
        let repo_path = self.repo_path.clone();

        let content = [
            git_status_icon(self.status).into_any_element(),
            Label::new(file_name).single_line().truncate().into_any_element(),
        ]
        .into_iter()
        .chain(directory_label.map(|directory_label| {
            Label::new(directory_label).single_line().color(Color::Muted).truncate_start().into_any_element()
        }));

        changed_file_row(("changed-file", ix), depth, is_revealed, content)
            .on_click({
                let panel = panel.clone();
                let repo_path = repo_path.clone();
                move |_, _, cx| {
                    panel.update(cx, |_, cx| cx.emit(CommitDetailsEvent::OpenFile(repo_path.clone()))).ok();
                }
            })
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                panel
                    .update(cx, |panel, cx| {
                        panel.deploy_file_context_menu(event.position, repo_path.clone(), window, cx);
                    })
                    .ok();
            })
            .into_any_element()
    }
}

#[derive(Debug, PartialEq)]
enum ChangedFileTreeEntry {
    Directory(ChangedFileDirectoryEntry),
    File(ChangedFileTreeStatusEntry),
}

#[derive(Debug, PartialEq)]
struct ChangedFileTreeStatusEntry {
    entry: ChangedFileEntry,
    depth: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ChangedFilesViewMode {
    Flat,
    #[default]
    Tree,
}

impl ChangedFilesViewMode {
    const fn toggled(self) -> Self {
        match self {
            Self::Flat => Self::Tree,
            Self::Tree => Self::Flat,
        }
    }

    const fn is_tree(self) -> bool {
        matches!(self, Self::Tree)
    }
}

#[derive(Debug, PartialEq)]
struct ChangedFileDirectoryEntry {
    path: RepoPath,
    name: SharedString,
    depth: usize,
    expanded: bool,
}

impl ChangedFileDirectoryEntry {
    fn render(&self, ix: usize, panel: WeakEntity<CommitDetailsPanel>, cx: &App) -> AnyElement {
        let path = self.path.clone();
        let expanded = self.expanded;
        let folder_icon = FileIcons::get_folder_icon(expanded, path.as_std_path(), cx).map_or_else(
            || {
                let icon = if expanded { IconName::FolderOpen } else { IconName::Folder };
                Icon::new(icon).size(IconSize::Small).color(Color::Muted)
            },
            |icon| Icon::from_path(icon).size(IconSize::Small).color(Color::Muted),
        );

        let content = [
            folder_icon.into_any_element(),
            Label::new(self.name.clone()).single_line().color(Color::Muted).truncate().into_any_element(),
        ];
        changed_file_row(("changed-file-dir", ix), self.depth, false, content)
            .tooltip({
                let name = self.name.clone();
                move |_, cx| Tooltip::with_meta("Toggle Folder", None, name.clone(), cx)
            })
            .on_click(move |_, _, cx| {
                panel
                    .update(cx, |panel, cx| {
                        panel.expanded_dirs.insert(path.clone(), !expanded);
                        cx.notify();
                    })
                    .ok();
            })
            .into_any_element()
    }
}

/// A changed files row laid out like the git panel's (height, padding, tree
/// indent, icon gap), so the two lists read the same.
fn changed_file_row(
    id: impl Into<ElementId>,
    depth: usize,
    selected: bool,
    content: impl IntoIterator<Item = AnyElement>,
) -> Stateful<Div> {
    let colors = theme::theme().colors();
    h_flex()
        .id(id)
        .h(LIST_ITEM_HEIGHT)
        .w_full()
        .min_w_0()
        .pl_2p5()
        .pr_1()
        .border_l_1()
        .cursor_pointer()
        .child(h_flex().min_w_0().flex_1().gap_1().pl(changed_file_row_indent(depth)).children(content))
        .when(selected, |this| this.bg(colors.ghost_element_selected))
        .hover(|style| style.bg(colors.ghost_element_hover))
        .active(|style| style.bg(colors.ghost_element_active))
}

fn changed_file_row_indent(depth: usize) -> Pixels {
    px(depth as f32 * TREE_INDENT)
}

#[derive(Default)]
struct ChangedFileTreeNode {
    name: SharedString,
    path: Option<RepoPath>,
    children: BTreeMap<SharedString, ChangedFileTreeNode>,
    files: Vec<ChangedFileEntry>,
}

/// Folders containing `path`, outermost first.
fn ancestor_dirs(path: &RepoPath) -> Vec<RepoPath> {
    let mut dirs = Vec::new();
    let mut dir = path.parent();
    while let Some(parent) = dir.filter(|parent| !parent.is_empty()) {
        dirs.push(RepoPath::from_rel_path(parent));
        dir = parent.parent();
    }
    dirs.reverse();
    dirs
}

/// Row of `path` in the changed files list for the current view mode.
fn revealed_entry_index(
    is_tree_view: bool,
    flat_entries: &[ChangedFileEntry],
    tree_entries: &[ChangedFileTreeEntry],
    path: &RepoPath,
) -> Option<usize> {
    if is_tree_view {
        tree_entries
            .iter()
            .position(|entry| matches!(entry, ChangedFileTreeEntry::File(file) if &file.entry.repo_path == path))
    } else {
        flat_entries.iter().position(|entry| &entry.repo_path == path)
    }
}

fn build_changed_file_tree_entries(
    mut files: Vec<ChangedFileEntry>,
    expanded_dirs: &FxHashMap<RepoPath, bool>,
) -> Vec<ChangedFileTreeEntry> {
    files.sort_by(|a, b| a.repo_path.cmp(&b.repo_path));

    let mut root = ChangedFileTreeNode::default();
    for file in files {
        let components: Vec<&str> = file.repo_path.components().collect();
        if components.is_empty() {
            root.files.push(file);
            continue;
        }

        let mut current = &mut root;
        let mut current_path = String::new();

        for (ix, component) in components.iter().enumerate() {
            if ix == components.len() - 1 {
                current.files.push(file.clone());
            } else {
                if !current_path.is_empty() {
                    current_path.push('/');
                }
                current_path.push_str(component);

                let Ok(dir_path) = RepoPath::new(&current_path) else {
                    continue;
                };
                let component = SharedString::from(component.to_string());

                current = current.children.entry(component.clone()).or_insert_with(|| ChangedFileTreeNode {
                    name: component,
                    path: Some(dir_path),
                    ..Default::default()
                });
            }
        }
    }

    flatten_changed_file_tree(&root, 0, expanded_dirs)
}

fn flatten_changed_file_tree(
    node: &ChangedFileTreeNode,
    depth: usize,
    expanded_dirs: &FxHashMap<RepoPath, bool>,
) -> Vec<ChangedFileTreeEntry> {
    let mut entries = Vec::new();

    for child in node.children.values() {
        let (terminal, name) = compact_changed_file_directory_chain(child);
        let Some(path) = terminal.path.clone().or_else(|| child.path.clone()) else {
            continue;
        };
        let expanded = *expanded_dirs.get(&path).unwrap_or(&true);
        let child_entries = flatten_changed_file_tree(terminal, depth + 1, expanded_dirs);

        entries.push(ChangedFileTreeEntry::Directory(ChangedFileDirectoryEntry { path, name, depth, expanded }));

        if expanded {
            entries.extend(child_entries);
        }
    }

    entries.extend(
        node.files.iter().cloned().map(|entry| ChangedFileTreeEntry::File(ChangedFileTreeStatusEntry { entry, depth })),
    );
    entries
}

fn compact_changed_file_directory_chain(mut node: &ChangedFileTreeNode) -> (&ChangedFileTreeNode, SharedString) {
    let mut parts = vec![node.name.clone()];
    while node.files.is_empty() && node.children.len() == 1 {
        let Some(child) = node.children.values().next() else {
            continue;
        };
        if child.path.is_none() {
            break;
        }
        parts.push(child.name.clone());
        node = child;
    }
    (node, SharedString::from(parts.join("/")))
}

#[cfg(test)]
mod tests {

    use super::ChangedFileEntry;
    use super::ChangedFileTreeEntry;
    use super::ChangedFilesViewMode;
    use super::CommitDiff;
    use super::CommitFile;
    use super::CommitFileStatus;
    use super::FileStatus;
    use super::FxHashMap;
    use super::MarkdownStyle;
    use super::Range;
    use super::RepoPath;
    use super::SharedString;
    use super::StatusCode;
    use super::TREE_INDENT;
    use super::TrackedStatus;
    use super::ancestor_dirs;
    use super::build_changed_file_tree_entries;
    use super::case_insensitive_prefix_len;
    use super::changed_file_row_indent;
    use super::commit_message_style;
    use super::compute_diff_stats;
    use super::file_diff_stats;
    use super::format_timestamp;
    use super::is_head_ref;
    use super::px;
    use super::revealed_entry_index;
    use super::search_match_ranges;

    fn commit_file(path: &str, old_text: Option<&str>, new_text: Option<&str>) -> CommitFile {
        CommitFile {
            path: RepoPath::new(path).unwrap(),
            old_text: old_text.map(str::to_owned),
            new_text: new_text.map(str::to_owned),
            is_binary: false,
        }
    }

    fn entry(path: &str) -> ChangedFileEntry {
        ChangedFileEntry::from_commit_file(&commit_file(path, Some("a"), Some("b")))
    }

    fn describe(entries: &[ChangedFileTreeEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                ChangedFileTreeEntry::Directory(dir) => format!("{}dir {}", "  ".repeat(dir.depth), dir.name),
                ChangedFileTreeEntry::File(file) => {
                    format!("{}file {}", "  ".repeat(file.depth), file.entry.file_name)
                }
            })
            .collect()
    }

    #[test]
    fn ancestor_dirs_works() {
        let dirs = ancestor_dirs(&RepoPath::new("crates/git_ui/src/lib.rs").unwrap());
        let expected: Vec<RepoPath> =
            ["crates", "crates/git_ui", "crates/git_ui/src"].iter().map(|dir| RepoPath::new(dir).unwrap()).collect();
        assert_eq!(dirs, expected);
        assert!(ancestor_dirs(&RepoPath::new("README.md").unwrap()).is_empty());
    }

    #[test]
    fn revealed_entry_index_works() {
        let files = vec![entry("b.rs"), entry("src/a.rs")];
        let path = RepoPath::new("src/a.rs").unwrap();
        assert_eq!(revealed_entry_index(false, &files, &[], &path), Some(1));

        let tree = build_changed_file_tree_entries(files.clone(), &FxHashMap::default());
        assert_eq!(describe(&tree), ["dir src", "  file a.rs", "file b.rs"]);
        assert_eq!(revealed_entry_index(true, &files, &tree, &path), Some(1));
        assert_eq!(revealed_entry_index(true, &files, &tree, &RepoPath::new("missing.rs").unwrap()), None);
    }

    #[test]
    fn changed_file_entry_from_commit_file() {
        let added = ChangedFileEntry::from_commit_file(&commit_file("src/new.rs", None, Some("x")));
        assert_eq!(added.file_name.as_ref(), "new.rs");
        assert_eq!(added.dir_path.as_ref(), "src");
        assert_eq!(added.commit_status, CommitFileStatus::Added);
        assert_eq!(
            added.status,
            FileStatus::Tracked(TrackedStatus {
                index_status: StatusCode::Added,
                worktree_status: StatusCode::Unmodified
            })
        );

        let deleted = ChangedFileEntry::from_commit_file(&commit_file("old.rs", Some("x"), None));
        assert_eq!(deleted.dir_path.as_ref(), "");
        assert_eq!(deleted.commit_status, CommitFileStatus::Deleted);

        let modified = ChangedFileEntry::from_commit_file(&commit_file("a/b/c.rs", Some("x"), Some("y")));
        assert_eq!(modified.dir_path.as_ref(), "a/b");
        assert_eq!(modified.commit_status, CommitFileStatus::Modified);
    }

    #[test]
    fn build_changed_file_tree_entries_works() {
        let files = vec![entry("src/b.rs"), entry("README.md"), entry("src/a.rs"), entry("crates/ui/src/lib.rs")];

        let tree = build_changed_file_tree_entries(files.clone(), &FxHashMap::default());
        assert_eq!(
            describe(&tree),
            ["dir crates/ui/src", "  file lib.rs", "dir src", "  file a.rs", "  file b.rs", "file README.md"]
        );

        let mut collapsed = FxHashMap::default();
        collapsed.insert(RepoPath::new("src").unwrap(), false);
        let tree = build_changed_file_tree_entries(files, &collapsed);
        assert_eq!(describe(&tree), ["dir crates/ui/src", "  file lib.rs", "dir src", "file README.md"]);
    }

    #[test]
    fn compute_diff_stats_works() {
        let diff = CommitDiff {
            files: vec![
                commit_file("a.rs", Some("one\ntwo\n"), Some("one\nTWO\nthree\n")),
                commit_file("b.rs", None, Some("new\n")),
                commit_file("c.rs", Some("gone\n"), None),
            ],
            is_shallow_boundary: false,
        };
        assert_eq!(compute_diff_stats(&diff), (3, 2));
    }

    #[test]
    fn file_diff_stats_works() {
        assert_eq!(file_diff_stats(&commit_file("a.rs", Some("one\ntwo\n"), Some("one\nTWO\nthree\n"))), (2, 1));
        assert_eq!(file_diff_stats(&commit_file("b.rs", None, Some("new\n"))), (1, 0));
        assert_eq!(file_diff_stats(&commit_file("c.rs", Some("gone\n"), None)), (0, 1));
        assert_eq!(file_diff_stats(&commit_file("d.rs", Some("same\n"), Some("same\n"))), (0, 0));
    }

    #[test]
    fn changed_files_view_mode_toggled() {
        assert_eq!(ChangedFilesViewMode::default(), ChangedFilesViewMode::Tree);
        assert!(ChangedFilesViewMode::Tree.is_tree());
        assert_eq!(ChangedFilesViewMode::Tree.toggled(), ChangedFilesViewMode::Flat);
        assert_eq!(ChangedFilesViewMode::Flat.toggled(), ChangedFilesViewMode::Tree);
    }

    #[test]
    fn changed_file_row_indent_works() {
        assert_eq!(changed_file_row_indent(0), px(0.));
        assert_eq!(changed_file_row_indent(2), px(2. * TREE_INDENT));
    }

    #[test]
    fn commit_message_style_keeps_line_breaks() {
        assert!(commit_message_style(MarkdownStyle::default()).soft_break_as_hard_break);
    }

    #[test]
    fn format_timestamp_works() {
        // Local offset varies, so check the shape: "DD Mon YYYY HH:MM".
        let formatted = format_timestamp(1_700_000_000);
        let parts: Vec<&str> = formatted.split(' ').collect();
        assert_eq!(parts.len(), 4, "{formatted}");
        assert_eq!(parts[0].len(), 2);
        assert_eq!(parts[1].len(), 3);
        assert!(parts[2] == "2023", "{formatted}");
        assert_eq!(parts[3].len(), 5);
        assert_eq!(format_timestamp(i64::MAX), "Unknown");
    }

    #[test]
    fn search_match_ranges_works() {
        assert_eq!(search_match_ranges("Fix fix FIX", "fix"), vec![0..3, 4..7, 8..11]);
        assert_eq!(search_match_ranges("aaaa", "aa"), vec![0..2, 2..4]);
        assert_eq!(search_match_ranges("anything", ""), Vec::<Range<usize>>::new());
        assert_eq!(search_match_ranges("no match", "xyz"), Vec::<Range<usize>>::new());
        // Lowercasing `İ` changes its byte length; ranges must stay in original offsets.
        assert_eq!(search_match_ranges("İx fix", "fix"), vec![4..7]);
        assert_eq!(search_match_ranges("Ünïcode ÜNÏ", "ünï"), vec![0..5, 10..15]);
    }

    #[test]
    fn case_insensitive_prefix_len_works() {
        assert_eq!(case_insensitive_prefix_len("FooBar", "foo"), Some(3));
        assert_eq!(case_insensitive_prefix_len("Foo", "foo"), Some(3));
        assert_eq!(case_insensitive_prefix_len("Fo", "foo"), None);
        assert_eq!(case_insensitive_prefix_len("Bar", "foo"), None);
        assert_eq!(case_insensitive_prefix_len("ÄBC", "äb"), Some(3));
    }

    #[test]
    fn is_head_ref_works() {
        let head = Some(SharedString::from("main"));
        assert!(is_head_ref("main", head.as_ref()));
        assert!(is_head_ref("HEAD -> main", head.as_ref()));
        assert!(!is_head_ref("origin/main", head.as_ref()));
        assert!(!is_head_ref("main", None));
    }
}
