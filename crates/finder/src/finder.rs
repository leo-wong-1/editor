use std::borrow::Cow;
use std::cmp;
use std::mem;
use std::ops::Range;
use std::ops::RangeInclusive;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use actions::search::ToggleIncludeIgnored;
use editor::Editor;
use file_icons::FileIcons;
use futures::future::join_all;
use fuzzy::PathMatch;
use fuzzy::PathMatchCandidate;
use gpui::Action;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::KeyContext;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Rems;
use gpui::Render;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::div;
use gpui::px;
use gpui_util::ResultExt as _;
use gpui_util::post_inc;
use language::BufferSnapshot;
use language::WorktreeId;
use open_path::OpenPathPrompt;
use path::rel_path::RelPath;
use picker::Picker;
use picker::PickerDelegate;
use picker::parts;
use project::PathMatchCandidateSet;
use project::Project;
use project::ProjectPath;
use project::worktree_store::WorktreeStore;
use rope::Point;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use ui::Button;
use ui::ButtonCommon as _;
use ui::Checkbox;
use ui::Clickable as _;
use ui::Color;
use ui::HighlightedLabel;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::KeyBinding;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::ListItem;
use ui::ListItemSpacing;
use ui::StyledExt as _;
use ui::TextSize;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::h_flex;
use ui::v_flex;
use util::paths;
use util::paths::PathWithPosition;
use workspace::MAX_RECENT_SELECTIONS;
use workspace::ModalView;
use workspace::OpenOptions;
use workspace::OpenVisible;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::notifications::NotifyResultExt as _;
use workspace::searchable::SeedQuery;

use crate::symbols::SymbolsDelegate;
use crate::tabs::TabsDelegate;

mod open_path;
mod symbols;
mod tabs;

actions!(
    finder,
    [
        /// Opens the selected file in the editor without dismissing the finder,
        /// so additional files can be opened in sequence.
        pub(crate) OpenWithoutDismiss,
        /// Switches the finder to searching project files.
        pub ShowFiles,
        /// Switches the finder to searching project symbols.
        pub ShowSymbols,
        /// Switches the finder to searching open tabs.
        pub ShowTabs,
        /// Closes the tab selected in the finder's tab list.
        pub CloseSelectedTab
    ]
);

/// What the finder searches; one tab of its bottom bar each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Files,
    Symbols,
    Tabs,
}

impl Mode {
    const ALL: [Self; 3] = [Self::Files, Self::Symbols, Self::Tabs];

    const fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Symbols => "Symbols",
            Self::Tabs => "Tabs",
        }
    }

    fn action(self) -> Box<dyn Action> {
        match self {
            Self::Files => ShowFiles.boxed_clone(),
            Self::Symbols => ShowSymbols.boxed_clone(),
            Self::Tabs => ShowTabs.boxed_clone(),
        }
    }
}

impl ModalView for Finder {}

/// One modal searching files, symbols or open tabs. Each mode is its own
/// embedded picker of the same size, so switching keeps the layout and
/// carries the query over.
struct Finder {
    picker: Entity<Picker<FileFinderDelegate>>,
    symbols: Option<Entity<Picker<SymbolsDelegate>>>,
    tabs: Option<Entity<Picker<TabsDelegate>>>,
    mode: Mode,
    width: Rems,
    /// The active mode's picker.
    picker_focus_handle: FocusHandle,
}

pub fn init(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
    Finder::register(workspace_actions);
    cx.observe_new(OpenPathPrompt::register).detach();
    cx.observe_new(OpenPathPrompt::register_new_path).detach();
}

impl Finder {
    fn register(workspace_actions: &mut WorkspaceActions) {
        workspace_actions.register_action(|workspace, _: &workspace::ToggleFinder, window, cx| {
            if !workspace.mode().has_finder() {
                return;
            }
            if workspace.active_modal::<Self>(cx).is_some() {
                workspace.hide_modal(window, cx);
                return;
            }
            let seed_query = Self::seed_query(workspace, window, cx);
            Self::open(workspace, seed_query, window, cx).detach();
        });
    }

    fn open(workspace: &Workspace, seed_query: Option<String>, window: &Window, cx: &Context<Workspace>) -> Task<()> {
        let project = workspace.project().read(cx);

        let currently_opened_path = workspace.active_item(cx).and_then(|item| {
            let project_path = item.project_path(cx)?;
            let abs_path =
                project.worktree_for_id(project_path.worktree_id, cx)?.read(cx).absolutize(&project_path.path);
            Some(FoundPath::new(project_path, abs_path))
        });

        let history_items = workspace
            .recent_navigation_history(Some(MAX_RECENT_SELECTIONS), cx)
            .into_iter()
            .filter_map(|(project_path, abs_path)| {
                let path = FoundPath::new(project_path, abs_path?);
                let is_file = path.is_file(project, cx);
                Some(cx.background_spawn(async move { is_file.await.then_some(path) }))
            })
            .collect::<Vec<_>>();
        cx.spawn_in(window, async move |workspace, cx| {
            let history_items = join_all(history_items).await.into_iter().flatten();

            workspace
                .update_in(cx, |workspace, window, cx| {
                    let project = workspace.project().clone();
                    let weak_workspace = cx.entity().downgrade();
                    workspace.toggle_modal(window, cx, |window, cx| {
                        let delegate = FileFinderDelegate::new(
                            cx.entity().downgrade(),
                            weak_workspace,
                            project,
                            currently_opened_path,
                            history_items.collect(),
                            window,
                            cx,
                        );

                        Finder::new(delegate, seed_query, window, cx)
                    });
                })
                .ok();
        })
    }

    /// The query to pre-fill the finder with from the user's latest selection.
    /// The focused pane's item
    /// (e.g. a terminal in a dock) is consulted before the active center pane's
    /// item, so the selection next to the focus wins.
    fn seed_query(workspace: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Option<String> {
        let focused_item = workspace.focused_pane(window, cx).read(cx).active_item();
        let active_item = workspace.active_item(cx).filter(|active| match &focused_item {
            Some(focused) => focused.item_id() != active.item_id(),
            None => true,
        });

        focused_item.into_iter().chain(active_item).find_map(|item| {
            let query = item.to_searchable_item_handle(cx)?.query_suggestion(Some(SeedQuery::Selection), window, cx);
            sanitize_file_query(&query)
        })
    }

    fn new(
        delegate: FileFinderDelegate,
        seed_query: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let width = Rems::from_pixels(Self::modal_max_width(window), window);
        let picker = Self::new_picker(delegate, width, window, cx);
        let picker_focus_handle = picker.focus_handle(cx);
        picker.update(cx, |picker, cx| {
            picker.delegate.focus_handle = picker_focus_handle.clone();
            if let Some(seed_query) = seed_query {
                picker.set_query(&seed_query, window, cx);
                picker.select_query(window, cx);
            }
            picker.delegate.refresh_history(window, cx);
        });
        Self { picker, symbols: None, tabs: None, mode: Mode::Files, width, picker_focus_handle }
    }

    /// A mode's picker. It is embedded, so the finder draws the chrome and
    /// handles what a standalone picker would: closing when the picker is
    /// dismissed or loses focus to anything but another mode.
    fn new_picker<D: PickerDelegate>(
        delegate: D,
        width: Rems,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Picker<D>> {
        let picker =
            cx.new(|cx| Picker::uniform_list(delegate, window, cx).initial_width(width).fixed_height().embedded());
        cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| cx.emit(DismissEvent)).detach();
        cx.on_focus_out(&picker.focus_handle(cx), window, |this, _, window, cx| {
            if window.is_window_active() && !this.picker_focus_handle.is_focused(window) {
                cx.emit(DismissEvent);
            }
        })
        .detach();
        picker
    }

    fn query(&self, cx: &App) -> String {
        match self.mode {
            Mode::Files => self.picker.read(cx).query(cx),
            Mode::Symbols => self.symbols.as_ref().map_or_default(|picker| picker.read(cx).query(cx)),
            Mode::Tabs => self.tabs.as_ref().map_or_default(|picker| picker.read(cx).query(cx)),
        }
    }

    /// Switches what is searched, keeping the query. Symbols and tabs are
    /// only built once they are first shown.
    fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if mode == self.mode {
            return;
        }
        let query = self.query(cx);
        let width = self.width;
        self.picker_focus_handle = match mode {
            Mode::Files => activate_picker(&self.picker, &query, window, cx),
            Mode::Symbols => {
                let picker = if let Some(picker) = &self.symbols {
                    picker.clone()
                } else {
                    let delegate = self.picker.read_with(cx, |picker, _| {
                        SymbolsDelegate::new(picker.delegate.workspace.clone(), picker.delegate.project.clone())
                    });
                    self.symbols.insert(Self::new_picker(delegate, width, window, cx)).clone()
                };
                activate_picker(&picker, &query, window, cx)
            }
            Mode::Tabs => {
                let picker = if let Some(picker) = &self.tabs {
                    picker.clone()
                } else {
                    let delegate = self.picker.read_with(cx, |picker, _| {
                        TabsDelegate::new(picker.delegate.workspace.clone(), picker.delegate.project.clone())
                    });
                    let picker = Self::new_picker(delegate, width, window, cx);
                    picker.update(cx, |picker, cx| picker.delegate.subscribe_to_updates(window, cx));
                    self.tabs.insert(picker).clone()
                };
                activate_picker(&picker, &query, window, cx)
            }
        };
        self.mode = mode;
        cx.notify();
    }

