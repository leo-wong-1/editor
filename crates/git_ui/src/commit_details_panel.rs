use std::collections::BTreeMap;
use std::mem;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use actions::git_graph::ToggleChangedFilesView;
use actions::git_panel::CollapseSelectedEntry;
use actions::git_panel::ExpandSelectedEntry;
use actions::pane::RevealInProjectPanel;
use actions::workspace::CopyPath;
use actions::workspace::CopyRelativePath;
use actions::workspace::CycleLeftDock;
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
use gpui::FocusHandle;
use gpui::Focusable;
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
use gpui::SharedString;
use gpui::Stateful;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::UniformListScrollHandle;
use gpui::WeakEntity;
use gpui::Window;
use gpui::anchored;
use gpui::deferred;
use gpui::div;
use gpui::px;
use gpui::uniform_list;
use icons::SvgIcon;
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
use ui::ContextMenuEntry;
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

use crate::file_list::INDENT_GUIDE_LEFT_OFFSET;
use crate::file_list::LIST_ITEM_HEIGHT;
use crate::file_list::TREE_INDENT;
use crate::git_status_icon;

/// Shared with the commit diff's buffer header menu.
pub(crate) const REVEAL_FILE_IN_PROJECT: &str = "Reveal File in Project";

const COPIED_STATE_DURATION: Duration = Duration::from_secs(2);

pub(crate) enum CommitDetailsEvent {
    /// A changed file was clicked: it opens in the visible tab's mode, and
    /// focus stays in the sidebar.
    OpenFile(RepoPath),
    /// The keyboard selection moved to a changed file.
    SelectFile(RepoPath),
    /// "Show in Commit Diff" on a changed file's context menu, or `menu::Confirm`: the
    /// commit diff at that file.
    OpenDiff(RepoPath),
    /// "Open File Diff" on a changed file's context menu, or `menu::SecondaryConfirm`.
    OpenFileDiff(RepoPath),
    /// "Open Revision" on a changed file's context menu.
    OpenRevision(RepoPath),
    /// "Reveal File in Project" on a changed file's context menu.
    RevealFileInProject(RepoPath),
    /// A ref chip was right-clicked.
    DeployRefMenu { position: Point<Pixels>, name: SharedString },
    /// A commit in a range's list was clicked.
    SelectCommit(Oid),
}

/// The branches and tags at one end of a range, in its graph lane's color.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RangeEndRefs {
    pub(crate) names: Vec<SharedString>,
    pub(crate) color: Hsla,
    /// For an end no ref points at: the branch it is closest to, as `branch~N`.
    pub(crate) nearest: Option<SharedString>,
}

/// The other end of a range selection: the panel's `sha` is the newer commit.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CommitRange {
    pub(crate) older: Oid,
    pub(crate) older_refs: RangeEndRefs,
    pub(crate) newer_refs: RangeEndRefs,
    /// The commits the diff sums up, newest first; empty until loaded.
    pub(crate) commits: Arc<[Oid]>,
    /// `older` is not an ancestor: the diff compares the two commits' trees.
    pub(crate) is_compare: bool,
}

impl CommitRange {
    pub(crate) fn unloaded(older: Oid) -> Self {
        Self {
            older,
            older_refs: RangeEndRefs::default(),
            newer_refs: RangeEndRefs::default(),
            commits: Arc::default(),
            is_compare: false,
        }
    }

    /// `older..newer`, or `older ↔ newer` when the two are only compared.
    pub(crate) fn label(&self, newer: &str) -> String {
        let older = self.older.display_short();
        let newer = newer.get(0..git::SHORT_SHA_LENGTH).unwrap_or(newer);
        if self.is_compare { format!("{older} ↔ {newer}") } else { format!("{older}..{newer}") }
    }

    /// What git takes for this range (`git diff`, `git log`), up to `newer`.
    pub(crate) fn revision(&self, newer: &str) -> String {
        let older = self.older.display_short();
        if self.is_compare { format!("{older}..{newer}") } else { format!("{older}^..{newer}") }
    }

    pub(crate) fn summary(&self) -> String {
        match (self.is_compare, self.commits.len()) {
            (_, 0) => "Loading…".to_owned(),
            (true, _) => "Comparing 2 commits".to_owned(),
            (false, 1) => "1 commit".to_owned(),
            (false, count) => format!("{count} commits"),
        }
    }
}

