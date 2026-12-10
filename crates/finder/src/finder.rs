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
use exception::Exception;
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
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::div;
use gpui::post_inc;
use gpui::px;
use language::BufferSnapshot;
use language::WorktreeId;
use open_path::OpenPathPrompt;
use path::PathWithPosition;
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
use workspace::MAX_RECENT_SELECTIONS;
use workspace::ModalView;
use workspace::OpenOptions;
use workspace::OpenVisible;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::notifications::NotifyResultExt as _;
use workspace::searchable::SeedQuery;

use crate::commands::Commands;
use crate::commands::record_recent_command;
use crate::symbols::SymbolsDelegate;

mod commands;
mod open_path;
mod symbols;

actions!(
    finder,
    [
        /// Switches the finder to its next scope.
        pub NextScope,
        /// Switches the finder to its previous scope.
        pub PreviousScope
    ]
);

/// How many files the All scope lists above the commands.
const MAX_FILES_IN_ALL: usize = 12;
/// Tall enough for All's files and commands (about 19 rows) without scrolling.
const RESULTS_HEIGHT: Rems = Rems(36.0);

/// What the finder searches; one tab of its bottom bar each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    All,
    Files,
    Commands,
    Symbols,
}

impl Scope {
    const EDITOR: &[Self] = &[Self::All, Self::Files, Self::Commands, Self::Symbols];
    /// Modes without editor panes have no files or symbols to find.
    const COMMANDS_ONLY: &[Self] = &[Self::Commands];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Files => "Files",
            Self::Commands => "Commands",
            Self::Symbols => "Symbols",
        }
    }

    /// The scope after (or before) this one in `scopes`, wrapping around.
    fn cycle(self, scopes: &[Self], forward: bool) -> Self {
        let Some(ix) = scopes.iter().position(|scope| *scope == self) else {
            return self;
        };
        let step = if forward { 1 } else { scopes.len() - 1 };
        scopes[(ix + step) % scopes.len()]
    }
}

impl ModalView for Finder {}