    fn handle_close_selected_tab(&mut self, _: &CloseSelectedTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == Mode::Tabs
            && let Some(tabs) = &self.tabs
        {
            tabs.update(cx, |picker, cx| picker.delegate.close_selected(window, cx));
        }
    }

    fn render_mode_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .px_2()
            .py_1()
            .gap_1()
            .border_t_1()
            .border_color(theme::theme().colors().border_variant)
            .children(Mode::ALL.map(|mode| {
                let active = mode == self.mode;
                Button::new(mode.label(), mode.label())
                    .label_size(LabelSize::Small)
                    .color(if active { Color::Default } else { Color::Muted })
                    .toggle_state(active)
                    .key_binding(KeyBinding::for_action_in(mode.action().as_ref(), &self.picker_focus_handle, cx))
                    .on_click(cx.listener(move |this, _, window, cx| this.set_mode(mode, window, cx)))
            }))
    }

    fn handle_toggle_ignored(&mut self, _: &ToggleIncludeIgnored, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != Mode::Files {
            return;
        }
        self.picker.update(cx, |picker, cx| {
            picker.delegate.include_ignored = match picker.delegate.include_ignored {
                Some(true) => None,
                Some(false) | None => Some(true),
            };
            picker.delegate.include_ignored_refresh = picker.delegate.update_matches(picker.query(cx), window, cx);
        });
    }

    fn open_without_dismiss(&mut self, _: &OpenWithoutDismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != Mode::Files {
            return;
        }
        self.picker.update(cx, |picker, cx| {
            picker.delegate.confirm_without_dismiss(window, cx);
        });
    }

    fn modal_max_width(window: &Window) -> Pixels {
        let small_width = picker::DEFAULT_MODAL_WIDTH.to_pixels(window.rem_size());
        (window.viewport_size().width - px(768.)).max(small_width)
    }
}

/// Focuses a mode's picker and gives it the query of the mode being left.
fn activate_picker<D: PickerDelegate>(
    picker: &Entity<Picker<D>>,
    query: &str,
    window: &mut Window,
    cx: &mut App,
) -> FocusHandle {
    picker.update(cx, |picker, cx| {
        if picker.query(cx) != query {
            picker.set_query(query, window, cx);
        }
        picker.focus(window, cx);
        picker.focus_handle(cx)
    })
}

const MAX_SEED_QUERY_LENGTH: usize = 100;

/// Flattens a selection into a single-line file query, capped to a sane length,
/// since the selection seeds a file-name lookup.
fn sanitize_file_query(selection: &str) -> Option<String> {
    let query = selection.split_whitespace().collect::<Vec<_>>().join(" ");
    (!query.is_empty()).then(|| query.chars().take(MAX_SEED_QUERY_LENGTH).collect())
}

impl EventEmitter<DismissEvent> for Finder {}

impl Focusable for Finder {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.picker_focus_handle.clone()
    }
}

static FINDER_ACTIONS: std::sync::LazyLock<gpui::ActionTable<Finder>> = std::sync::LazyLock::new(|| {
    let mut t = gpui::ActionTable::<Finder>::default();
    t.add(Finder::handle_toggle_ignored);
    t.add(Finder::open_without_dismiss);
    t.add(Finder::handle_close_selected_tab);
    t.add(|this, _: &ShowFiles, window, cx| this.set_mode(Mode::Files, window, cx));
    t.add(|this, _: &ShowSymbols, window, cx| this.set_mode(Mode::Symbols, window, cx));
    t.add(|this, _: &ShowTabs, window, cx| this.set_mode(Mode::Tabs, window, cx));
    t
});

impl Render for Finder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key_context = self.picker.read(cx).delegate.key_context(window, cx);

        v_flex()
            .key_context(key_context)
            .elevation_3()
            .action_table(&cx.entity(), &FINDER_ACTIONS)
            .map(|this| match self.mode {
                Mode::Files => this.child(self.picker.clone()),
                Mode::Symbols => this.children(self.symbols.clone()),
                Mode::Tabs => this.children(self.tabs.clone()),
            })
            .child(self.render_mode_bar(cx))
    }
}

struct FileFinderDelegate {
    finder: WeakEntity<Finder>,
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,

    search_count: usize,
    latest_search_id: usize,
    latest_search_did_cancel: bool,
    latest_search_query: Option<FileSearchQuery>,
    currently_opened_path: Option<FoundPath>,
    matches: Matches,
    selected_matches: Vec<SelectedMatch>,
    selected_index: usize,
    cancel_flag: Arc<AtomicBool>,
    search_in_flight: Arc<AtomicBool>,
    history_items: Vec<FoundPath>,
    history_refresh: Task<()>,
    first_update: bool,
    focus_handle: FocusHandle,
    include_ignored: Option<bool>,
    include_ignored_refresh: Task<()>,
    debounce_next_refresh: bool,
}

/// Use a custom ordering for file finder: the regular one
/// defines max element with the highest score and the latest alphanumerical path (in case of a tie on other params), e.g:
/// `[{score: 0.5, path = "c/d" }, { score: 0.5, path = "/a/b" }]`.
///
/// In the file finder, we would prefer to have the max element with the highest score and the earliest alphanumerical path, e.g:
/// `[{ score: 0.5, path = "/a/b" }, {score: 0.5, path = "c/d" }]`
/// as the files are shown in the project panel lists.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ProjectPanelOrdMatch(PathMatch);

impl Ord for ProjectPanelOrdMatch {
    fn cmp(&self, other: &Self) -> cmp::Ordering {
        self.0
            .score
            .partial_cmp(&other.0.score)
            .unwrap_or(cmp::Ordering::Equal)
            .then_with(|| self.0.worktree_id.cmp(&other.0.worktree_id))
            .then_with(|| other.0.distance_to_relative_ancestor.cmp(&self.0.distance_to_relative_ancestor))
            .then_with(|| self.0.path.cmp(&other.0.path).reverse())
    }
}

impl PartialOrd for ProjectPanelOrdMatch {
    fn partial_cmp(&self, other: &Self) -> Option<cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Default)]
struct Matches {
    matches: Vec<Match>,
}

#[derive(Debug, Clone)]
enum Match {
    History {
        path: FoundPath,
        panel_match: Option<ProjectPanelOrdMatch>,
    },
    Search(ProjectPanelOrdMatch),
    /// An existing file outside the project's visible worktrees, found by its absolute path.
    Absolute(PathBuf),
    CreateNew(ProjectPath),
}

impl Match {
    const fn relative_path(&self) -> Option<&Arc<RelPath>> {
        match self {
            Match::History { path, .. } => Some(&path.project.path),
            Match::Search(panel_match) => Some(&panel_match.0.path),
            Match::Absolute(_) | Match::CreateNew(_) => None,
        }
    }

    fn abs_path(&self, project: &Entity<Project>, cx: &App) -> Option<PathBuf> {
        match self {
            Match::History { path, .. } => Some(path.absolute.clone()),
            Match::Absolute(path) => Some(path.clone()),
            Match::Search(ProjectPanelOrdMatch(path_match)) => Some(
                project
                    .read(cx)
                    .worktree_for_id(WorktreeId::from_usize(path_match.worktree_id), cx)?
                    .read(cx)
                    .absolutize(&path_match.path),
            ),
            Match::CreateNew(_) => None,
        }
    }

    const fn panel_match(&self) -> Option<&ProjectPanelOrdMatch> {
        match self {
            Match::History { panel_match, .. } => panel_match.as_ref(),
            Match::Search(panel_match) => Some(panel_match),
            Match::Absolute(_) | Match::CreateNew(_) => None,
        }
    }
}

/// Wrapper with Eq comparing the worktree-qualified path of file matches.
#[derive(Clone)]
struct SelectedMatch(Match);

impl SelectedMatch {
    fn new(m: Match) -> Option<Self> {
        match m {
            Match::History { .. } | Match::Search(_) | Match::Absolute(_) => Some(Self(m)),
            Match::CreateNew(_) => None,
        }
    }
}