/// Shown beside the git graph for the selected row and as the side card of a
/// commit view.
pub(crate) struct CommitDetailsPanel {
    repository: WeakEntity<Repository>,
    languages: Option<Arc<LanguageRegistry>>,
    sha: Option<Oid>,
    /// Set when the panel shows the combined diff of a range ending at `sha`.
    range: Option<CommitRange>,
    ref_names: Vec<SharedString>,
    ref_color: Hsla,
    files: Option<Vec<ChangedFileEntry>>,
    /// The changed files list as shown, rebuilt by `rebuild_rows` when the
    /// files, view mode or expanded folders change.
    rows: Rc<[ChangedFileTreeEntry]>,
    /// Kept so opening a file in the commit view skips reloading it from git.
    diff: Option<Arc<CommitDiff>>,
    diff_stats: (usize, usize),
    message: Option<Entity<Markdown>>,
    message_scroll_handle: ScrollHandle,
    search_highlight: Option<String>,
    files_scroll_handle: UniformListScrollHandle,
    view_mode: ChangedFilesViewMode,
    expanded_dirs: FxHashMap<RepoPath, bool>,
    focus_handle: FocusHandle,
    /// The selected row: a changed file (also the one whose revision is open
    /// in the active tab) or a folder.
    selected_path: Option<RepoPath>,
    scroll_to_selected: bool,
    metadata_collapsed: bool,
    message_collapsed: bool,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    message_task: Option<Task<()>>,
    diff_task: Option<Task<()>>,
    nearest_branch_task: Option<Task<()>>,
}

impl EventEmitter<CommitDetailsEvent> for CommitDetailsPanel {}