/// All, Files and Commands share one picker, whose delegate lists files then
/// commands; Symbols is its own embedded picker of the same size.
struct Finder {
    picker: Entity<Picker<FileFinderDelegate>>,
    symbols: Option<Entity<Picker<SymbolsDelegate>>>,
    scope: Scope,
    scopes: &'static [Scope],
    width: Rems,
    /// The active scope's picker.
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
            Self::toggle(workspace, window, cx);
        });
    }

    fn toggle(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if workspace.active_modal::<Self>(cx).is_some() {
            workspace.hide_modal(window, cx);
            return;
        }
        if workspace.has_active_modal(window, cx) && !workspace.hide_modal(window, cx) {
            return;
        }

        let (scope, scopes) = if workspace.mode().has_finder() {
            (Scope::All, Scope::EDITOR)
        } else {
            (Scope::Commands, Scope::COMMANDS_ONLY)
        };
        let seed_query = if scope == Scope::All { Self::seed_query(workspace, window, cx) } else { None };
        // Captured before the modal takes focus: commands act on what is focused now.
        let previous_focus_handle = window.focused(cx).unwrap_or_else(|| workspace.focus_handle(cx));
        let actions = window.available_actions(cx);
        Self::open(workspace, scope, scopes, seed_query, previous_focus_handle, actions, window, cx).detach();
    }

    fn open(
        workspace: &Workspace,
        scope: Scope,
        scopes: &'static [Scope],
        seed_query: Option<String>,
        previous_focus_handle: FocusHandle,
        actions: Vec<Box<dyn Action>>,
        window: &Window,
        cx: &Context<Workspace>,
    ) -> Task<()> {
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
                            scope,
                            Commands::new(actions, cx),
                            previous_focus_handle,
                            currently_opened_path,
                            history_items.collect(),
                            window,
                            cx,
                        );

                        Finder::new(delegate, scopes, seed_query, window, cx)
                    });
                })
                .ok();
        })
    }

    /// The focused pane's item (e.g. a terminal in a dock) is consulted before the
    /// active center item, so the selection next to the focus wins.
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
        scopes: &'static [Scope],
        seed_query: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scope = delegate.scope;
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
        Self { picker, symbols: None, scope, scopes, width, picker_focus_handle }
    }

    /// Embedded, so the finder draws the chrome and closes when the picker is
    /// dismissed or loses focus to anything but another scope.
    fn new_picker<D: PickerDelegate>(
        delegate: D,
        width: Rems,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Picker<D>> {
        let picker = cx.new(|cx| {
            Picker::uniform_list(delegate, window, cx).initial_width(width).fixed_height(RESULTS_HEIGHT).embedded()
        });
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
        match self.scope {
            Scope::All | Scope::Files | Scope::Commands => self.picker.read(cx).query(cx),
            Scope::Symbols => self.symbols.as_ref().map_or_default(|picker| picker.read(cx).query(cx)),
        }
    }

    /// Switches what is searched, keeping the query. Symbols are only built
    /// once they are first shown.
    fn set_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if scope == self.scope || !self.scopes.contains(&scope) {
            return;
        }
        let query = self.query(cx);
        self.picker_focus_handle = if scope == Scope::Symbols {
            let picker = if let Some(picker) = &self.symbols {
                picker.clone()
            } else {
                let delegate = self.picker.read_with(cx, |picker, _| {
                    SymbolsDelegate::new(picker.delegate.workspace.clone(), picker.delegate.project.clone())
                });
                self.symbols.insert(Self::new_picker(delegate, self.width, window, cx)).clone()
            };
            activate_picker(&picker, &query, window, cx)
        } else {
            self.picker.update(cx, |picker, cx| {
                picker.delegate.set_scope(scope);
                picker.refresh_placeholder(window, cx);
                // A changed query refreshes on its own when `activate_picker` sets it.
                if picker.query(cx) == query {
                    picker.refresh(window, cx);
                }
            });
            activate_picker(&self.picker, &query, window, cx)
        };
        self.scope = scope;
        cx.notify();
    }

    fn cycle_scope(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.set_scope(self.scope.cycle(self.scopes, forward), window, cx);
    }

    fn render_scope_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        h_flex()
            .w_full()
            .px_2()
            .py_1()
            .gap_1()
            .border_t_1()
            .border_color(theme::theme().colors().border_variant)
            .children(self.scopes.iter().map(|&scope| {
                let active = scope == self.scope;
                Button::new(scope.label(), scope.label())
                    .label_size(LabelSize::Small)
                    .color(if active { Color::Default } else { Color::Muted })
                    .toggle_state(active)
                    .on_click(cx.listener(move |this, _, window, cx| this.set_scope(scope, window, cx)))
            }))
            .child(div().flex_1())
            .child(KeyBinding::for_action_in(&NextScope, &self.picker_focus_handle, cx))
    }

    fn handle_toggle_ignored(&mut self, _: &ToggleIncludeIgnored, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.scope, Scope::Commands | Scope::Symbols) {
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

    fn modal_max_width(window: &Window) -> Pixels {
        let small_width = picker::DEFAULT_MODAL_WIDTH.to_pixels(window.rem_size());
        (window.viewport_size().width - px(768.)).max(small_width)
    }
}

/// Focuses a scope's picker and gives it the query of the scope being left.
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
    t.add(|this, _: &NextScope, window, cx| this.cycle_scope(true, window, cx));
    t.add(|this, _: &PreviousScope, window, cx| this.cycle_scope(false, window, cx));
    t
});

impl Render for Finder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let key_context = self.picker.read(cx).delegate.key_context(window, cx);

        v_flex()
            .key_context(key_context)
            .elevation_3()
            .action_table(&cx.entity(), &FINDER_ACTIONS)
            .map(|this| match self.scope {
                Scope::All | Scope::Files | Scope::Commands => this.child(self.picker.clone()),
                Scope::Symbols => this.children(self.symbols.clone()),
            })
            .when(self.scopes.len() > 1, |this| this.child(self.render_scope_bar(cx)))
    }
}