impl PartialEq for SelectedMatch {
    fn eq(&self, other: &Self) -> bool {
        *self == other.0
    }
}

impl Eq for SelectedMatch {}

impl PartialEq<Match> for SelectedMatch {
    fn eq(&self, other: &Match) -> bool {
        match (&self.0, other) {
            (Match::Absolute(a), Match::Absolute(b)) => a == b,
            (Match::History { path: a, .. }, Match::History { path: b, .. }) => a.project == b.project,
            (Match::Search(a), Match::Search(b)) => a.0.worktree_id == b.0.worktree_id && a.0.path == b.0.path,
            (Match::History { path: h, .. }, Match::Search(s)) | (Match::Search(s), Match::History { path: h, .. }) => {
                h.project.worktree_id.to_usize() == s.0.worktree_id && h.project.path == s.0.path
            }
            _ => false,
        }
    }
}

impl Matches {
    const fn len(&self) -> usize {
        self.matches.len()
    }

    fn get(&self, index: usize) -> Option<&Match> {
        self.matches.get(index)
    }

    fn position(&self, entry: &Match, currently_opened: Option<&FoundPath>) -> Result<usize, usize> {
        if let Match::History { path, panel_match: None } = entry {
            // Slow case: linear search by path. Should not happen actually,
            // since we call `position` only if matches set changed, but the query has not changed.
            // And History entries do not have panel_match if query is empty, so there's no
            // reason for the matches set to change.
            self.matches
                .iter()
                .position(|m| match m.relative_path() {
                    Some(p) => path.project.path == *p,
                    None => false,
                })
                .ok_or(0)
        } else {
            self.matches.binary_search_by(|m| {
                // `reverse()` since if cmp_matches(a, b) == Ordering::Greater, then a is better than b.
                // And we want the better entries go first.
                Self::cmp_matches(currently_opened, m, entry).reverse()
            })
        }
    }

    fn push_new_matches<'a>(
        &'a mut self,
        worktree_store: Entity<WorktreeStore>,
        cx: &'a App,
        history_items: impl IntoIterator<Item = &'a FoundPath> + Clone,
        currently_opened: Option<&'a FoundPath>,
        query: Option<&FileSearchQuery>,
        new_search_matches: impl Iterator<Item = ProjectPanelOrdMatch>,
        extend_old_matches: bool,
    ) {
        let Some(query) = query else {
            // assuming that if there's no query, then there's no search matches.
            self.matches.clear();
            let path_to_entry = |found_path: &FoundPath| Match::History { path: found_path.clone(), panel_match: None };

            self.matches.extend(history_items.into_iter().map(path_to_entry));
            return;
        };

        let worktree_name_by_id = worktree_names_for_history_matching(&worktree_store, cx);
        let new_history_matches = matching_history_items(history_items, currently_opened, worktree_name_by_id, query);
        let new_search_matches: Vec<Match> = new_search_matches
            .filter(|path_match| {
                !new_history_matches.contains_key(&ProjectPath {
                    path: Arc::clone(&path_match.0.path),
                    worktree_id: WorktreeId::from_usize(path_match.0.worktree_id),
                })
            })
            .map(Match::Search)
            .collect();

        if extend_old_matches {
            // since we take history matches instead of new search matches
            // and history matches has not changed(since the query has not changed and we do not extend old matches otherwise),
            // old matches can't contain paths present in history_matches as well.
            self.matches.retain(|m| matches!(m, Match::Search(_)));
        } else {
            self.matches.clear();
        }

        // At this point we have an unsorted set of new history matches, an unsorted set of new search matches
        // and a sorted set of old search matches.
        // It is possible that the new search matches' paths contain some of the old search matches' paths.
        // History matches' paths are unique, since store in an FxHashMap by path.
        // We build a sorted Vec<Match>, eliminating duplicate search matches.
        // Search matches with the same paths should have equal `ProjectPanelOrdMatch`, so we should
        // not have any duplicates after building the final list.
        for new_match in new_history_matches.into_values().chain(new_search_matches) {
            match self.position(&new_match, currently_opened) {
                Ok(_duplicate) => {}
                Err(i) => {
                    self.matches.insert(i, new_match);
                    if self.matches.len() == 100 {
                        break;
                    }
                }
            }
        }
    }

    /// If a < b, then a is a worse match, aligning with the `ProjectPanelOrdMatch` ordering.
    fn cmp_matches(currently_opened: Option<&FoundPath>, a: &Match, b: &Match) -> cmp::Ordering {
        // An absolute path the query names exactly is the best match.
        match (a, b) {
            (Match::Absolute(a), Match::Absolute(b)) => return a.cmp(b),
            (Match::Absolute(_), _) => return cmp::Ordering::Greater,
            (_, Match::Absolute(_)) => return cmp::Ordering::Less,
            _ => {}
        }

        // Handle CreateNew variant - always put it at the end
        match (a, b) {
            (Match::CreateNew(_), _) => return cmp::Ordering::Less,
            (_, Match::CreateNew(_)) => return cmp::Ordering::Greater,
            _ => {}
        }

        match (&a, &b) {
            // bubble currently opened files to the top
            (Match::History { path, .. }, _) if Some(path) == currently_opened => {
                return cmp::Ordering::Greater;
            }
            (_, Match::History { path, .. }) if Some(path) == currently_opened => {
                return cmp::Ordering::Less;
            }

            _ => {}
        }

        // For file-vs-file matches, use the existing detailed comparison.
        if let (Some(a_panel), Some(b_panel)) = (a.panel_match(), b.panel_match()) {
            return a_panel.cmp(b_panel);
        }

        let a_score = Self::match_score(a);
        let b_score = Self::match_score(b);
        // When at least one side is a channel, compare by raw score.
        a_score.partial_cmp(&b_score).unwrap_or(cmp::Ordering::Equal)
    }

    fn match_score(m: &Match) -> f64 {
        match m {
            Match::History { panel_match, .. } => panel_match.as_ref().map_or(0.0, |pm| pm.0.score),
            Match::Search(pm) => pm.0.score,
            Match::Absolute(_) => 1.0,
            Match::CreateNew(_) => 0.0,
        }
    }
}

fn matching_history_items<'a>(
    history_items: impl IntoIterator<Item = &'a FoundPath>,
    currently_opened: Option<&'a FoundPath>,
    worktree_name_by_id: Option<FxHashMap<WorktreeId, Arc<RelPath>>>,
    query: &FileSearchQuery,
) -> FxHashMap<ProjectPath, Match> {
    let mut candidates_paths = FxHashMap::default();

    let history_items_by_worktrees = history_items
        .into_iter()
        .chain(currently_opened)
        .map(|found_path| {
            // Only match history items names, otherwise their paths may match too many queries,
            // producing false positives. E.g. `foo` would match both `something/foo/bar.rs` and
            // `something/foo/foo.rs` and if the former is a history item, it would be shown first
            // always, despite the latter being a better match.
            let candidate = PathMatchCandidate::new(
                &found_path.project.path,
                false,
                worktree_name_by_id.as_ref().and_then(|m| m.get(&found_path.project.worktree_id)).map(AsRef::as_ref),
            );
            candidates_paths.insert(&found_path.project, found_path);
            (found_path.project.worktree_id, candidate)
        })
        .fold(FxHashMap::default(), |mut candidates, (worktree_id, new_candidate)| {
            candidates.entry(worktree_id).or_insert_with(Vec::new).push(new_candidate);
            candidates
        });
    let mut matching_history_paths = FxHashMap::default();
    for (worktree, candidates) in history_items_by_worktrees {
        let max_results = candidates.len() + 1;
        let worktree_root_name = worktree_name_by_id.as_ref().and_then(|w| w.get(&worktree).cloned());

        matching_history_paths.extend(
            fuzzy::match_fixed_path_set(
                candidates,
                worktree.to_usize(),
                worktree_root_name,
                query.path_query(),
                fuzzy::Case::Ignore,
                max_results,
            )
            .into_iter()
            // filter matches where at least one matched position is in filename portion, to prevent directory matches, nucleo scores them higher as history items are matched against their full path
            .filter(|path_match| {
                if let Some(filename) = path_match.path.file_name() {
                    let filename_start = path_match.path.as_unix_str().len() - filename.len();
                    path_match.positions.iter().any(|&pos| pos >= filename_start)
                } else {
                    true
                }
            })
            .filter_map(|path_match| {
                let worktree_id = WorktreeId::from_usize(path_match.worktree_id);
                let project_path = ProjectPath { worktree_id, path: Arc::clone(&path_match.path) };
                // For single-file worktrees, fuzzy moves the worktree root name
                // into path_match.path (root_is_file handling), so the stored key of ""
                // won't match. Fall back to an empty-path lookup for those entries.
                let (_, found_path) = candidates_paths.remove_entry(&project_path).or_else(|| {
                    candidates_paths.remove_entry(&ProjectPath { worktree_id, path: RelPath::empty_arc() })
                })?;
                // Key with path_match.path so the deduplication check in push_new_matches
                // (which also uses path_match.path) correctly suppresses the search duplicate.
                Some((
                    project_path,
                    Match::History { path: found_path.clone(), panel_match: Some(ProjectPanelOrdMatch(path_match)) },
                ))
            }),
        );
    }
    matching_history_paths
}