impl CommitDetailsPanel {
    pub(crate) fn new(languages: Option<Arc<LanguageRegistry>>, cx: &App) -> Self {
        Self {
            // A tab stop, so the workspace can land on it from the sidebar container.
            focus_handle: cx.focus_handle().tab_stop(true),
            repository: WeakEntity::new_invalid(),
            languages,
            sha: None,
            range: None,
            ref_names: Vec::new(),
            ref_color: Hsla::default(),
            files: None,
            rows: Rc::default(),
            diff: None,
            diff_stats: (0, 0),
            message: None,
            message_scroll_handle: ScrollHandle::new(),
            search_highlight: None,
            files_scroll_handle: UniformListScrollHandle::new(),
            view_mode: ChangedFilesViewMode::default(),
            expanded_dirs: FxHashMap::default(),
            selected_path: None,
            scroll_to_selected: false,
            metadata_collapsed: false,
            message_collapsed: false,
            context_menu: None,
            message_task: None,
            diff_task: None,
            nearest_branch_task: None,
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
        if self.sha == Some(sha) && self.range.is_none() && self.repository == repository.downgrade() {
            cx.notify();
            return;
        }
        self.reset(repository, sha, None);

        match repository.update(cx, |repo, cx| repo.fetch_commit_data(sha, true, cx).clone()) {
            CommitDataState::Loaded(data) => self.set_message(data.message.clone(), cx),
            CommitDataState::Loading(Some(receiver)) => {
                self.message_task = Some(cx.spawn(async move |this, cx| {
                    if let Ok(data) = receiver.await
                        && let Err(error) = this.update(cx, |this, cx| {
                            if this.sha == Some(data.sha) && this.range.is_none() {
                                this.set_message(data.message.clone(), cx);
                            }
                        })
                    {
                        log::error!("{error:#}");
                    }
                }));
            }
            CommitDataState::Loading(None) => {}
        }
        cx.notify();
    }

    fn reset(&mut self, repository: &Entity<Repository>, sha: Oid, range: Option<CommitRange>) {
        self.repository = repository.downgrade();
        self.sha = Some(sha);
        self.range = range;
        self.files = None;
        self.diff = None;
        self.diff_stats = (0, 0);
        self.message = None;
        self.expanded_dirs.clear();
        self.rebuild_rows();
        self.selected_path = None;
        self.files_scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        self.diff_task = None;
        self.message_task = None;
    }

    /// Shows the combined diff from `older` up to `newer`, loading it from the repository.
    pub(crate) fn set_range(
        &mut self,
        repository: &Entity<Repository>,
        newer: Oid,
        range: CommitRange,
        cx: &mut Context<Self>,
    ) {
        self.ref_names.clear();
        let older = range.older;
        // The same range again (e.g. after its refs moved): only the refs are taken.
        if self.sha == Some(newer)
            && self.repository == repository.downgrade()
            && let Some(shown) = self.range.as_mut().filter(|shown| shown.older == older)
        {
            let nearest = (shown.older_refs.nearest.take(), shown.newer_refs.nearest.take());
            shown.older_refs = RangeEndRefs { nearest: nearest.0, ..range.older_refs };
            shown.newer_refs = RangeEndRefs { nearest: nearest.1, ..range.newer_refs };
            self.load_nearest_branches(cx);
            cx.notify();
            return;
        }
        self.reset(repository, newer, Some(range));
        self.load_nearest_branches(cx);
        let range_task =
            repository.update(cx, |repo, cx| repo.load_commit_range(older.to_string(), newer.to_string(), cx));
        self.diff_task = Some(cx.spawn(async move |this, cx| {
            let loaded = match range_task.await {
                Ok(loaded) => loaded,
                Err(error) => {
                    log::error!("{error:#}");
                    return;
                }
            };
            this.update(cx, |this, cx| {
                let Some(range) = this.range.as_mut().filter(|range| range.older == older) else {
                    return;
                };
                if this.sha == Some(newer) {
                    range.commits = loaded.commits.into();
                    range.is_compare = loaded.is_compare;
                    this.set_diff(Arc::new(loaded.diff), cx);
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// Shows a range that is already loaded, as a commit view does for the graph's.
    pub(crate) fn set_loaded_range(
        &mut self,
        repository: &Entity<Repository>,
        newer: Oid,
        range: CommitRange,
        diff: Arc<CommitDiff>,
        cx: &mut Context<Self>,
    ) {
        self.ref_names.clear();
        self.reset(repository, newer, Some(range));
        self.load_nearest_branches(cx);
        self.set_diff(diff, cx);
    }

    /// Names the ends no ref points at after their closest branch, so both lines show.
    fn load_nearest_branches(&mut self, cx: &Context<Self>) {
        let (Some(newer), Some(range), Some(repository)) = (self.sha, &self.range, self.repository.upgrade()) else {
            return;
        };
        let older = range.older;
        let unnamed = |refs: &RangeEndRefs| refs.names.is_empty() && refs.nearest.is_none();
        let ends = [(older, unnamed(&range.older_refs)), (newer, unnamed(&range.newer_refs))];
        let lookups: Vec<_> = ends
            .into_iter()
            .filter(|(_, unnamed)| *unnamed)
            .map(|(sha, _)| (sha, repository.read(cx).nearest_branch(sha.to_string(), cx)))
            .collect();
        if lookups.is_empty() {
            return;
        }
        self.nearest_branch_task = Some(cx.spawn(async move |this, cx| {
            for (sha, lookup) in lookups {
                let nearest = match lookup.await {
                    Ok(nearest) => nearest,
                    Err(error) => {
                        log::error!("{error:#}");
                        continue;
                    }
                };
                this.update(cx, |this, cx| {
                    let Some(range) = this.range.as_mut().filter(|range| range.older == older) else {
                        return;
                    };
                    if this.sha == Some(newer) {
                        let refs = if sha == older { &mut range.older_refs } else { &mut range.newer_refs };
                        refs.nearest = nearest.map(SharedString::from);
                        cx.notify();
                    }
                })
                .ok();
            }
        }));
    }

    /// The range shown, with its commits once `diff` is there.
    pub(crate) const fn range(&self) -> Option<&CommitRange> {
        self.range.as_ref()
    }

    /// Loads the changed files of the current commit from the repository.
    pub(crate) fn load_diff(&mut self, cx: &mut Context<Self>) {
        let (Some(sha), Some(repository)) = (self.sha, self.repository.upgrade()) else {
            return;
        };
        let diff_task = repository.update(cx, |repo, cx| repo.load_commit_diff(sha.to_string(), false, cx));
        self.diff_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(diff) = diff_task.await {
                this.update(cx, |this, cx| {
                    if this.sha == Some(sha) && this.range.is_none() {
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
        self.rebuild_rows();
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
        if expand_ancestor_dirs(&mut self.expanded_dirs, repo_path) {
            self.rebuild_rows();
        }
        self.select_path(repo_path.clone(), cx);
    }

    fn select_path(&mut self, path: RepoPath, cx: &mut Context<Self>) {
        self.selected_path = Some(path);
        self.scroll_to_selected = true;
        cx.notify();
    }

    fn rows(&self) -> Rc<[ChangedFileTreeEntry]> {
        Rc::clone(&self.rows)
    }

    fn rebuild_rows(&mut self) {
        self.rows =
            changed_file_rows(self.files.clone().unwrap_or_default(), self.view_mode, &self.expanded_dirs).into();
    }

    /// The selected row, if any.
    pub(crate) const fn selected_path(&self) -> Option<&RepoPath> {
        self.selected_path.as_ref()
    }

    fn selected_row(&self, rows: &[ChangedFileTreeEntry]) -> Option<usize> {
        row_index(rows, self.selected_path.as_ref()?)
    }

    /// Selects row `ix`, telling the tab when it is a file.
    fn select_row(&mut self, rows: &[ChangedFileTreeEntry], ix: usize, cx: &mut Context<Self>) {
        let Some(row) = rows.get(ix) else {
            return;
        };
        if let ChangedFileTreeEntry::File(file) = row {
            cx.emit(CommitDetailsEvent::SelectFile(file.entry.repo_path.clone()));
        }
        self.select_path(row.path().clone(), cx);
    }

    fn step_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        let rows = self.rows();
        if let Some(ix) = step_row(self.selected_row(&rows), rows.len(), forward) {
            self.select_row(&rows, ix, cx);
        }
    }

    fn select_next(&mut self, _: &actions::menu::SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        self.step_selection(true, cx);
    }

    fn select_previous(&mut self, _: &actions::menu::SelectPrevious, _: &mut Window, cx: &mut Context<Self>) {
        self.step_selection(false, cx);
    }

    fn select_first(&mut self, _: &actions::menu::SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        self.select_row(&self.rows(), 0, cx);
    }

    fn select_last(&mut self, _: &actions::menu::SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        self.select_row(&rows, rows.len().saturating_sub(1), cx);
    }

    /// "Show in Commit Diff" for the selected file, or toggles the selected folder (as the git panel does).
    fn confirm(&mut self, _: &actions::menu::Confirm, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        match self.selected_row(&rows).and_then(|ix| rows.get(ix)) {
            Some(ChangedFileTreeEntry::Directory(dir)) => self.set_dir_expanded(dir.path.clone(), !dir.expanded, cx),
            Some(ChangedFileTreeEntry::File(file)) => {
                cx.emit(CommitDetailsEvent::OpenDiff(file.entry.repo_path.clone()));
            }
            None => {}
        }
    }

    /// "Open File Diff" for the selected file.
    fn secondary_confirm(&mut self, _: &actions::menu::SecondaryConfirm, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        if let Some(ChangedFileTreeEntry::File(file)) = self.selected_row(&rows).and_then(|ix| rows.get(ix)) {
            cx.emit(CommitDetailsEvent::OpenFileDiff(file.entry.repo_path.clone()));
        }
    }

    fn set_dir_expanded(&mut self, path: RepoPath, expanded: bool, cx: &mut Context<Self>) {
        self.expanded_dirs.insert(path, expanded);
        self.rebuild_rows();
        cx.notify();
    }

    /// Expands the selected folder, or moves on to the next row (as the git panel does).
    fn expand_selected(&mut self, _: &ExpandSelectedEntry, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        match self.selected_row(&rows).and_then(|ix| rows.get(ix)) {
            Some(ChangedFileTreeEntry::Directory(dir)) if !dir.expanded => {
                self.set_dir_expanded(dir.path.clone(), true, cx);
            }
            _ => self.step_selection(true, cx),
        }
    }

    /// Collapses the selected folder, or the folder holding the selected row
    /// (selecting it). Outside any folder it moves to the previous row.
    fn collapse_selected(&mut self, _: &CollapseSelectedEntry, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        let selected = self.selected_row(&rows);
        let dir = selected.and_then(|ix| match &rows[ix] {
            ChangedFileTreeEntry::Directory(dir) if dir.expanded => Some(dir),
            ChangedFileTreeEntry::Directory(_) | ChangedFileTreeEntry::File(_) => {
                let ix = parent_dir_index(&rows, ix)?;
                rows[ix].directory()
            }
        });
        let Some(dir) = dir else {
            self.step_selection(false, cx);
            return;
        };
        self.set_dir_expanded(dir.path.clone(), false, cx);
        self.select_path(dir.path.clone(), cx);
    }

    fn copy_path(&mut self, _: &CopyPath, _: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Some(repository)) = (self.selected_path.as_ref(), self.repository.upgrade()) else {
            return;
        };
        let abs_path = repository.read(cx).repo_path_to_abs_path(path);
        cx.write_to_clipboard(ClipboardItem::new_string(abs_path.to_string_lossy().into_owned()));
    }

    fn copy_relative_path(&mut self, _: &CopyRelativePath, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.selected_path.as_ref() {
            cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_owned()));
        }
    }

    fn reveal_selected_in_project(&mut self, _: &RevealInProjectPanel, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        if let Some(ChangedFileTreeEntry::File(file)) = self.selected_row(&rows).and_then(|ix| rows.get(ix)) {
            cx.emit(CommitDetailsEvent::RevealFileInProject(file.entry.repo_path.clone()));
        }
    }

    /// Highlights `query` matches in the commit message.
    pub(crate) fn set_search_highlight(&mut self, query: Option<&str>, cx: &mut Context<Self>) {
        self.search_highlight = query.map(str::to_owned);
        self.apply_search_highlight(cx);
    }

    pub(crate) fn toggle_view_mode(&mut self, cx: &mut Context<Self>) {
        self.view_mode = self.view_mode.toggled();
        self.rebuild_rows();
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
        self.selected_path = Some(repo_path.clone());
        let focus_handle = self.focus_handle.clone();
        // A binary file has no text to show as a revision.
        let is_binary = self
            .diff
            .as_ref()
            .is_some_and(|diff| diff.files.iter().any(|file| file.path == repo_path && file.is_binary));
        let context_menu = ContextMenu::build(window, cx, move |menu, _, _| {
            let emit = |event: fn(RepoPath) -> CommitDetailsEvent| {
                let panel = panel.clone();
                let repo_path = repo_path.clone();
                move |_: &mut Window, cx: &mut App| {
                    panel.update(cx, |_, cx| cx.emit(event(repo_path.clone()))).ok();
                }
            };
            let relative_path = repo_path.display().to_owned();
            menu.context(focus_handle)
                // The keys the git panel's file menu shows for the same entries.
                .entry(
                    "Show in Commit Diff",
                    Some(Box::new(actions::menu::Confirm)),
                    emit(CommitDetailsEvent::OpenDiff),
                )
                .entry(
                    "Open File Diff",
                    Some(Box::new(actions::menu::SecondaryConfirm)),
                    emit(CommitDetailsEvent::OpenFileDiff),
                )
                .item(
                    ContextMenuEntry::new("Open Revision")
                        .disabled(is_binary)
                        .handler(emit(CommitDetailsEvent::OpenRevision)),
                )
                .separator()
                .when_some(abs_path, |menu, abs_path| {
                    menu.entry("Copy Path", Some(Box::new(CopyPath)), move |_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(abs_path.to_string_lossy().into_owned()));
                    })
                })
                .entry("Copy Repository-Relative Path", Some(Box::new(CopyRelativePath)), move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(relative_path.clone()));
                })
                .separator()
                .entry(
                    REVEAL_FILE_IN_PROJECT,
                    Some(Box::new(RevealInProjectPanel)),
                    emit(CommitDetailsEvent::RevealFileInProject),
                )
        });
        window.focus(&context_menu.focus_handle(cx), cx);
        let subscription = cx.subscribe_in(
            &context_menu,
            window,
            |this: &mut CommitDetailsPanel, menu, _: &DismissEvent, window, cx| {
                // Back to the list, unless the chosen entry moved focus elsewhere.
                if menu.focus_handle(cx).contains_focused(window, cx) {
                    window.focus(&this.focus_handle, cx);
                }
                this.context_menu.take();
                cx.notify();
            },
        );
        self.context_menu = Some((context_menu, position, subscription));
        cx.notify();
    }

    fn set_message(&mut self, message: SharedString, cx: &mut Context<Self>) {
        let languages = self.languages.clone();
        self.message = Some(cx.new(|cx| Markdown::new(message, languages, None, cx)));
        self.message_scroll_handle = ScrollHandle::new();
        self.message_task = None;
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
                                icons::ENVELOPE,
                                "Copy Email",
                                "Email Copied!",
                                window,
                                cx,
                            ))
                        })
                        .child(render_copy_button(
                            "sha-copy",
                            full_sha,
                            icons::HASH,
                            "Copy Commit SHA",
                            "Commit SHA Copied!",
                            window,
                            cx,
                        )),
                )
            })
    }

    /// Both ends with their branches and tags, newer first as in the graph.
    fn render_range_header(&self, sha: Oid, range: &CommitRange, cx: &App) -> impl IntoElement {
        let head_branch_name: Option<SharedString> = self.repository.upgrade().and_then(|repository| {
            repository.read(cx).branch.as_ref().map(|branch| SharedString::from(branch.name().to_owned()))
        });
        let background = theme::theme().colors().editor_background;
        let end = |title: &'static str, sha: Oid, refs: &RangeEndRefs| {
            h_flex()
                .w_full()
                .gap_1p5()
                .flex_wrap()
                .child(div().w(gpui::rems(2.)).child(Label::new(title).size(LabelSize::Small).color(Color::Muted)))
                .child(Label::new(sha.display_short()).size(LabelSize::Small))
                .children(refs.names.iter().map(|name| {
                    ref_chip(name.clone(), refs.color, is_head_ref(name, head_branch_name.as_ref()), background)
                }))
                // No ref of its own: the closest branch, muted as it only locates the commit.
                .children(refs.names.is_empty().then(|| refs.nearest.clone()).flatten().map(|nearest| {
                    Chip::new(nearest)
                        .label_size(LabelSize::Small)
                        .label_color(Color::Muted)
                        .truncate()
                        .icon(icons::GIT_BRANCH)
                        .icon_color(Color::Muted)
                }))
        };
        v_flex()
            .w_full()
            .p_2()
            .gap_1p5()
            .child(h_flex().w_full().py_1().justify_center().child(Label::new(range.summary())))
            .child(end("to", sha, &range.newer_refs))
            .child(end("from", range.older, &range.older_refs))
    }

    /// The commits a range sums up, in place of a message; a click goes to that commit.
    fn render_range_commits(&self, range: &CommitRange, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let collapsed = self.message_collapsed;
        let repository = self.repository.upgrade();
        let rows = range.commits.iter().enumerate().map(|(ix, &sha)| {
            let data = repository.as_ref().map(|repository| {
                repository.update(cx, |repository, cx| repository.fetch_commit_data(sha, false, cx).clone())
            });
            let subject = match data {
                Some(CommitDataState::Loaded(data)) => data.subject.clone(),
                _ => "Loading…".into(),
            };
            h_flex()
                .id(("range-commit", ix))
                .w_full()
                .h(LIST_ITEM_HEIGHT)
                .px_2()
                .gap_2()
                .rounded_sm()
                .hover(|style| style.bg(theme::theme().colors().element_hover))
                .child(Label::new(sha.display_short()).size(LabelSize::Small).color(Color::Muted))
                .child(div().flex_1().overflow_hidden().child(Label::new(subject).size(LabelSize::Small).truncate()))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(CommitDetailsEvent::SelectCommit(sha))))
        });
        let rows: Vec<_> = if collapsed { Vec::new() } else { rows.collect() };

        v_flex()
            .w_full()
            .py_2()
            .pl_2()
            .gap_1()
            .child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .child(Disclosure::new("toggle-range-commits", !collapsed).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.message_collapsed = !this.message_collapsed;
                            cx.notify();
                        },
                    )))
                    .child(Label::new("Commits").size(LabelSize::Small).color(Color::Muted)),
            )
            .when(!collapsed, |this| {
                this.child(
                    div()
                        .relative()
                        .w_full()
                        .child(
                            v_flex()
                                .id("range-commits")
                                .w_full()
                                .max_h(gpui::rems(14.))
                                .overflow_y_scroll()
                                .track_scroll(&self.message_scroll_handle)
                                .children(rows),
                        )
                        .vertical_scrollbar_for(&self.message_scroll_handle, window, cx),
                )
            })
            .into_any_element()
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
        let changed_files_count = self.files.as_ref().map_or(0, Vec::len);
        let (lines_added, lines_removed) = self.diff_stats;
        let is_tree_view = self.view_mode.is_tree();
        let focused = self.focus_handle.is_focused(window);
        let rows = self.rows();
        // The sidebar's keys need a target as soon as it is focused. Nothing is opened.
        if focused && self.selected_path.is_none() {
            self.selected_path = rows.first().map(|row| row.path().clone());
        }
        // Keep a pending scroll until the changed files have loaded.
        if self.files.is_some()
            && mem::take(&mut self.scroll_to_selected)
            && let Some(ix) = self.selected_row(&rows)
        {
            self.files_scroll_handle.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        let selected_path = self.selected_path.clone();

        let view_toggle = IconButton::new("toggle-changed-files-view", icons::LIST_TREE)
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
                        let panel = cx.weak_entity();
                        let indent_rows = Rc::clone(&rows);

                        uniform_list("changed-files-list", rows.len(), move |range, _window, cx| {
                            range
                                .map(|ix| {
                                    let row = &rows[ix];
                                    let selection =
                                        RowSelection { selected: selected_path.as_ref() == Some(row.path()), focused };
                                    match row {
                                        ChangedFileTreeEntry::Directory(entry) => {
                                            entry.render(ix, selection, panel.clone())
                                        }
                                        ChangedFileTreeEntry::File(file) => {
                                            let directory_label = (!is_tree_view && !file.entry.dir_path.is_empty())
                                                .then(|| file.entry.dir_path.clone());
                                            file.entry.render(
                                                ix,
                                                file.depth,
                                                directory_label,
                                                selection,
                                                panel.clone(),
                                                cx,
                                            )
                                        }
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
                                            .map(|ix| indent_rows.get(ix).map_or(0, ChangedFileTreeEntry::depth))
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
            .key_context("CommitDetails")
            .track_focus(&self.focus_handle)
            .action_table(&cx.entity(), &COMMIT_DETAILS_ACTIONS)
            .size_full()
            .map(|this| match self.range.clone() {
                Some(range) => this
                    .child(self.render_range_header(sha, &range, cx))
                    .child(Divider::horizontal())
                    .child(self.render_range_commits(&range, window, cx)),
                None => this
                    .child(self.render_header(sha, window, cx))
                    .child(Divider::horizontal())
                    .child(self.render_message(window, cx)),
            })
            .child(Divider::horizontal())
            .child(self.render_changed_files(window, cx))
            .children(self.context_menu.as_ref().map(|(menu, position, _)| {
                deferred(anchored().position(*position).anchor(Anchor::TopLeft).child(menu.clone())).with_priority(1)
            }))
            .into_any_element()
    }
}

impl Focusable for CommitDetailsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

static COMMIT_DETAILS_ACTIONS: std::sync::LazyLock<gpui::ActionTable<CommitDetailsPanel>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<CommitDetailsPanel>::default();
        t.add(CommitDetailsPanel::select_next);
        t.add(CommitDetailsPanel::select_previous);
        t.add(CommitDetailsPanel::select_first);
        t.add(CommitDetailsPanel::select_last);
        t.add(CommitDetailsPanel::confirm);
        t.add(CommitDetailsPanel::secondary_confirm);
        t.add(CommitDetailsPanel::expand_selected);
        t.add(CommitDetailsPanel::collapse_selected);
        t.add(CommitDetailsPanel::copy_path);
        t.add(CommitDetailsPanel::copy_relative_path);
        t.add(CommitDetailsPanel::reveal_selected_in_project);
        t.add(|this, _: &ToggleChangedFilesView, _, cx| this.toggle_view_mode(cx));
        // Back to the history tab: in Git History mode this toggles sidebar focus.
        t.add(|_, _: &actions::menu::Cancel, window, cx| window.dispatch_action(Box::new(CycleLeftDock), cx));
        t
    });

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
    icon: SvgIcon,
    tooltip_label: &'static str,
    copied_label: &'static str,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let copied_state: Entity<CopiedState> = window.use_keyed_state(id, cx, CopiedState::new);
    let is_copied = copied_state.read(cx).is_copied();
    let (icon, icon_color, tooltip_label) =
        if is_copied { (icons::CHECK, Color::Success, copied_label) } else { (icon, Color::Muted, tooltip_label) };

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

/// The chip `render_ref_chip` shows, also used to measure it.
pub(crate) fn ref_chip(name: SharedString, accent_color: Hsla, is_head: bool, background: Hsla) -> Chip {
    Chip::new(name).label_size(LabelSize::Small).truncate().map(|chip| {
        if is_head {
            chip.icon(icons::CHECK)
                .bg_color(background.blend(accent_color.opacity(0.25)))
                .border_color(accent_color.opacity(0.5))
        } else {
            chip.icon(icons::GIT_BRANCH)
                .icon_color(Color::Custom(accent_color))
                .bg_color(background.blend(accent_color.opacity(0.08)))
                .border_color(accent_color.opacity(0.25))
        }
    })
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
        .child(ref_chip(name, accent_color, is_head, background))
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
        let file_name: SharedString = file.path.file_name().map_or_default(ToOwned::to_owned).into();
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
        selection: RowSelection,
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

        changed_file_row(("changed-file", ix), depth, selection, content)
            .on_click({
                let panel = panel.clone();
                let repo_path = repo_path.clone();
                move |_, _, cx| {
                    panel
                        .update(cx, |panel, cx| {
                            panel.selected_path = Some(repo_path.clone());
                            cx.emit(CommitDetailsEvent::OpenFile(repo_path.clone()));
                            cx.notify();
                        })
                        .ok();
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

impl ChangedFileTreeEntry {
    const fn path(&self) -> &RepoPath {
        match self {
            Self::Directory(dir) => &dir.path,
            Self::File(file) => &file.entry.repo_path,
        }
    }

    const fn depth(&self) -> usize {
        match self {
            Self::Directory(dir) => dir.depth,
            Self::File(file) => file.depth,
        }
    }

    const fn directory(&self) -> Option<&ChangedFileDirectoryEntry> {
        match self {
            Self::Directory(dir) => Some(dir),
            Self::File(_) => None,
        }
    }
}

#[derive(Clone, Copy)]
struct RowSelection {
    selected: bool,
    /// Whether the sidebar has focus, which outlines the selected row.
    focused: bool,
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
    fn render(&self, ix: usize, selection: RowSelection, panel: WeakEntity<CommitDetailsPanel>) -> AnyElement {
        let path = self.path.clone();
        let expanded = self.expanded;
        let folder_icon = Icon::new(FileIcons::get_folder_icon(expanded, path.as_std_path()))
            .size(IconSize::Small)
            .color(Color::Muted);

        let content = [
            folder_icon.into_any_element(),
            Label::new(self.name.clone()).single_line().color(Color::Muted).truncate().into_any_element(),
        ];
        changed_file_row(("changed-file-dir", ix), self.depth, selection, content)
            .tooltip({
                let name = self.name.clone();
                move |_, cx| Tooltip::with_meta("Toggle Folder", None, name.clone(), cx)
            })
            .on_click(move |_, _, cx| {
                panel
                    .update(cx, |panel, cx| {
                        panel.selected_path = Some(path.clone());
                        panel.set_dir_expanded(path.clone(), !expanded, cx);
                    })
                    .ok();
            })
            .into_any_element()
    }
}

/// A changed files row laid out like the git panel's (height, padding, border,
/// tree indent, icon gap, focused outline), so the two lists read the same.
fn changed_file_row(
    id: impl Into<ElementId>,
    depth: usize,
    selection: RowSelection,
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
        .border_1()
        .border_r_2()
        .cursor_pointer()
        .child(h_flex().min_w_0().flex_1().gap_1().pl(changed_file_row_indent(depth)).children(content))
        .when(selection.selected, |this| this.bg(colors.ghost_element_selected))
        .when(selection.selected && selection.focused, |this| this.border_color(colors.panel_focused_border))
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

/// Expands the folders containing `path`. Returns whether any was collapsed
/// (folders are expanded unless recorded otherwise).
fn expand_ancestor_dirs(expanded_dirs: &mut FxHashMap<RepoPath, bool>, path: &RepoPath) -> bool {
    let mut changed = false;
    for dir in ancestor_dirs(path) {
        changed |= expanded_dirs.insert(dir, true) == Some(false);
    }
    changed
}

/// Rows of the changed files list in display order: folders and files as a
/// tree, or the files alone grouped by status.
fn changed_file_rows(
    mut files: Vec<ChangedFileEntry>,
    view_mode: ChangedFilesViewMode,
    expanded_dirs: &FxHashMap<RepoPath, bool>,
) -> Vec<ChangedFileTreeEntry> {
    if view_mode.is_tree() {
        return build_changed_file_tree_entries(files, expanded_dirs);
    }
    files.sort_by_key(|file| file.commit_status);
    files.into_iter().map(|entry| ChangedFileTreeEntry::File(ChangedFileTreeStatusEntry { entry, depth: 0 })).collect()
}

/// Row of the file or folder at `path`.
fn row_index(rows: &[ChangedFileTreeEntry], path: &RepoPath) -> Option<usize> {
    rows.iter().position(|row| row.path() == path)
}

/// The row one step from `current`, stopping at the ends. With nothing
/// selected it is the first row.
fn step_row(current: Option<usize>, len: usize, forward: bool) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(match current {
        None => 0,
        Some(ix) if forward => (ix + 1).min(last),
        Some(ix) => ix.saturating_sub(1),
    })
}

/// Row of the folder holding row `ix`.
fn parent_dir_index(rows: &[ChangedFileTreeEntry], ix: usize) -> Option<usize> {
    let depth = rows.get(ix)?.depth();
    rows[..ix].iter().rposition(|row| row.directory().is_some() && row.depth() < depth)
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
    use super::changed_file_rows;
    use super::commit_message_style;
    use super::compute_diff_stats;
    use super::expand_ancestor_dirs;
    use super::file_diff_stats;
    use super::format_timestamp;
    use super::is_head_ref;
    use super::parent_dir_index;
    use super::px;
    use super::row_index;
    use super::search_match_ranges;
    use super::step_row;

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
    fn commit_range_label_and_summary() {
        let older: git::Oid = "1111111111111111111111111111111111111111".parse().unwrap();
        let newer = "2222222222222222222222222222222222222222";
        let mut range = super::CommitRange::unloaded(older);
        assert_eq!(range.label(newer), "1111111..2222222");
        assert_eq!(range.summary(), "Loading…");
        assert!(range.older_refs.names.is_empty() && range.newer_refs.names.is_empty());

        range.commits = vec![older].into();
        assert_eq!(range.summary(), "1 commit");
        range.commits = vec![older; 3].into();
        assert_eq!(range.summary(), "3 commits");

        assert_eq!(range.revision("2222222"), "1111111^..2222222");

        range.is_compare = true;
        assert_eq!(range.revision("2222222"), "1111111..2222222");
        assert_eq!(range.label(newer), "1111111 ↔ 2222222");
        assert_eq!(range.summary(), "Comparing 2 commits");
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
    fn expand_ancestor_dirs_works() {
        let path = RepoPath::new("a/b/x.rs").unwrap();
        let (a, b) = (RepoPath::new("a").unwrap(), RepoPath::new("a/b").unwrap());
        let mut expanded = FxHashMap::default();
        assert!(!expand_ancestor_dirs(&mut expanded, &path));
        assert_eq!(expanded.get(&a), Some(&true));
        expanded.insert(b.clone(), false);
        assert!(expand_ancestor_dirs(&mut expanded, &path));
        assert_eq!(expanded.get(&b), Some(&true));
        assert!(!expand_ancestor_dirs(&mut expanded, &RepoPath::new("top.rs").unwrap()));
    }

    #[test]
    fn changed_file_rows_and_row_index() {
        let files = vec![entry("b.rs"), entry("src/a.rs")];
        let path = RepoPath::new("src/a.rs").unwrap();
        let dir = RepoPath::new("src").unwrap();
        let expanded = FxHashMap::default();

        let flat = changed_file_rows(files.clone(), ChangedFilesViewMode::Flat, &expanded);
        assert_eq!(describe(&flat), ["file b.rs", "file a.rs"]);
        assert_eq!(row_index(&flat, &path), Some(1));
        assert_eq!(row_index(&flat, &dir), None);

        let tree = changed_file_rows(files, ChangedFilesViewMode::Tree, &expanded);
        assert_eq!(describe(&tree), ["dir src", "  file a.rs", "file b.rs"]);
        assert_eq!(row_index(&tree, &path), Some(1));
        assert_eq!(row_index(&tree, &dir), Some(0));
        assert_eq!(row_index(&tree, &RepoPath::new("missing.rs").unwrap()), None);
    }

    #[test]
    fn step_row_works() {
        assert_eq!(step_row(None, 0, true), None);
        assert_eq!(step_row(None, 3, true), Some(0));
        assert_eq!(step_row(None, 3, false), Some(0));
        assert_eq!(step_row(Some(1), 3, true), Some(2));
        assert_eq!(step_row(Some(2), 3, true), Some(2));
        assert_eq!(step_row(Some(1), 3, false), Some(0));
        assert_eq!(step_row(Some(0), 3, false), Some(0));
    }

    #[test]
    fn parent_dir_index_works() {
        let files = vec![entry("a/b/x.rs"), entry("a/y.rs"), entry("z.rs")];
        let rows = changed_file_rows(files, ChangedFilesViewMode::Tree, &FxHashMap::default());
        assert_eq!(describe(&rows), ["dir a", "  dir b", "    file x.rs", "  file y.rs", "file z.rs"]);
        assert_eq!(parent_dir_index(&rows, 0), None);
        assert_eq!(parent_dir_index(&rows, 1), Some(0));
        assert_eq!(parent_dir_index(&rows, 2), Some(1));
        assert_eq!(parent_dir_index(&rows, 3), Some(0));
        assert_eq!(parent_dir_index(&rows, 4), None);
        assert_eq!(parent_dir_index(&rows, 9), None);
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