struct FileFinderDelegate {
    finder: WeakEntity<Finder>,
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    scope: Scope,
    commands: Commands,
    /// Commands run against what was focused before the finder opened.
    previous_focus_handle: FocusHandle,

    search_count: usize,
    latest_search_id: usize,
    latest_search_did_cancel: bool,
    latest_search_query: Option<FileSearchQuery>,
    currently_opened_path: Option<FoundPath>,
    matches: Matches,
    selected_index: usize,
    /// The user moved the selection since the query last changed, so results
    /// arriving later must not move it off a command.
    selection_moved: bool,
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

/// Ties on score order by the earliest path rather than the latest, matching
/// the project panel's listing order.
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

impl Matches {
    fn get(&self, index: usize) -> Option<&Match> {
        self.matches.get(index)
    }

    fn position(&self, entry: &Match, currently_opened: Option<&FoundPath>) -> Result<usize, usize> {
        if let Match::History { path, panel_match: None } = entry {
            // Slow linear search; should not happen, as `position` is only called
            // when matches changed but the query has not.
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

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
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
        let new_history_matches =
            matching_history_items(history_items, currently_opened, worktree_name_by_id.as_ref(), query);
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
            // History matches are unchanged with the same query, so old search
            // matches cannot overlap them.
            self.matches.retain(|m| matches!(m, Match::Search(_)));
        } else {
            self.matches.clear();
        }

        // Merge unsorted new history and search matches into the sorted old ones; equal
        // paths compare equal as `ProjectPanelOrdMatch`, so duplicates collapse.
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
    worktree_name_by_id: Option<&FxHashMap<WorktreeId, Arc<RelPath>>>,
    query: &FileSearchQuery,
) -> FxHashMap<ProjectPath, Match> {
    let mut candidates_paths = FxHashMap::default();

    let history_items_by_worktrees = history_items
        .into_iter()
        .chain(currently_opened)
        .map(|found_path| {
            // Match only history item names: full paths would match too many queries and
            // outrank better matches.
            let candidate = PathMatchCandidate::new(
                &found_path.project.path,
                false,
                worktree_name_by_id.and_then(|m| m.get(&found_path.project.worktree_id)).map(AsRef::as_ref),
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
        let worktree_root_name = worktree_name_by_id.and_then(|w| w.get(&worktree).cloned());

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
            // Require a matched position in the filename: nucleo scores directory matches higher
            // since history items are matched against their full path.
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
                // For single-file worktrees fuzzy moves the root name into the path,
                // so the stored "" key misses; fall back to an empty-path lookup.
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
        scope: Scope,
        commands: Commands,
        previous_focus_handle: FocusHandle,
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
            scope,
            commands,
            previous_focus_handle,

            search_count: 0,
            latest_search_id: 0,
            latest_search_did_cancel: false,
            latest_search_query: None,
            currently_opened_path,
            matches: Matches::default(),
            selected_index: 0,
            selection_moved: false,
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
            .filter(|path| project.entry_for_path(&path.project, cx).is_none_or(|entry| !entry.is_file()))
            .map(|path| (path.project.clone(), path.clone()))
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

        let command_offset = self.selected_index.checked_sub(self.file_count());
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
        self.selected_index = command_offset.map_or(selected_index, |offset| self.file_count() + offset);
        self.clamp_selected_index();
    }

    /// Files listed in the current scope; they come before the commands.
    fn file_count(&self) -> usize {
        visible_file_count(self.scope, &self.matches.matches)
    }

    fn command_count(&self) -> usize {
        match self.scope {
            Scope::All => self.commands.count_in_all(),
            Scope::Commands => self.commands.matches.len(),
            Scope::Files | Scope::Symbols => 0,
        }
    }

    fn clamp_selected_index(&mut self) {
        self.selected_index = self.selected_index.min(self.match_count().saturating_sub(1));
    }

    /// Entering or leaving Commands lists different rows, so the selection starts over.
    fn set_scope(&mut self, scope: Scope) {
        if scope == Scope::Commands || self.scope == Scope::Commands {
            self.selected_index = 0;
        }
        self.scope = scope;
        self.clamp_selected_index();
    }

    fn run_command(&self, ix: usize, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        let Some((command, _)) = self.commands.get(ix) else {
            return;
        };
        let action = command.action.boxed_clone();
        record_recent_command(action.name(), cx);
        // Running a command leaves nothing to reopen, and the command may itself reopen a picker.
        workspace::deregister_reopenable_picker(&self.focus_handle, cx);
        window.focus(&self.previous_focus_handle, cx);
        self.finder.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
        window.dispatch_action(action, cx);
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
            if let Err(error) = picker
                .update(cx, |picker, cx| picker.delegate.set_search_matches(search_id, did_cancel, query, matches, cx))
            {
                log::error!("{error:#}");
            }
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

            // A line/column suffix changes intent ("go inside this file"), so drop the
            // preserved selection and let `calculate_selected_index` decide.
            let position_changed =
                self.latest_search_query.as_ref().and_then(|q| q.path_position.row) != query.path_position.row;
            let command_offset = self.selected_index.checked_sub(self.file_count());
            let selected_match = if path_query_changed || position_changed || command_offset.is_some() {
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

            self.selected_index = match command_offset {
                Some(offset) if keeps_selected_command(path_query_changed, self.selection_moved) => {
                    self.file_count() + offset
                }
                _ => {
                    let query_has_position = query.path_position.row.is_some();
                    selected_match.map_or_else(
                        || self.calculate_selected_index(query_has_position, cx),
                        |m| self.matches.position(&m, self.currently_opened_path.as_ref()).unwrap_or(0),
                    )
                }
            };
            self.clamp_selected_index();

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
            let user_home_path = path::home_dir().to_string_lossy();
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

    /// A file inside a visible worktree is listed as that worktree's file, any
    /// other by its absolute path. Returns whether the path exists.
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
            self.file_count(),
            query_has_position,
        )
    }

    fn key_context(&self, _window: &Window, _cx: &App) -> KeyContext {
        let mut key_context = KeyContext::new_with_defaults();
        key_context.add("Finder");
        key_context
    }

    fn open_selected_file(&self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<FileFinderDelegate>>) {
        let Some(m) = self.matches.get(self.selected_index) else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };

        let open_task = workspace.update(cx, |workspace, cx| {
            let split_or_open =
                |workspace: &mut Workspace, project_path, window: &mut Window, cx: &mut Context<Workspace>| {
                    if secondary {
                        workspace.split_path_preview(project_path, false, None, window, cx)
                    } else {
                        workspace.open_path_preview(project_path, None, true, false, true, window, cx)
                    }
                };

            let open_abs_path =
                |workspace: &mut Workspace, path: &Path, window: &mut Window, cx: &mut Context<Workspace>| {
                    if secondary {
                        workspace.split_abs_path(path, false, window, cx)
                    } else {
                        workspace.open_abs_path(
                            path.to_path_buf(),
                            OpenOptions { visible: Some(OpenVisible::None), ..Default::default() },
                            window,
                            cx,
                        )
                    }
                };

            match m {
                Match::CreateNew(project_path) => {
                    if secondary {
                        workspace.split_path_preview(project_path.clone(), false, None, window, cx)
                    } else {
                        workspace.open_path_preview(project_path.clone(), None, true, false, true, window, cx)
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
            if let Some(active_editor) = item.downcast::<Editor>()
                && let Err(error) = active_editor.downgrade().update_in(cx, |editor, window, cx| {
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
            {
                log::error!("{error:#}");
            }
            finder.update(cx, |_, cx| cx.emit(DismissEvent)).ok()?;
            Some(())
        })
        .detach();
    }

    fn render_command(&self, command_ix: usize, ix: usize, selected: bool, cx: &App) -> Option<ListItem> {
        let (command, string_match) = self.commands.get(command_ix)?;
        Some(
            ListItem::new(ix)
                .spacing(ListItemSpacing::Sparse)
                .inset(true)
                .toggle_state(selected)
                .start_slot(Icon::new(icons::COMMAND).color(Color::Muted))
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .justify_between()
                        .gap_2()
                        .child(HighlightedLabel::new(command.name.clone(), string_match.positions.clone()).truncate())
                        .child(h_flex().flex_shrink_0().child(KeyBinding::for_action_in(
                            command.action.as_ref(),
                            &self.previous_focus_handle,
                            cx,
                        ))),
                ),
        )
    }

    fn render_file(&self, ix: usize, selected: bool, window: &Window, cx: &Context<Picker<Self>>) -> Option<ListItem> {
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

        let start_slot = start_icon.map(IntoElement::into_any_element);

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

/// A selected command stays selected while the files of the same query refresh, and
/// across the first files of a new query when the user moved onto it meanwhile.
const fn keeps_selected_command(path_query_changed: bool, selection_moved: bool) -> bool {
    !path_query_changed || selection_moved
}

/// Before a query there is nothing to miss: say what can be typed instead.
const fn empty_state_text(scope: Scope, has_query: bool) -> &'static str {
    match scope {
        _ if has_query => "No matches",
        Scope::Files => "Type to search files",
        Scope::All | Scope::Commands | Scope::Symbols => "Type to search files and commands",
    }
}

/// All lists only the best files, and never the create-file row, which a
/// command query would otherwise put above the commands.
fn visible_file_count(scope: Scope, matches: &[Match]) -> usize {
    match scope {
        Scope::Files => matches.len(),
        Scope::All => {
            matches.iter().take(MAX_FILES_IN_ALL).take_while(|entry| !matches!(entry, Match::CreateNew(_))).count()
        }
        Scope::Commands | Scope::Symbols => 0,
    }
}

fn full_path_budget(file_name: &str, normal_em: Pixels, small_em: Pixels, max_width: Pixels) -> usize {
    (((max_width / 0.8) - file_name.len() * normal_em) / small_em) as usize
}

impl PickerDelegate for FileFinderDelegate {
    type ListItem = ListItem;

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        match self.scope {
            Scope::All | Scope::Symbols => "Search files and commands...",
            Scope::Files => "Search project files...",
            Scope::Commands => "Execute a command...",
        }
        .into()
    }

    fn searchbar_trailer(&self, _window: &mut Window, cx: &mut Context<Picker<Self>>) -> Option<AnyElement> {
        if self.scope == Scope::Commands {
            return None;
        }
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

    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        Some(empty_state_text(self.scope, self.commands.has_query()).into())
    }

    /// A command the user moved onto is already final (commands match synchronously),
    /// so `enter` runs it without waiting for the pending file search.
    fn finalize_update_matches(
        &mut self,
        _query: String,
        _duration: Duration,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> bool {
        self.selection_moved && self.selected_index >= self.file_count()
    }

    fn match_count(&self) -> usize {
        self.file_count() + self.command_count()
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn separators_after_indices(&self) -> Vec<usize> {
        match self.file_count() {
            0 => Vec::new(),
            file_count if self.command_count() > 0 => vec![file_count - 1],
            _ => Vec::new(),
        }
    }

    fn set_hovered_index(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.selected_index = ix;
        self.selection_moved = true;
        cx.notify();
    }

    fn set_selected_index(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.selected_index = ix;
        self.selection_moved = true;
        cx.notify();
    }

    fn update_matches(&mut self, raw_query: String, window: &mut Window, cx: &mut Context<Picker<Self>>) -> Task<()> {
        let debounce_refresh = mem::take(&mut self.debounce_next_refresh);
        let raw_query = raw_query.trim();

        let query_changed = self.commands.update_matches(raw_query);
        if query_changed {
            self.selection_moved = false;
        }
        if self.scope == Scope::Commands {
            if query_changed {
                self.selected_index = 0;
            }
            cx.notify();
            return Task::ready(());
        }
        self.clamp_selected_index();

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
            // With no previous query the history matches are already current;
            // the first update still populates them.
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
            self.clamp_selected_index();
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
                let _: Result<(), Exception> = async move {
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
                    Ok::<_, Exception>(())
                }
                .await;
                search_in_flight.store(false, atomic::Ordering::Relaxed);
            })
        }
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<FileFinderDelegate>>) {
        match self.selected_index.checked_sub(self.file_count()) {
            Some(command_ix) => self.run_command(command_ix, window, cx),
            None => self.open_selected_file(secondary, window, cx),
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
        match ix.checked_sub(self.file_count()) {
            Some(command_ix) => self.render_command(command_ix, ix, selected, cx),
            None => self.render_file(ix, selected, window, cx),
        }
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

    use super::MAX_FILES_IN_ALL;
    use super::Match;
    use super::Matches;
    use super::ProjectPanelOrdMatch;
    use super::Scope;
    use super::empty_state_text;
    use super::keeps_selected_command;
    use super::labels_for_absolute_path;
    use super::visible_file_count;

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
    fn scopes_cycle_and_wrap() {
        assert_eq!(
            Scope::EDITOR.iter().map(|scope| scope.label()).collect::<Vec<_>>(),
            ["All", "Files", "Commands", "Symbols"]
        );
        assert_eq!(Scope::All.cycle(Scope::EDITOR, true), Scope::Files);
        assert_eq!(Scope::Symbols.cycle(Scope::EDITOR, true), Scope::All);
        assert_eq!(Scope::All.cycle(Scope::EDITOR, false), Scope::Symbols);
        assert_eq!(Scope::Commands.cycle(Scope::COMMANDS_ONLY, true), Scope::Commands);
        assert_eq!(Scope::Files.cycle(Scope::COMMANDS_ONLY, true), Scope::Files);
    }

    #[test]
    fn all_scope_caps_files_and_hides_create_new() {
        use language::WorktreeId;
        use project::ProjectPath;

        let create_new = Match::CreateNew(ProjectPath {
            worktree_id: WorktreeId::from_usize(0),
            path: Arc::from(RelPath::from_unix_str("new.rs").unwrap()),
        });
        let mut matches = vec![search_match("a.rs"), search_match("b.rs"), create_new];
        assert_eq!(visible_file_count(Scope::All, &matches), 2);
        assert_eq!(visible_file_count(Scope::Files, &matches), 3);
        assert_eq!(visible_file_count(Scope::Commands, &matches), 0);

        matches = (0..MAX_FILES_IN_ALL + 3).map(|ix| search_match(&format!("{ix}.rs"))).collect();
        assert_eq!(visible_file_count(Scope::All, &matches), MAX_FILES_IN_ALL);
        assert_eq!(visible_file_count(Scope::Files, &matches), MAX_FILES_IN_ALL + 3);
    }

    #[test]
    fn selected_command_survives_late_file_results() {
        assert!(keeps_selected_command(false, false));
        assert!(keeps_selected_command(false, true));
        assert!(keeps_selected_command(true, true));
        assert!(!keeps_selected_command(true, false));
    }

    #[test]
    fn empty_state_says_no_matches_only_for_a_query() {
        assert_eq!(empty_state_text(Scope::All, false), "Type to search files and commands");
        assert_eq!(empty_state_text(Scope::Files, false), "Type to search files");
        assert_eq!(empty_state_text(Scope::All, true), "No matches");
        assert_eq!(empty_state_text(Scope::Files, true), "No matches");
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
}