fn worktree_names_for_history_matching(
    worktree_store: &Entity<WorktreeStore>,
    cx: &App,
) -> Option<FxHashMap<WorktreeId, Arc<RelPath>>> {
    let names = worktree_store
        .read(cx)
        .worktrees()
        .map(|worktree| {
            let worktree = worktree.read(cx);
            (worktree.id(), worktree.root_name().into())
        })
        .collect::<FxHashMap<_, _>>();

    if names.is_empty() { None } else { Some(names) }
}

/// The file name and the parent directory (with a trailing `/`) an absolute path is listed with.
fn labels_for_absolute_path(path: &Path) -> (String, String) {
    (
        path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
        path.parent().map_or_else(String::new, |parent| parent.to_string_lossy().into_owned() + "/"),
    )
}

fn project_path_for_search_match(project: &Entity<Project>, path_match: &PathMatch, cx: &App) -> ProjectPath {
    let worktree_id = WorktreeId::from_usize(path_match.worktree_id);
    let path =
        if project.read(cx).worktree_for_id(worktree_id, cx).is_some_and(|worktree| worktree.read(cx).is_single_file())
        {
            RelPath::empty_arc()
        } else {
            Arc::clone(&path_match.path)
        };

    ProjectPath { worktree_id, path }
}

/// When the query carries a row (e.g. `foo.rs:42`), the user is asking to navigate inside a specific
/// file, so the active match is never skipped.
fn selected_index_skipping_active(
    first_match: Option<&ProjectPath>,
    opened: Option<&ProjectPath>,
    match_count: usize,
    query_has_position: bool,
) -> usize {
    usize::from(!query_has_position && match_count > 1 && first_match.is_some() && first_match == opened)
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct FoundPath {
    project: ProjectPath,
    absolute: PathBuf,
}

impl FoundPath {
    const fn new(project: ProjectPath, absolute: PathBuf) -> Self {
        Self { project, absolute }
    }

    /// Whether the path still names a file; worktree entries answer immediately, other paths are checked on disk.
    fn is_file(&self, project: &Project, cx: &App) -> Task<bool> {
        if let Some(entry) = project.entry_for_path(&self.project, cx) {
            return Task::ready(entry.is_file());
        }
        let fs = Arc::clone(project.fs());
        let path = self.absolute.clone();
        cx.background_spawn(async move { fs.is_file(&path).await })
    }
}

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(100);
const WORKTREE_UPDATE_REFRESH_DEBOUNCE: Duration = Duration::from_millis(200);

pub enum Event {
    Selected(ProjectPath),
    Dismissed,
}

#[derive(Debug, Clone)]
struct FileSearchQuery {
    raw_query: String,
    file_query_end: Option<usize>,
    path_position: PathWithPosition,
    line_range: Option<RangeInclusive<u32>>,
}

impl FileSearchQuery {
    fn path_query(&self) -> &str {
        match self.file_query_end {
            Some(file_path_end) => &self.raw_query[..file_path_end],
            None => &self.raw_query,
        }
    }

    fn selection_range(&self, buffer_snapshot: &BufferSnapshot) -> Option<Range<Point>> {
        if let Some(line_range) = self.line_range.clone() {
            return Some(buffer_range_for_line_range(buffer_snapshot, line_range));
        }

        let row = self.path_position.row.map(|row| row.saturating_sub(1))?;
        let col = self.path_position.column.unwrap_or(0).saturating_sub(1);
        let point = buffer_snapshot.point_from_external_input(row, col);
        Some(point..point)
    }
}

fn parse_file_search_query(raw_query: &str) -> FileSearchQuery {
    let raw_query = raw_query.trim().trim_end_matches(':').to_owned();

    if let Some((path_query, start_line, end_line)) = parse_line_range_query(&raw_query) {
        let path_query = path_query.to_owned();
        return FileSearchQuery {
            raw_query,
            file_query_end: Some(path_query.len()),
            path_position: PathWithPosition { path: PathBuf::from(&path_query), row: Some(start_line), column: None },
            line_range: end_line.map(|end| start_line..=end),
        };
    }

    let path_position = PathWithPosition::parse_str(&raw_query);
    let path_str = path_position.path.to_str();
    let path_trimmed = path_str.unwrap_or(&raw_query).trim_end_matches(':');
    let file_query_end = if path_trimmed == raw_query { None } else { path_str.map(str::len) };

    FileSearchQuery { raw_query, file_query_end, path_position, line_range: None }
}

fn parse_line_range_query(raw_query: &str) -> Option<(&str, u32, Option<u32>)> {
    let (path_query, line_range) = raw_query.rsplit_once(':')?;
    if path_query.is_empty() {
        return None;
    }

    let (start_line, end_line) = line_range.split_once('-')?;
    let start_line = start_line.parse::<u32>().ok()?;
    if start_line == 0 {
        return None;
    }

    let end_line = end_line.parse::<u32>().ok().filter(|&end| end != 0 && end >= start_line);

    Some((path_query, start_line, end_line))
}

fn buffer_range_for_line_range(buffer_snapshot: &BufferSnapshot, line_range: RangeInclusive<u32>) -> Range<Point> {
    let max_point = buffer_snapshot.max_point();
    let start_line = line_range.start().saturating_sub(1);
    let start_point = if start_line > max_point.row { max_point } else { Point::new(start_line, 0) };
    let end_line = *line_range.end();
    let end_point = if end_line > max_point.row { max_point } else { Point::new(end_line, 0) };

    start_point..end_point
}

impl FileFinderDelegate {
    fn new(
        finder: WeakEntity<Finder>,
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        currently_opened_path: Option<FoundPath>,
        history_items: Vec<FoundPath>,
        window: &Window,
        cx: &mut Context<Finder>,
    ) -> Self {
        Self::subscribe_to_updates(&project, window, cx);
        Self {
            finder,
            workspace,
            project,

            search_count: 0,
            latest_search_id: 0,
            latest_search_did_cancel: false,
            latest_search_query: None,
            currently_opened_path,
            matches: Matches::default(),
            selected_matches: Vec::new(),
            selected_index: 0,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            search_in_flight: Arc::new(AtomicBool::new(false)),
            history_items,
            history_refresh: Task::ready(()),
            first_update: true,
            focus_handle: cx.focus_handle(),
            include_ignored: None,
            include_ignored_refresh: Task::ready(()),
            debounce_next_refresh: false,
        }
    }

    fn subscribe_to_updates(project: &Entity<Project>, window: &Window, cx: &mut Context<Finder>) {
        cx.subscribe_in(project, window, |finder, _, event, window, cx| match event {
            project::Event::WorktreeUpdatedEntries(_, _) => finder.picker.update(cx, |picker, cx| {
                picker.delegate.refresh_history(window, cx);
                picker.delegate.debounce_next_refresh = true;
                picker.refresh(window, cx);
            }),
            project::Event::WorktreeAdded(_) | project::Event::WorktreeRemoved(_) => {
                finder.picker.update(cx, |picker, cx| picker.refresh(window, cx));
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        })
        .detach();
    }

    /// Drops history entries (and matches derived from them) whose file was deleted.
    fn refresh_history(&mut self, window: &Window, cx: &Context<Picker<Self>>) {
        let project = self.project.read(cx);
        let paths = self
            .history_items
            .iter()
            .chain(self.currently_opened_path.iter())
            .cloned()
            .chain(self.selected_matches.iter().filter_map(|entry| match &entry.0 {
                Match::History { path, .. } => Some(path.clone()),
                Match::Search(path_match) => {
                    let path = project_path_for_search_match(&self.project, &path_match.0, cx);
                    let absolute = project.absolute_path(&path, cx)?;
                    Some(FoundPath::new(path, absolute))
                }
                Match::Absolute(_) | Match::CreateNew(_) => None,
            }))
            .filter(|path| project.entry_for_path(&path.project, cx).is_none_or(|entry| !entry.is_file()))
            .map(|path| (path.project.clone(), path))
            .collect::<FxHashMap<_, _>>();
        if paths.is_empty() {
            self.history_refresh = Task::ready(());
            return;
        }
        let checks = paths
            .into_values()
            .map(|path| {
                let is_file = path.is_file(project, cx);
                async move { (!is_file.await).then_some(path.project) }
            })
            .collect::<Vec<_>>();
        self.history_refresh = cx.spawn_in(window, async move |picker, cx| {
            let removed_paths = join_all(checks).await.into_iter().flatten().collect::<FxHashSet<_>>();
            if removed_paths.is_empty() {
                return;
            }
            picker
                .update_in(cx, |picker, window, cx| {
                    picker.delegate.remove_invalid_paths(&removed_paths, cx);
                    picker.delegate.debounce_next_refresh = true;
                    picker.refresh(window, cx);
                })
                .ok();
        });
    }

    fn remove_invalid_paths(&mut self, removed_paths: &FxHashSet<ProjectPath>, cx: &App) {
        let retain_path = |path: &ProjectPath| !removed_paths.contains(path);
        self.history_items.retain(|path| retain_path(&path.project));
        if self.currently_opened_path.as_ref().is_some_and(|path| !retain_path(&path.project)) {
            self.currently_opened_path = None;
        }

        let project = &self.project;
        let retain_match = |entry: &Match| match entry {
            Match::History { path, .. } => retain_path(&path.project),
            Match::Search(path_match) => retain_path(&project_path_for_search_match(project, &path_match.0, cx)),
            Match::Absolute(_) | Match::CreateNew(_) => true,
        };
        self.selected_matches.retain(|entry| retain_match(&entry.0));

        let mut index = 0;
        let mut selected_index = self.selected_index;
        self.matches.matches.retain(|entry| {
            let retain = retain_match(entry);
            if !retain && index < self.selected_index {
                selected_index -= 1;
            }
            index += 1;
            retain
        });
        self.selected_index = selected_index.min(self.matches.len().saturating_sub(1));
    }

    fn prepend_selected_matches(&mut self, cx: &App) {
        if self.selected_matches.is_empty() {
            return;
        }
        self.matches.matches.retain(|entry| {
            !self.selected_matches.iter().any(|selected| {
                selected == entry
                    || match (&selected.0, entry) {
                        // The same file can also be listed from history.
                        (Match::Absolute(path), other) | (other, Match::Absolute(path)) => {
                            other.abs_path(&self.project, cx).as_ref() == Some(path)
                        }
                        _ => false,
                    }
            })
        });
        let mut new: Vec<Match> = self.selected_matches.iter().map(|selected| selected.0.clone()).collect();
        new.append(&mut self.matches.matches);
        self.matches.matches = new;
    }

    fn spawn_search(&mut self, query: FileSearchQuery, window: &Window, cx: &Context<Picker<Self>>) -> Task<()> {
        let relative_to = self.currently_opened_path.as_ref().map(|found_path| Arc::clone(&found_path.project.path));
        let worktree_store = self.project.read(cx).worktree_store();
        let candidate_sets = worktree_store
            .read(cx)
            .visible_worktrees_and_single_files(cx)
            .map(|worktree| {
                let worktree = worktree.read(cx);
                PathMatchCandidateSet {
                    snapshot: worktree.snapshot(),
                    include_ignored: self
                        .include_ignored
                        .unwrap_or_else(|| worktree.root_entry().is_some_and(|entry| entry.is_ignored)),
                    include_root_name: true,
                    candidates: project::Candidates::Files,
                }
            })
            .collect::<Vec<_>>();

        let search_id = post_inc(&mut self.search_count);
        self.cancel_flag.store(true, atomic::Ordering::Release);
        self.cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_flag = Arc::clone(&self.cancel_flag);
        cx.spawn_in(window, async move |picker, cx| {
            let matches = fuzzy::match_path_sets(
                candidate_sets.as_slice(),
                query.path_query(),
                &relative_to,
                fuzzy::Case::Ignore,
                100,
                &cancel_flag,
                cx.background_executor().clone(),
            )
            .await
            .into_iter()
            .map(ProjectPanelOrdMatch);
            let did_cancel = cancel_flag.load(atomic::Ordering::Acquire);
            picker
                .update(cx, |picker, cx| picker.delegate.set_search_matches(search_id, did_cancel, query, matches, cx))
                .log_err();
        })
    }

    fn set_search_matches(
        &mut self,
        search_id: usize,
        did_cancel: bool,
        query: FileSearchQuery,
        matches: impl IntoIterator<Item = ProjectPanelOrdMatch>,
        cx: &mut Context<Picker<Self>>,
    ) {
        if search_id >= self.latest_search_id {
            self.latest_search_id = search_id;
            let path_query_changed =
                Some(query.path_query()) != self.latest_search_query.as_ref().map(FileSearchQuery::path_query);
            let extend_old_matches = self.latest_search_did_cancel && !path_query_changed;

            // The line/column suffix doesn't affect which files match, but it
            // does change the user's intent ("go inside this file" vs. "pick a
            // file"). Drop the preserved selection when it appears or changes
            // so the new intent can be honored by `calculate_selected_index`.
            let position_changed =
                self.latest_search_query.as_ref().and_then(|q| q.path_position.row) != query.path_position.row;
            let selected_match = if path_query_changed || position_changed {
                None
            } else {
                self.matches.get(self.selected_index).cloned()
            };
            self.matches.push_new_matches(
                self.project.read(cx).worktree_store(),
                cx,
                &self.history_items,
                self.currently_opened_path.as_ref(),
                Some(&query),
                matches.into_iter(),
                extend_old_matches,
            );

            // Add channel matches

            let query_path = query.path_query();
            if let Ok(mut query_path) = RelPath::new(Path::new(query_path)) {
                let available_worktree = self
                    .project
                    .read(cx)
                    .visible_worktrees(cx)
                    .filter(|worktree| !worktree.read(cx).is_single_file())
                    .collect::<Vec<_>>();
                let worktree_count = available_worktree.len();
                let mut expect_worktree = available_worktree.first().cloned();
                for worktree in &available_worktree {
                    let worktree_root = worktree.read(cx).root_name();
                    if worktree_count > 1
                        && let Ok(suffix) = query_path.strip_prefix(worktree_root)
                    {
                        query_path = Cow::Owned(suffix.to_owned());
                        expect_worktree = Some(worktree.clone());
                        break;
                    }
                }

                if let Some(FoundPath { ref project, .. }) = self.currently_opened_path {
                    let worktree_id = project.worktree_id;
                    let focused_file_in_available_worktree =
                        available_worktree.iter().any(|wt| wt.read(cx).id() == worktree_id);

                    if focused_file_in_available_worktree {
                        expect_worktree = self.project.read(cx).worktree_for_id(worktree_id, cx);
                    }
                }

                if let Some(worktree) = expect_worktree {
                    let worktree = worktree.read(cx);
                    if worktree.entry_for_path(&query_path).is_none() && !query.path_query().ends_with('/') {
                        self.matches.matches.push(Match::CreateNew(ProjectPath {
                            worktree_id: worktree.id(),
                            path: query_path.into_arc(),
                        }));
                    }
                }
            }

            self.prepend_selected_matches(cx);

            self.selected_index = if self.selected_matches.is_empty() {
                let query_has_position = query.path_position.row.is_some();
                selected_match.map_or_else(
                    || self.calculate_selected_index(query_has_position, cx),
                    |m| self.matches.position(&m, self.currently_opened_path.as_ref()).unwrap_or(0),
                )
            } else {
                0
            };

            self.latest_search_query = Some(query);
            self.latest_search_did_cancel = did_cancel;

            cx.notify();
        }
    }

    fn labels_for_match(&self, path_match: &Match, window: &Window, cx: &App) -> (HighlightedLabel, HighlightedLabel) {
        let (file_name, file_name_positions, mut full_path, mut full_path_positions) = match &path_match {
            Match::History { path: entry_path, panel_match } => {
                let worktree_id = entry_path.project.worktree_id;
                let worktree = self
                    .project
                    .read(cx)
                    .worktree_for_id(worktree_id, cx)
                    .filter(|worktree| worktree.read(cx).is_visible());

                if let Some(panel_match) = panel_match {
                    self.labels_for_path_match(&panel_match.0)
                } else if let Some(worktree) = worktree {
                    let full_path: Arc<RelPath> = worktree.read(cx).root_name().join(&entry_path.project.path).into();
                    let mut components = full_path.components();
                    let filename = components.next_back().unwrap_or("");
                    let prefix = components.rest();
                    (filename.to_owned(), Vec::new(), prefix.display().to_owned() + "/", Vec::new())
                } else {
                    let (file_name, parent) = labels_for_absolute_path(&entry_path.absolute);
                    (file_name, Vec::new(), parent, Vec::new())
                }
            }
            Match::Search(path_match) => self.labels_for_path_match(&path_match.0),
            Match::Absolute(path) => {
                let (file_name, parent) = labels_for_absolute_path(path);
                (file_name, Vec::new(), parent, Vec::new())
            }
            Match::CreateNew(project_path) => {
                (format!("Create File: {}", project_path.path.display()), vec![], String::new(), vec![])
            }
        };

        if file_name_positions.is_empty() {
            let user_home_path = paths::home_dir().to_string_lossy();
            if !user_home_path.is_empty() && full_path.starts_with(&*user_home_path) {
                full_path.replace_range(0..user_home_path.len(), "~");
                full_path_positions.retain_mut(|pos| {
                    if *pos >= user_home_path.len() {
                        *pos -= user_home_path.len();
                        *pos += 1;
                        true
                    } else {
                        false
                    }
                });
            }
        }

        if full_path.is_ascii() {
            let max_width = Finder::modal_max_width(window);
            let (normal_em, small_em) = {
                let style = window.text_style();
                let font_id = window.text_system().resolve_font(&style.font());
                let font_size = TextSize::Default.rems(cx).to_pixels(window.rem_size());
                let normal = cx.text_system().em_width(font_id, font_size);
                let font_size = TextSize::Small.rems(cx).to_pixels(window.rem_size());
                let small = cx.text_system().em_width(font_id, font_size);
                (normal, small)
            };
            let budget = full_path_budget(&file_name, normal_em, small_em, max_width);
            // If the computed budget is zero, we certainly won't be able to achieve it,
            // so no point trying to elide the path.
            if budget > 0 && full_path.len() > budget {
                let components = PathComponentSlice::new(&full_path);
                if let Some(elided_range) = components.elision_range(budget - 1, &full_path_positions) {
                    let elided_len = elided_range.end - elided_range.start;
                    let placeholder = "…";
                    full_path_positions.retain_mut(|mat| {
                        if *mat >= elided_range.end {
                            *mat -= elided_len;
                            *mat += placeholder.len();
                        } else if *mat >= elided_range.start {
                            return false;
                        }
                        true
                    });
                    full_path.replace_range(elided_range, placeholder);
                }
            }
        }

        (
            HighlightedLabel::new(file_name, file_name_positions).single_line(),
            HighlightedLabel::new(full_path, full_path_positions)
                .single_line()
                .size(LabelSize::Small)
                .color(Color::Muted),
        )
    }

    fn labels_for_path_match(&self, path_match: &PathMatch) -> (String, Vec<usize>, String, Vec<usize>) {
        let full_path = path_match.path_prefix.join(&path_match.path);
        let mut path_positions = path_match.positions.clone();

        let file_name = full_path.file_name().unwrap_or("");
        let file_name_start = full_path.as_unix_str().len() - file_name.len();
        let file_name_positions = path_positions
            .iter()
            .filter(|&pos| pos >= &file_name_start)
            .map(|pos| pos - file_name_start)
            .collect::<Vec<_>>();

        let full_path = full_path.display().trim_end_matches(&file_name).to_owned();
        path_positions.retain(|idx| *idx < full_path.len());

        (file_name.to_owned(), file_name_positions, full_path, path_positions)
    }

    /// Looks the query up as the absolute path of an existing file. One inside a visible
    /// worktree is listed as that worktree's file; any other is listed by its absolute path.
    ///
    /// Returns `true` if the absolute path exists, otherwise returns `false`.
    fn lookup_absolute_path(
        &mut self,
        query: FileSearchQuery,
        window: &Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Task<bool> {
        let project = self.project.clone();
        let search_id = post_inc(&mut self.search_count);
        let resolve_path = project.update(cx, |project, cx| project.resolve_abs_file_path(query.path_query(), cx));
        cx.spawn_in(window, async move |picker, cx| {
            let Some(absolute_path) = resolve_path.await.and_then(project::ResolvedPath::into_abs_path) else {
                return false;
            };
            let absolute_path = PathBuf::from(absolute_path);
            picker
                .update(cx, |picker, cx| {
                    let delegate = &mut picker.delegate;
                    if search_id < delegate.latest_search_id {
                        return;
                    }
                    let path_match = project
                        .read(cx)
                        .find_worktree(&absolute_path, cx)
                        .filter(|(worktree, _)| worktree.read(cx).is_visible())
                        .map(|(worktree, relative_path)| {
                            let worktree = worktree.read(cx);
                            ProjectPanelOrdMatch(PathMatch {
                                score: 1.0,
                                positions: Vec::new(),
                                worktree_id: worktree.id().to_usize(),
                                path: if worktree.is_single_file() {
                                    Arc::from(worktree.root_name())
                                } else {
                                    relative_path
                                },
                                path_prefix: RelPath::empty_arc(),
                                is_dir: false, // File finder doesn't support directories
                                distance_to_relative_ancestor: usize::MAX,
                            })
                        });
                    let outside_project = path_match.is_none();
                    delegate.set_search_matches(search_id, false, query, path_match, cx);
                    if outside_project {
                        delegate
                            .matches
                            .matches
                            .retain(|entry| entry.abs_path(&project, cx).as_ref() != Some(&absolute_path));
                        delegate.matches.matches.insert(0, Match::Absolute(absolute_path));
                        delegate.prepend_selected_matches(cx);
                        delegate.selected_index = 0;
                    }
                })
                .ok();
            true
        })
    }

    /// Skips the first match (that is displayed topmost) if it's currently opened.
    fn calculate_selected_index(&self, query_has_position: bool, cx: &App) -> usize {
        let first_match = match self.matches.get(0) {
            Some(Match::History { path, .. }) => Some(path.project.clone()),
            Some(Match::Search(path_match)) => Some(project_path_for_search_match(&self.project, &path_match.0, cx)),
            Some(Match::Absolute(_) | Match::CreateNew(_)) | None => None,
        };
        selected_index_skipping_active(
            first_match.as_ref(),
            self.currently_opened_path.as_ref().map(|path| &path.project),
            self.matches.len(),
            query_has_position,
        )
    }

    fn key_context(&self, _window: &Window, _cx: &App) -> KeyContext {
        let mut key_context = KeyContext::new_with_defaults();
        key_context.add("Finder");
        key_context
    }

    /// Shared file-opening logic for both `confirm` and `confirm_without_dismiss`.
    ///
    /// When `dismiss_after_open` is true this behaves like a normal confirm: the file is focused
    /// and the finder is dismissed.  When false the finder stays open so the user can continue
    /// opening more files.
    fn open_selected_file(
        &self,
        secondary: bool,
        dismiss_after_open: bool,
        window: &mut Window,
        cx: &mut Context<Picker<FileFinderDelegate>>,
    ) {
        let Some(m) = self.matches.get(self.selected_index()).cloned() else {
            return;
        };
        self.open_match(m, secondary, dismiss_after_open, false, window, cx);
    }

    /// `allow_preview` is forced off for batch opens so every file gets its
    /// own tab instead of consecutive opens reusing one preview tab.
    fn open_match(
        &self,
        m: Match,
        secondary: bool,
        dismiss_after_open: bool,
        allow_preview: bool,
        window: &mut Window,
        cx: &mut Context<Picker<FileFinderDelegate>>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };

        // Focus the new item only when dismissing — this avoids stealing focus from the modal.
        // Always activate (make the tab current) so every opened file is visually reflected.
        let focus_item = dismiss_after_open;

        let open_task = workspace.update(cx, |workspace, cx| {
            let split_or_open =
                |workspace: &mut Workspace, project_path, window: &mut Window, cx: &mut Context<Workspace>| {
                    if secondary {
                        workspace.split_path_preview(project_path, allow_preview, None, window, cx)
                    } else {
                        workspace.open_path_preview(project_path, None, focus_item, allow_preview, true, window, cx)
                    }
                };

            let open_abs_path =
                |workspace: &mut Workspace, path: &Path, window: &mut Window, cx: &mut Context<Workspace>| {
                    if secondary {
                        workspace.split_abs_path(path.to_path_buf(), false, window, cx)
                    } else {
                        workspace.open_abs_path(
                            path.to_path_buf(),
                            OpenOptions { visible: Some(OpenVisible::None), ..Default::default() },
                            window,
                            cx,
                        )
                    }
                };

            match &m {
                Match::CreateNew(project_path) => {
                    if secondary {
                        workspace.split_path_preview(project_path.clone(), false, None, window, cx)
                    } else {
                        workspace.open_path_preview(project_path.clone(), None, focus_item, false, true, window, cx)
                    }
                }
                Match::History { path, .. } => {
                    let worktree_id = path.project.worktree_id;
                    if workspace.project().read(cx).worktree_for_id(worktree_id, cx).is_some() {
                        split_or_open(
                            workspace,
                            ProjectPath { worktree_id, path: Arc::clone(&path.project.path) },
                            window,
                            cx,
                        )
                    } else {
                        open_abs_path(workspace, &path.absolute, window, cx)
                    }
                }
                Match::Absolute(path) => open_abs_path(workspace, path, window, cx),
                Match::Search(path_match) => {
                    let project_path = project_path_for_search_match(workspace.project(), &path_match.0, cx);
                    split_or_open(workspace, project_path, window, cx)
                }
            }
        });

        let selection_query = self.latest_search_query.clone();
        let finder = self.finder.clone();
        let workspace = self.workspace.clone();

        cx.spawn_in(window, async move |_, cx| {
            let item = open_task.await.notify_workspace_async_err(workspace, cx)?;
            if let Some(active_editor) = item.downcast::<Editor>() {
                active_editor
                    .downgrade()
                    .update_in(cx, |editor, window, cx| {
                        let Some(buffer) = editor.buffer().read(cx).as_singleton() else {
                            return;
                        };
                        let buffer_snapshot = buffer.read(cx).snapshot();
                        let Some(selection_query) = selection_query.as_ref() else {
                            return;
                        };
                        let Some(selection_range) = selection_query.selection_range(&buffer_snapshot) else {
                            return;
                        };
                        editor.go_to_singleton_buffer_range(selection_range, window, cx);
                    })
                    .log_err();
            }
            if dismiss_after_open {
                finder.update(cx, |_, cx| cx.emit(DismissEvent)).ok()?;
            }
            Some(())
        })
        .detach();
    }

    fn confirm_without_dismiss(&self, window: &mut Window, cx: &mut Context<Picker<FileFinderDelegate>>) {
        self.open_selected_file(false, false, window, cx);
    }

    fn render_match_impl(
        &self,
        ix: usize,
        selected: bool,
        checkbox: Option<AnyElement>,
        window: &Window,
        cx: &Context<Picker<Self>>,
    ) -> Option<ListItem> {
        let path_match = self.matches.get(ix)?;

        let (file_name_label, full_path_label) = self.labels_for_match(path_match, window, cx);

        let start_icon = match path_match {
            Match::CreateNew(_) => Some(Icon::new(icons::PLUS).size(IconSize::Small)),
            Match::History { .. } | Match::Search(..) | Match::Absolute(..) => (|| {
                let abs_path = path_match.abs_path(&self.project, cx)?;
                let file_name = abs_path.file_name()?;
                let icon = FileIcons::get_icon(file_name.as_ref());
                Some(Icon::new(icon).color(Color::Muted))
            })(),
        };

        let checkbox = checkbox.map(|checkbox| {
            if matches!(path_match, Match::CreateNew(_)) {
                div().flex_none().size(Checkbox::container_size()).into_any_element()
            } else {
                checkbox
            }
        });

        let start_slot: Option<AnyElement> = match (checkbox, start_icon) {
            (Some(checkbox), icon) => Some(h_flex().gap_1p5().child(checkbox).children(icon).into_any_element()),
            (None, icon) => icon.map(IntoElement::into_any_element),
        };

        let end_slot: Option<AnyElement> = match path_match {
            Match::History { .. } => {
                Some(Icon::new(icons::HISTORY_RERUN).color(Color::Muted).size(IconSize::Small).into_any_element())
            }
            Match::Search(_) | Match::Absolute(_) => {
                Some(div().flex_none().size(IconSize::Small.rems()).into_any_element())
            }
            Match::CreateNew(_) => None,
        };

        Some(
            ListItem::new(ix)
                .spacing(ListItemSpacing::Sparse)
                .inset(true)
                .toggle_state(selected)
                .start_slot::<AnyElement>(start_slot)
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1p5()
                        .child(file_name_label.flex_none().truncate_middle())
                        .child(full_path_label.flex_1().truncate_start()),
                )
                .end_slot::<AnyElement>(end_slot),
        )
    }
}

fn full_path_budget(file_name: &str, normal_em: Pixels, small_em: Pixels, max_width: Pixels) -> usize {
    (((max_width / 0.8) - file_name.len() * normal_em) / small_em) as usize
}

impl PickerDelegate for FileFinderDelegate {
    type ListItem = ListItem;

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Search project files...".into()
    }

    fn searchbar_trailer(&self, _window: &mut Window, cx: &mut Context<Picker<Self>>) -> Option<AnyElement> {
        let focus_handle = self.focus_handle.clone();
        let including_ignored = self.include_ignored == Some(true);
        // Clicking includes ignored files unless they're already included, in
        // which case it excludes them again (see `handle_toggle_ignored`).
        let tooltip_label = if including_ignored { "Exclude Ignored Files" } else { "Include Ignored Files" };

        let filter_button = IconButton::new("filter-ignored", icons::FILE_IGNORED)
            .icon_size(IconSize::Small)
            .toggle_state(including_ignored)
            .tooltip(move |_window, cx| Tooltip::for_action_in(tooltip_label, &ToggleIncludeIgnored, &focus_handle, cx))
            .on_click(|_, window, cx| window.dispatch_action(ToggleIncludeIgnored.boxed_clone(), cx));
        Some(
            h_flex()
                .gap_1()
                .child(filter_button)
                .children(parts::project_scan_indicator(self.latest_search_query.is_some(), &self.project, cx))
                .into_any_element(),
        )
    }

    fn match_count(&self) -> usize {
        self.matches.len()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_hovered_index(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.selected_index = ix;
        cx.notify();
    }

    fn set_selected_index(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.selected_index = ix;
        cx.notify();
    }

    fn update_matches(&mut self, raw_query: String, window: &mut Window, cx: &mut Context<Picker<Self>>) -> Task<()> {
        let debounce_refresh = mem::take(&mut self.debounce_next_refresh);
        let raw_query = raw_query.trim();

        let raw_query = match &raw_query.get(0..2) {
            Some(".\\" | "./") => &raw_query[2..],
            Some(prefix @ ("a\\" | "a/" | "b\\" | "b/")) => {
                if self.workspace.upgrade().into_iter().flat_map(|workspace| workspace.read(cx).worktrees(cx)).all(
                    |worktree| {
                        worktree
                            .read(cx)
                            .entry_for_path(
                                RelPath::from_unix_str(prefix.split_at(1).0).expect("single char is a valid path"),
                            )
                            .is_none_or(|entry| !entry.is_dir())
                    },
                ) {
                    &raw_query[2..]
                } else {
                    raw_query
                }
            }
            _ => raw_query,
        };

        if raw_query.is_empty() {
            // if there was no query before, and we already have some (history) matches
            // there's no need to update anything, since nothing has changed.
            // We also want to populate matches set from history entries on the first update.
            if self.latest_search_query.is_some() || self.first_update {
                let project = self.project.read(cx);

                self.latest_search_id = post_inc(&mut self.search_count);
                self.latest_search_query = None;
                self.matches = Matches::default();

                self.matches.push_new_matches(
                    project.worktree_store(),
                    cx,
                    self.history_items.iter(),
                    self.currently_opened_path.as_ref(),
                    None,
                    std::iter::empty(),
                    false,
                );

                self.first_update = false;
                self.selected_index = 0;
            }
            self.prepend_selected_matches(cx);
            cx.notify();
            self.search_in_flight.store(false, atomic::Ordering::Release);
            Task::ready(())
        } else {
            let query = parse_file_search_query(raw_query);
            let path = query.path_position.path.clone();

            let search_in_flight = Arc::clone(&self.search_in_flight);
            let was_in_flight = search_in_flight.swap(true, atomic::Ordering::Relaxed);

            cx.spawn_in(window, async move |this, cx| {
                if debounce_refresh {
                    cx.background_executor().timer(WORKTREE_UPDATE_REFRESH_DEBOUNCE).await;
                } else if was_in_flight {
                    cx.background_executor().timer(SEARCH_DEBOUNCE).await;
                }
                let _: anyhow::Result<()> = async move {
                    let is_absolute_path = path.is_absolute();
                    let did_resolve_abs_path = is_absolute_path
                        && this
                            .update_in(cx, |this, window, cx| {
                                this.delegate.lookup_absolute_path(query.clone(), window, cx)
                            })?
                            .await;

                    // Only check for relative paths if no absolute paths were
                    // found.
                    if !did_resolve_abs_path {
                        this.update_in(cx, |this, window, cx| this.delegate.spawn_search(query, window, cx))?.await;
                    }
                    anyhow::Ok(())
                }
                .await;
                search_in_flight.store(false, atomic::Ordering::Relaxed);
            })
        }
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<FileFinderDelegate>>) {
        self.open_selected_file(secondary, true, window, cx);
    }

    fn supports_multi_select(&self) -> bool {
        true
    }

    fn is_item_selected(&self, ix: usize) -> bool {
        let Some(m) = self.matches.get(ix) else {
            return false;
        };
        self.selected_matches.iter().any(|selected| selected == m)
    }

    fn toggle_item_selected(&mut self, ix: usize, _window: &mut Window, cx: &mut Context<Picker<FileFinderDelegate>>) {
        let Some(m) = self.matches.get(ix).cloned() else {
            return;
        };
        // `new` rejects channels and the `create-new` placeholder.
        let Some(selected) = SelectedMatch::new(m) else {
            return;
        };
        if let Some(position) = self.selected_matches.iter().position(|existing| *existing == selected) {
            self.selected_matches.remove(position);
        } else {
            self.selected_matches.push(selected);
        }
        cx.notify();
    }

    fn selected_item_count(&self) -> usize {
        self.selected_matches.len()
    }

    fn clear_selection(&mut self, _cx: &mut Context<Picker<FileFinderDelegate>>) {
        self.selected_matches.clear();
    }

    fn confirm_multi(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<FileFinderDelegate>>) {
        let selected = mem::take(&mut self.selected_matches);
        let count = selected.len();
        for (i, selected_match) in selected.into_iter().enumerate() {
            let is_last = i + 1 == count;
            self.open_match(selected_match.0, secondary, is_last, false, window, cx);
        }
    }

    // The finder closes on the picker's own `DismissEvent`.
    fn dismissed(&mut self, _: &mut Window, _: &mut Context<Picker<FileFinderDelegate>>) {}

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        self.render_match_impl(ix, selected, None, window, cx)
    }

    fn render_match_with_checkbox(
        &self,
        ix: usize,
        selected: bool,
        checkbox: AnyElement,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        self.render_match_impl(ix, selected, Some(checkbox), window, cx)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PathComponentSlice<'a> {
    path: Cow<'a, Path>,
    path_str: Cow<'a, str>,
    component_ranges: Vec<(Component<'a>, Range<usize>)>,
}

impl<'a> PathComponentSlice<'a> {
    fn new(path: &'a str) -> Self {
        let trimmed_path = Path::new(path).components().as_path().as_os_str();
        let mut component_ranges = Vec::new();
        let mut components = Path::new(trimmed_path).components();
        let len = trimmed_path.as_encoded_bytes().len();
        let mut pos = 0;
        while let Some(component) = components.next() {
            component_ranges.push((component, pos..0));
            pos = len - components.as_path().as_os_str().as_encoded_bytes().len();
        }
        for ((_, range), ancestor) in component_ranges.iter_mut().rev().zip(Path::new(trimmed_path).ancestors()) {
            range.end = ancestor.as_os_str().as_encoded_bytes().len();
        }
        Self { path: Cow::Borrowed(Path::new(path)), path_str: Cow::Borrowed(path), component_ranges }
    }

    fn elision_range(&self, budget: usize, matches: &[usize]) -> Option<Range<usize>> {
        let eligible_range = {
            assert!(matches.is_sorted());
            let mut matches = matches.iter().copied().peekable();
            let mut longest: Option<Range<usize>> = None;
            let mut cur = 0..0;
            let mut seen_normal = false;
            for (i, (component, range)) in self.component_ranges.iter().enumerate() {
                let is_normal = matches!(component, Component::Normal(_));
                let is_first_normal = is_normal && !seen_normal;
                seen_normal |= is_normal;
                let is_last = i == self.component_ranges.len() - 1;
                let contains_match = matches.peek().is_some_and(|mat| range.contains(mat));
                if contains_match {
                    matches.next();
                }
                if is_first_normal || is_last || !is_normal || contains_match {
                    if longest.as_ref().is_none_or(|old| old.end - old.start <= cur.end - cur.start) {
                        longest = Some(cur);
                    }
                    cur = i + 1..i + 1;
                } else {
                    cur.end = i + 1;
                }
            }
            if longest.as_ref().is_none_or(|old| old.end - old.start <= cur.end - cur.start) {
                longest = Some(cur);
            }
            longest
        };

        let eligible_range = eligible_range?;
        assert!(eligible_range.start <= eligible_range.end);
        if eligible_range.is_empty() {
            return None;
        }

        let elided_range: Range<usize> = {
            let byte_range = self.component_ranges[eligible_range.start].1.start
                ..self.component_ranges[eligible_range.end - 1].1.end;
            let midpoint = self.path_str.len() / 2;
            let distance_from_start = byte_range.start.abs_diff(midpoint);
            let distance_from_end = byte_range.end.abs_diff(midpoint);
            let pick_from_end = distance_from_start > distance_from_end;
            let mut len_with_elision = self.path_str.len();
            let mut i = eligible_range.start;
            while i < eligible_range.end {
                let x = if pick_from_end { eligible_range.end - i + eligible_range.start - 1 } else { i };
                len_with_elision -= self.component_ranges[x].0.as_os_str().as_encoded_bytes().len() + 1;
                if len_with_elision <= budget {
                    break;
                }
                i += 1;
            }
            if len_with_elision > budget {
                return None;
            } else if pick_from_end {
                let x = eligible_range.end - i + eligible_range.start - 1;
                x..eligible_range.end
            } else {
                let x = i;
                eligible_range.start..x + 1
            }
        };

        let byte_range =
            self.component_ranges[elided_range.start].1.start..self.component_ranges[elided_range.end - 1].1.end;
        Some(byte_range)
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Arc;

    use fuzzy::PathMatch;
    use path::rel_path::RelPath;

    use super::Match;
    use super::Matches;
    use super::Mode;
    use super::ProjectPanelOrdMatch;
    use super::SelectedMatch;
    use super::labels_for_absolute_path;

    fn search_match(path: &str) -> Match {
        Match::Search(ProjectPanelOrdMatch(PathMatch {
            score: 100.0,
            positions: Vec::new(),
            worktree_id: 0,
            path: Arc::from(RelPath::from_unix_str(path).unwrap()),
            path_prefix: RelPath::empty_arc(),
            is_dir: false,
            distance_to_relative_ancestor: usize::MAX,
        }))
    }

    #[test]
    fn selected_index_skips_the_active_file() {
        use language::WorktreeId;
        use project::ProjectPath;

        use super::selected_index_skipping_active;

        let path = |path: &str| ProjectPath {
            worktree_id: WorktreeId::from_usize(0),
            path: Arc::from(RelPath::from_unix_str(path).unwrap()),
        };
        let (active, other) = (path("dir/a.rs"), path("dir/b.rs"));
        assert_eq!(selected_index_skipping_active(Some(&active), Some(&active), 2, false), 1);
        assert_eq!(selected_index_skipping_active(Some(&active), Some(&active), 1, false), 0);
        assert_eq!(selected_index_skipping_active(Some(&active), Some(&active), 2, true), 0);
        assert_eq!(selected_index_skipping_active(Some(&other), Some(&active), 2, false), 0);
        assert_eq!(selected_index_skipping_active(Some(&active), None, 2, false), 0);
        assert_eq!(selected_index_skipping_active(None, None, 2, false), 0);
    }

    #[test]
    fn modes_have_distinct_labels_and_actions() {
        let labels = Mode::ALL.map(Mode::label);
        assert_eq!(labels, ["Files", "Symbols", "Tabs"]);
        let actions = Mode::ALL.map(|mode| mode.action().name());
        assert_eq!(actions, ["finder::ShowFiles", "finder::ShowSymbols", "finder::ShowTabs"]);
    }

    #[test]
    fn absolute_path_is_listed_by_file_name_and_parent() {
        assert_eq!(labels_for_absolute_path(Path::new("/tmp/dir/a.txt")), ("a.txt".to_owned(), "/tmp/dir/".to_owned()));
        assert_eq!(labels_for_absolute_path(Path::new("/")), (String::new(), String::new()));
    }

    #[test]
    fn absolute_match_outranks_other_matches() {
        let absolute = Match::Absolute(PathBuf::from("/tmp/a.txt"));
        let search = search_match("src/a.txt");
        assert_eq!(Matches::cmp_matches(None, &absolute, &search), Ordering::Greater);
        assert_eq!(Matches::cmp_matches(None, &search, &absolute), Ordering::Less);
        assert_eq!(Matches::cmp_matches(None, &absolute, &absolute), Ordering::Equal);
        assert_eq!(Matches::match_score(&absolute), 1.0);
    }

    #[test]
    fn absolute_match_is_selectable_and_compared_by_path() {
        let selected = SelectedMatch::new(Match::Absolute(PathBuf::from("/tmp/a.txt"))).unwrap();
        assert!(selected == Match::Absolute(PathBuf::from("/tmp/a.txt")));
        assert!(selected != Match::Absolute(PathBuf::from("/tmp/b.txt")));
        assert!(selected != search_match("tmp/a.txt"));

        let absolute = Match::Absolute(PathBuf::from("/tmp/a.txt"));
        assert!(absolute.relative_path().is_none());
        assert!(absolute.panel_match().is_none());
    }
}
