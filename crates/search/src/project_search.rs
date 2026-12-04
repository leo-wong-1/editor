pub mod text_finder;

use std::any::Any;
use std::any::TypeId;
use std::iter::Peekable;
use std::mem;
use std::ops::Not as _;
use std::ops::Range;
use std::pin::pin;
use std::slice;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::vec::IntoIter;

use actions::buffer_search::Deploy;
use actions::menu;
use actions::menu::Confirm;
use actions::search::FocusSearch;
use actions::search::NewSearchInDirectory;
use actions::search::SelectNextMatch;
use actions::search::SelectPreviousMatch;
use actions::search::ToggleCaseSensitive;
use actions::search::ToggleIncludeIgnored;
use editor::Editor;
use editor::EditorEvent;
use editor::HighlightKey;
use editor::MAX_TAB_TITLE_LEN;
use editor::SearchResultsStatus;
use editor::SelectionEffects;
use editor::SplittableEditor;
use editor::actions::FoldAll;
use editor::actions::SelectAll;
use editor::actions::UnfoldAll;
use editor::items::active_match_index;
use editor::scroll::Autoscroll;
use futures::StreamExt as _;
use futures::stream::FuturesOrdered;
use gpui::Action;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::ClickEvent;
use gpui::Context;
use gpui::Entity;
use gpui::EntityId;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::Global;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::KeyContext;
use gpui::ParentElement as _;
use gpui::Point;
use gpui::Render;
use gpui::SharedString;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::UpdateGlobal as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::div;
use icons::SvgIcon;
use itertools::Itertools as _;
use language::Buffer;
use multi_buffer::Anchor;
use multi_buffer::EXCERPT_CONTEXT_LINES;
use multi_buffer::MultiBuffer;
use multi_buffer::PathKey;
use project::Project;
use project::ProjectPath;
use project::SearchResults;
use project::search::SearchInputKind;
use project::search::SearchQuery;
use project::search::SearchResult;
use project::search_history::SearchHistoryCursor;
use rustc_hash::FxHashMap;
use text::OffsetRangeExt as _;
use text_finder::TextFinder;
use ui::Button;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::Color;
use ui::CommonAnimationExt as _;
use ui::Icon;
use ui::IconButton;
use ui::IconButtonShape;
use ui::IconSize;
use ui::KeyBinding;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::h_flex;
use ui::rems_from_px;
use ui::utils::SearchInputWidth;
use ui::v_flex;
use util::paths::PathMatcher;
use workspace::DeploySearch;
use workspace::ItemNavHistory;
use workspace::NewSearch;
use workspace::ToolbarItemEvent;
use workspace::ToolbarItemLocation;
use workspace::ToolbarItemView;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::item::Item;
use workspace::item::ItemBufferKind;
use workspace::item::ItemEvent;
use workspace::item::ItemHandle;
use workspace::item::SaveOptions;
use workspace::searchable::Direction;
use workspace::searchable::SearchEvent;
use workspace::searchable::SearchToken;
use workspace::searchable::SearchableItem as _;
use workspace::searchable::SearchableItemHandle;

use crate::BufferSearchBar;
use crate::EXCLUDE_PLACEHOLDER;
use crate::FocusNextField;
use crate::FocusPreviousField;
use crate::INCLUDE_PLACEHOLDER;
use crate::NextHistoryQuery;
use crate::PreviousHistoryQuery;
use crate::REPLACE_PLACEHOLDER;
use crate::ReplaceAll;
use crate::ReplaceNext;
use crate::SearchOption;
use crate::SearchOptions;
use crate::SearchSource;
use crate::ToggleRegex;
use crate::ToggleReplace;
use crate::ToggleWholeWord;
use crate::highlight_query_as_regex;
use crate::search_bar::ActionButtonState;
use crate::search_bar::HistoryNavigationDirection;
use crate::search_bar::render_local_action_button;
use crate::search_bar::render_text_input;
use crate::search_bar::should_navigate_history;

actions!(
    project_search,
    [
        /// Searches in a new project search tab.
        pub SearchInNew,
        /// Toggles focus between the search bar and the search results.
        pub ToggleFocus,
        /// Toggles the search filters panel.
        pub ToggleFilters,
        /// Runs the current search again, to pick up changes made on disk.
        pub Refresh,
        /// Toggles collapse/expand state of all search result excerpts.
        pub ToggleAllSearchResults,
        /// Open a text picker showing the current result in a modal.
        pub OpenTextFinder
    ]
);

fn split_glob_patterns(text: &str) -> Vec<&str> {
    let mut patterns = Vec::new();
    let mut pattern_start = 0;
    let mut brace_depth: usize = 0;
    let mut escaped = false;

    for (index, character) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            ',' if brace_depth == 0 => {
                patterns.push(&text[pattern_start..index]);
                pattern_start = index + 1;
            }
            _ => {}
        }
    }
    patterns.push(&text[pattern_start..]);
    patterns
}

#[derive(Default)]
struct ActiveSettings(FxHashMap<WeakEntity<Project>, ProjectSearchSettings>);

impl Global for ActiveSettings {}

pub(crate) fn init(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
    cx.set_global(ActiveSettings::default());
    register_workspace_action(workspace_actions, move |search_bar, _: &Deploy, window, cx| {
        search_bar.focus_search(window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, _: &FocusSearch, window, cx| {
        search_bar.focus_search(window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, _: &ToggleFilters, window, cx| {
        search_bar.toggle_filters(window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, action: &Refresh, window, cx| {
        search_bar.refresh(action, window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, _: &ToggleCaseSensitive, window, cx| {
        search_bar.toggle_search_option(SearchOptions::CASE_SENSITIVE, window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, _: &ToggleWholeWord, window, cx| {
        search_bar.toggle_search_option(SearchOptions::WHOLE_WORD, window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, _: &ToggleRegex, window, cx| {
        search_bar.toggle_search_option(SearchOptions::REGEX, window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, action: &ToggleReplace, window, cx| {
        search_bar.toggle_replace(action, window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, action: &SelectPreviousMatch, window, cx| {
        search_bar.select_prev_match(action, window, cx);
    });
    register_workspace_action(workspace_actions, move |search_bar, action: &SelectNextMatch, window, cx| {
        search_bar.select_next_match(action, window, cx);
    });

    // Only handle search_in_new if there is a search present
    register_workspace_action_for_present_search(workspace_actions, |workspace, action, window, cx| {
        ProjectSearchView::search_in_new(workspace, action, window, cx);
    });

    register_workspace_action_for_present_search(
        workspace_actions,
        |workspace, action: &ToggleAllSearchResults, window, cx| {
            if let Some(search_view) = workspace.active_item(cx).and_then(|item| item.downcast::<ProjectSearchView>()) {
                search_view.update(cx, |search_view, cx| {
                    search_view.toggle_all_search_results(action, window, cx);
                });
            }
        },
    );

    register_workspace_action_for_present_search(workspace_actions, |workspace, _: &menu::Cancel, window, cx| {
        if let Some(project_search_bar) =
            workspace.active_pane().read(cx).toolbar().read(cx).item_of_type::<ProjectSearchBar>()
        {
            project_search_bar.update(cx, |project_search_bar, cx| {
                let search_is_focused = project_search_bar.active_project_search.as_ref().is_some_and(|search_view| {
                    search_view.read(cx).query_editor.read(cx).focus_handle(cx).is_focused(window)
                });
                if search_is_focused {
                    project_search_bar.move_focus_to_results(window, cx);
                } else {
                    project_search_bar.focus_search(window, cx);
                }
            });
        } else {
            cx.propagate();
        }
    });

    // Both on present and dismissed search, we need to unconditionally handle those actions to focus from the editor.
    workspace_actions.register_action(move |workspace, action: &DeploySearch, window, cx| {
        if workspace.has_active_modal(window, cx) && !workspace.hide_modal(window, cx) {
            cx.propagate();
            return;
        }
        ProjectSearchView::deploy_search(workspace, action, window, cx);
        cx.notify();
    });
    workspace_actions.register_action(move |workspace, action: &NewSearch, window, cx| {
        if workspace.has_active_modal(window, cx) && !workspace.hide_modal(window, cx) {
            cx.propagate();
            return;
        }
        ProjectSearchView::new_search(workspace, action, window, cx);
        cx.notify();
    });
    workspace_actions.register_action(move |workspace, action: &NewSearchInDirectory, window, cx| {
        ProjectSearchView::new_search_with_filter(workspace, action.directory.clone(), window, cx);
        cx.notify();
    });
}

const SEARCH_ON_TYPE_DEBOUNCE: Duration = Duration::from_millis(250);

struct ProjectSearch {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    excerpts: Entity<MultiBuffer>,
    pending_search: Option<Task<Option<SearchResults<SearchResult>>>>,
    match_ranges: Vec<Range<Anchor>>,
    active_query: Option<SearchQuery>,
    last_search_query_text: Option<String>,
    search_id: usize,
    search_state: SearchState,
    phase: SearchPhase,
    reuses_excerpts: bool,
    results_refreshed: bool,
    search_history_cursor: SearchHistoryCursor,
    search_included_history_cursor: SearchHistoryCursor,
    search_excluded_history_cursor: SearchHistoryCursor,
    project_search_turning_into_text_finder: Arc<AtomicBool>,
    _excerpts_subscription: Subscription,
    _workspace_subscription: Option<Subscription>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchMode {
    Manual,
    OnType,
    Refresh,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SearchSignature {
    query: String,
    included_files: String,
    excluded_files: String,
    options: SearchOptions,
    filters_enabled: bool,
    included_opened_only: bool,
    opened_buffers: Option<Vec<EntityId>>,
}

/// Tracks how the current results were produced, so the view knows whether to preserve the
/// user's scroll/selection (mid-typing) or jump to the first match (confirmed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SearchPhase {
    #[default]
    Idle,
    /// A search-on-type run whose results the user has not confirmed yet.
    Typing,
    /// A manual search, or an on-type search the user confirmed with Enter.
    Confirmed,
}

/// What `enter` in a search input does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EnterAction {
    /// The inputs changed since the last search, or it found nothing: search.
    Search,
    /// Results came in while typing: confirm them and scroll to the selected match.
    Reveal,
    /// The search for these inputs is still running with the previous results on screen:
    /// confirm it, and its first match is revealed when it arrives.
    Confirm,
    Next,
}

/// `searched` is whether the current inputs are the ones the last search ran with, `stale` whether
/// that search has yet to replace the previous results.
const fn enter_action(searched: bool, stale: bool, has_matches: bool, phase: SearchPhase) -> EnterAction {
    if searched && stale {
        return EnterAction::Confirm;
    }
    match phase {
        SearchPhase::Typing if searched && has_matches => EnterAction::Reveal,
        SearchPhase::Confirmed if searched && has_matches => EnterAction::Next,
        SearchPhase::Idle | SearchPhase::Typing | SearchPhase::Confirmed => EnterAction::Search,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SearchState {
    #[default]
    Idle,
    Running {
        activity: SearchActivity,
        previous_completion: Option<SearchCompletion>,
    },
    Completed(SearchCompletion),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchActivity {
    Searching,
    WaitingForScan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchCompletion {
    NoResults,
    Results { limit_reached: bool },
}

impl SearchState {
    const fn completion(self) -> Option<SearchCompletion> {
        match self {
            SearchState::Idle => None,
            SearchState::Running { previous_completion, .. } => previous_completion,
            SearchState::Completed(completion) => Some(completion),
        }
    }

    fn no_results_so_far(self) -> bool {
        self.completion() == Some(SearchCompletion::NoResults)
    }

    const fn limit_reached(self) -> bool {
        matches!(self.completion(), Some(SearchCompletion::Results { limit_reached: true }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum InputPanel {
    Query,
    Replacement,
    Exclude,
    Include,
}

pub struct ProjectSearchView {
    workspace: WeakEntity<Workspace>,
    focus_handle: FocusHandle,
    entity: Entity<ProjectSearch>,
    query_editor: Entity<Editor>,
    replacement_editor: Entity<Editor>,
    results_editor: Entity<Editor>,
    search_options: SearchOptions,
    panels_with_errors: FxHashMap<InputPanel, String>,
    active_match_index: Option<usize>,
    search_id: usize,
    included_files_editor: Entity<Editor>,
    excluded_files_editor: Entity<Editor>,
    filters_enabled: bool,
    replace_enabled: bool,
    pending_replace_all: bool,
    pending_replace_next: bool,
    included_opened_only: bool,
    debounced_search: Option<Task<()>>,
    last_search_signature: Option<SearchSignature>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Debug, Clone)]
struct ProjectSearchSettings {
    search_options: SearchOptions,
    filters_enabled: bool,
}

pub struct ProjectSearchBar {
    active_project_search: Option<Entity<ProjectSearchView>>,
    subscription: Option<Subscription>,
}

impl ProjectSearch {
    fn new(project: Entity<Project>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let excerpts = cx.new(|_| MultiBuffer::new(language::Capability::ReadWrite));
        let excerpts_subscription = Self::subscribe_to_excerpts(&excerpts, cx);
        let workspace_subscription = Self::subscribe_to_workspace(&workspace, cx);

        Self {
            project,
            workspace,
            excerpts,
            pending_search: Option::default(),
            match_ranges: Vec::default(),
            active_query: None,
            last_search_query_text: None,
            search_id: 0,
            search_state: SearchState::Idle,
            phase: SearchPhase::Idle,
            reuses_excerpts: false,
            results_refreshed: true,
            search_history_cursor: SearchHistoryCursor::default(),
            search_included_history_cursor: SearchHistoryCursor::default(),
            search_excluded_history_cursor: SearchHistoryCursor::default(),
            project_search_turning_into_text_finder: Arc::new(AtomicBool::new(false)),
            _excerpts_subscription: excerpts_subscription,
            _workspace_subscription: workspace_subscription,
        }
    }

    fn subscribe_to_excerpts(excerpts: &Entity<MultiBuffer>, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe(excerpts, |this, _, event, cx| {
            if matches!(event, multi_buffer::Event::FileHandleChanged) {
                this.remove_deleted_buffers(cx);
            }
        })
    }

    fn subscribe_to_workspace(workspace: &WeakEntity<Workspace>, cx: &mut Context<Self>) -> Option<Subscription> {
        workspace.upgrade().map(|workspace| {
            cx.subscribe(&workspace, |this, _, event, cx| {
                if matches!(event, workspace::Event::ItemRemoved { .. }) {
                    this.remove_closed_untitled_buffers(cx);
                }
            })
        })
    }

    fn remove_deleted_buffers(&mut self, cx: &mut Context<Self>) {
        self.remove_stale_buffers(None, cx);
    }

    fn remove_closed_untitled_buffers(&mut self, cx: &mut Context<Self>) {
        self.remove_stale_buffers(self.workspace.upgrade().as_ref(), cx);
    }

    fn remove_stale_buffers(&mut self, workspace: Option<&Entity<Workspace>>, cx: &mut Context<Self>) {
        let stale_buffer_ids = self
            .excerpts
            .read(cx)
            .all_buffers_iter()
            .filter(|buffer| is_buffer_stale(workspace, buffer, cx))
            .map(|buffer| buffer.read(cx).buffer_id())
            .collect::<Vec<_>>();

        if stale_buffer_ids.is_empty() {
            return;
        }

        let snapshot = self.excerpts.update(cx, |excerpts, cx| {
            for buffer_id in stale_buffer_ids {
                excerpts.remove_excerpts_for_buffer(buffer_id, cx);
            }
            excerpts.snapshot(cx)
        });

        if self.pending_search.is_none() {
            self.match_ranges.retain(|range| snapshot.anchor_to_buffer_anchor(range.start).is_some());
        }

        cx.notify();
    }

    const fn cursor(&self, kind: SearchInputKind) -> &SearchHistoryCursor {
        match kind {
            SearchInputKind::Query => &self.search_history_cursor,
            SearchInputKind::Include => &self.search_included_history_cursor,
            SearchInputKind::Exclude => &self.search_excluded_history_cursor,
        }
    }
    const fn cursor_mut(&mut self, kind: SearchInputKind) -> &mut SearchHistoryCursor {
        match kind {
            SearchInputKind::Query => &mut self.search_history_cursor,
            SearchInputKind::Include => &mut self.search_included_history_cursor,
            SearchInputKind::Exclude => &mut self.search_excluded_history_cursor,
        }
    }

    fn search(&mut self, query: SearchQuery, mode: SearchMode, retains_verdict: bool, cx: &mut Context<Self>) {
        let project_search_turning_into_text_finder = Arc::clone(&self.project_search_turning_into_text_finder);
        let search = self.project.update(cx, |project, cx| project.search(query.clone(), cx));
        self.last_search_query_text = Some(query.as_str().to_owned());
        self.search_id += 1;
        self.active_query = Some(query);
        match mode {
            SearchMode::Manual => {
                self.record_search_history(cx);
                self.phase = SearchPhase::Confirmed;
            }
            SearchMode::Refresh if self.phase == SearchPhase::Confirmed => {}
            SearchMode::OnType | SearchMode::Refresh => self.phase = SearchPhase::Typing,
        }
        self.reuses_excerpts = true;
        self.results_refreshed = false;
        self.search_state = SearchState::Running {
            activity: SearchActivity::Searching,
            previous_completion: if retains_verdict { self.search_state.completion() } else { None },
        };
        self.pending_search = Some(cx.spawn(async move |project_search, cx| {
            consume_search_stream(project_search, search, project_search_turning_into_text_finder, cx).await
        }));
        cx.notify();
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.pending_search = None;
        self.match_ranges.clear();
        self.excerpts.update(cx, MultiBuffer::clear);
        self.search_state = SearchState::Idle;
        self.phase = SearchPhase::Idle;
        self.reuses_excerpts = false;
        self.results_refreshed = true;
        self.active_query = None;
        self.last_search_query_text = None;
        cx.notify();
    }

    fn record_search_history(&mut self, cx: &mut Context<Self>) {
        let Some(query) = self.active_query.clone() else {
            return;
        };
        self.project.update(cx, |project, _| {
            project
                .search_history_mut(SearchInputKind::Query)
                .add(&mut self.search_history_cursor, query.as_str().to_owned());
            let included = query.as_inner().files_to_include().sources().join(",");
            if !included.is_empty() {
                project
                    .search_history_mut(SearchInputKind::Include)
                    .add(&mut self.search_included_history_cursor, included);
            }
            let excluded = query.as_inner().files_to_exclude().sources().join(",");
            if !excluded.is_empty() {
                project
                    .search_history_mut(SearchInputKind::Exclude)
                    .add(&mut self.search_excluded_history_cursor, excluded);
            }
        });
    }

    // At the point this is called the multibuffer has already been filled with
    // plundered results from the text finder
    fn hook_up_ongoing_search(&mut self, search_results: SearchResults<SearchResult>, cx: &mut Context<Self>) {
        let project_search_turning_into_text_finder = Arc::clone(&self.project_search_turning_into_text_finder);

        self.reuses_excerpts = false;
        self.results_refreshed = true;
        self.pending_search = Some(cx.spawn(async move |project_search, cx| {
            consume_search_stream(project_search, search_results, project_search_turning_into_text_finder, cx).await
        }));
        cx.notify();
    }
}

/// Drain a search result stream into the project search's multibuffer.
///
/// When the model is set to reuse excerpts, the previous matches are kept grouped by path and
/// edited in place as the (PathKey-sorted) results stream in: unchanged files keep their excerpts
/// and highlights, replaced files are updated, and files that stopped matching are pruned. The
/// model's `match_ranges` is refreshed per chunk from that grouping, so highlights track the
/// results as they arrive instead of blinking in only once the stream finishes.
async fn consume_search_stream(
    project_search: WeakEntity<ProjectSearch>,
    search_results: SearchResults<SearchResult>,
    project_search_turning_into_text_finder: Arc<AtomicBool>,
    cx: &mut AsyncApp,
) -> Option<SearchResults<SearchResult>> {
    let reuse_excerpts = project_search.read_with(cx, |project_search, _| project_search.reuses_excerpts).ok()?;
    // Note: is cancel safe
    let mut matches = pin!(search_results.rx.clone().ready_chunks(1024));

    let mut limit_reached = false;
    let mut reused_results =
        if reuse_excerpts { Some(project_search.read_with(cx, ReusedResults::new).ok()?) } else { None };
    while let Some(results) = matches.next().await {
        let (buffers_with_ranges, has_reached_limit, search_activity) = cx
            .background_executor()
            .spawn(async move {
                let mut limit_reached = false;
                let mut search_activity = None;
                let mut buffers_with_ranges = Vec::with_capacity(results.len());
                for result in results {
                    match result {
                        SearchResult::Buffer { buffer, ranges } => {
                            buffers_with_ranges.push((buffer, ranges));
                        }
                        SearchResult::LimitReached => {
                            limit_reached = true;
                        }
                        SearchResult::WaitingForScan => {
                            search_activity = Some(SearchActivity::WaitingForScan);
                        }
                        SearchResult::Searching => {
                            search_activity = Some(SearchActivity::Searching);
                        }
                    }
                }
                (buffers_with_ranges, limit_reached, search_activity)
            })
            .await;
        limit_reached |= has_reached_limit;
        if let Some(search_activity) = search_activity {
            project_search
                .update(cx, |project_search, cx| {
                    project_search.search_state = SearchState::Running {
                        activity: search_activity,
                        previous_completion: project_search.search_state.completion(),
                    };
                    cx.notify();
                })
                .ok()?;
        }

        if let Some(reused_results) = &mut reused_results {
            apply_reused_chunk(&project_search, buffers_with_ranges, reused_results, cx).await?;
        } else {
            let mut new_ranges = project_search
                .update(cx, |project_search, cx| {
                    project_search.excerpts.update(cx, |excerpts, cx| {
                        buffers_with_ranges
                            .into_iter()
                            .map(|(buffer, ranges)| {
                                let new_ranges = excerpts.set_anchored_excerpts_for_path(
                                    PathKey::for_buffer(&buffer, cx),
                                    buffer.clone(),
                                    ranges,
                                    EXCERPT_CONTEXT_LINES,
                                    cx,
                                );
                                async move { (buffer, new_ranges.await) }
                            })
                            .collect::<FuturesOrdered<_>>()
                    })
                })
                .ok()?;
            while let Some((buffer, new_ranges)) = new_ranges.next().await {
                // `new_ranges.next().await` likely never gets hit while still pending so `async_task`
                // will not reschedule, starving other front end tasks, insert a yield point for that here
                async_macos::yield_now().await;
                project_search
                    .update(cx, |project_search, cx| {
                        let workspace = project_search.workspace.upgrade();
                        if is_buffer_stale(workspace.as_ref(), &buffer, cx) {
                            let buffer_id = buffer.read(cx).buffer_id();
                            project_search
                                .excerpts
                                .update(cx, |excerpts, cx| excerpts.remove_excerpts_for_buffer(buffer_id, cx));
                        } else {
                            project_search.match_ranges.extend(new_ranges);
                        }
                        cx.notify();
                    })
                    .ok()?;
            }
        }

        // We do not want to end the task before all the results taken
        // from the mpsc rx are in
        if project_search_turning_into_text_finder.load(Ordering::Relaxed) {
            break;
        }
    }

    if project_search_turning_into_text_finder.load(Ordering::Relaxed) {
        project_search_turning_into_text_finder.store(false, Ordering::Relaxed); // reset
        if let Some(reused_results) = reused_results {
            project_search
                .update(cx, |project_search, cx| {
                    reused_results.finish(project_search, cx);
                    cx.notify();
                })
                .ok()?;
        }
        return Some(search_results);
    }

    project_search
        .update(cx, |project_search, cx| {
            if let Some(reused_results) = reused_results {
                reused_results.finish(project_search, cx);
            }
            project_search.search_state = if project_search.match_ranges.is_empty() {
                SearchState::Completed(SearchCompletion::NoResults)
            } else {
                SearchState::Completed(SearchCompletion::Results { limit_reached })
            };
            project_search.pending_search.take();
            cx.notify();
        })
        .ok()?;

    None
}

struct ReusedResults {
    previous_groups: Peekable<IntoIter<(PathKey, Range<usize>)>>,
    previous_ranges: Vec<Range<Anchor>>,
    suffix_start: usize,
    confirmed_ranges: Vec<Range<Anchor>>,
    last_seen_path: Option<PathKey>,
    reported_out_of_order: bool,
}

impl ReusedResults {
    fn new(project_search: &ProjectSearch, cx: &App) -> Self {
        let previous_ranges = project_search.match_ranges.clone();
        let previous_groups =
            project_search.excerpts.read(cx).ranges_grouped_by_excerpt_path(&previous_ranges).into_iter().peekable();
        Self {
            previous_groups,
            previous_ranges,
            suffix_start: 0,
            confirmed_ranges: Vec::new(),
            last_seen_path: None,
            reported_out_of_order: false,
        }
    }

    fn prune_stale_paths_before(
        &mut self,
        path_key: Option<&PathKey>,
        excerpts: &mut MultiBuffer,
        cx: &mut Context<MultiBuffer>,
    ) -> bool {
        let mut stale_paths = Vec::new();
        while let Some((stale_path, span)) =
            self.previous_groups.next_if(|(previous_path, _)| path_key.is_none_or(|path| previous_path < path))
        {
            stale_paths.push(stale_path);
            self.suffix_start = span.end;
        }
        if stale_paths.is_empty() {
            return false;
        }
        excerpts.remove_excerpts_for_paths(stale_paths, cx);
        true
    }

    fn previous_ranges_for(&mut self, path_key: &PathKey) -> Option<Range<usize>> {
        let (_, span) = self.previous_groups.next_if(|(previous_path, _)| previous_path == path_key)?;
        self.suffix_start = span.end;
        Some(span)
    }

    fn current_match_ranges(&self) -> Vec<Range<Anchor>> {
        let suffix = self.previous_ranges.get(self.suffix_start..).unwrap_or(&[]);
        let mut match_ranges = Vec::with_capacity(self.confirmed_ranges.len() + suffix.len());
        match_ranges.extend_from_slice(&self.confirmed_ranges);
        match_ranges.extend_from_slice(suffix);
        match_ranges
    }

    fn finish(mut self, project_search: &mut ProjectSearch, cx: &mut Context<ProjectSearch>) {
        project_search.excerpts.update(cx, |excerpts, cx| {
            self.prune_stale_paths_before(None, excerpts, cx);
        });
        project_search.match_ranges = self.confirmed_ranges;
    }
}

async fn apply_reused_chunk(
    project_search: &WeakEntity<ProjectSearch>,
    buffers_with_ranges: Vec<(Entity<Buffer>, Vec<Range<text::Anchor>>)>,
    reused_results: &mut ReusedResults,
    cx: &mut AsyncApp,
) -> Option<()> {
    const FOREGROUND_BATCH_SIZE: usize = 64;
    let buffers_with_ranges =
        buffers_with_ranges.into_iter().filter(|(_, ranges)| !ranges.is_empty()).collect::<Vec<_>>();
    if buffers_with_ranges.is_empty() {
        return Some(());
    }
    let (context_line_count, chunk) = project_search
        .read_with(cx, |_, cx| {
            (
                EXCERPT_CONTEXT_LINES,
                buffers_with_ranges
                    .into_iter()
                    .map(|(buffer, ranges)| {
                        let path_key = PathKey::for_buffer(&buffer, cx);
                        let buffer_snapshot = buffer.read(cx).snapshot();
                        (path_key, buffer, buffer_snapshot, ranges)
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .ok()?;
    let chunk = cx
        .background_spawn(async move {
            chunk
                .into_iter()
                .map(|(path_key, buffer, buffer_snapshot, ranges)| {
                    let point_ranges = ranges.iter().map(|range| range.to_point(&buffer_snapshot));
                    let excerpt_ranges =
                        multi_buffer::build_excerpt_ranges(point_ranges, context_line_count, &buffer_snapshot);
                    (path_key, buffer, buffer_snapshot, excerpt_ranges, ranges)
                })
                .collect::<Vec<_>>()
        })
        .await;
    let mut chunk = chunk.into_iter().peekable();
    let mut chunk_changed = false;
    while chunk.peek().is_some() {
        let batch = chunk.by_ref().take(FOREGROUND_BATCH_SIZE).collect::<Vec<_>>();
        let batch_changed = project_search
            .update(cx, |project_search, cx| {
                let workspace = project_search.workspace.upgrade();
                let batch_changed = project_search.excerpts.update(cx, |excerpts, cx| {
                    let mut batch_changed = false;
                    let mut applied = Vec::with_capacity(batch.len());
                    for (path_key, buffer, buffer_snapshot, excerpt_ranges, ranges) in batch {
                        let in_order = reused_results.last_seen_path.as_ref().is_none_or(|last| *last < path_key);
                        if in_order {
                            reused_results.last_seen_path = Some(path_key.clone());
                            batch_changed |= reused_results.prune_stale_paths_before(Some(&path_key), excerpts, cx);
                        } else if !reused_results.reported_out_of_order {
                            reused_results.reported_out_of_order = true;
                            log::warn!(
                                "search results should arrive PathKey-sorted, one result per \
                                 buffer; updating {path_key:?} without reusing its excerpts"
                            );
                        }
                        let previous_span = if in_order { reused_results.previous_ranges_for(&path_key) } else { None };
                        if is_buffer_stale(workspace.as_ref(), &buffer, cx) {
                            excerpts.remove_excerpts_for_paths(vec![path_key], cx);
                            batch_changed |= previous_span.is_some();
                            continue;
                        }
                        excerpts.set_excerpt_ranges_for_path(path_key, buffer, &buffer_snapshot, excerpt_ranges, cx);
                        applied.push((previous_span, ranges, in_order));
                    }
                    let snapshot = excerpts.snapshot(cx);
                    for (previous_span, ranges, in_order) in applied {
                        let anchor_ranges = ranges
                            .into_iter()
                            .filter_map(|range| snapshot.anchor_range_in_buffer(range))
                            .collect::<Vec<_>>();
                        batch_changed |= previous_span.is_none_or(|span| {
                            reused_results.previous_ranges.get(span) != Some(anchor_ranges.as_slice())
                        });
                        if in_order {
                            reused_results.confirmed_ranges.extend(anchor_ranges);
                        } else if let Some(first) = anchor_ranges.first() {
                            let buffer_id = first.start.buffer_id();
                            reused_results.confirmed_ranges.retain(|range| range.start.buffer_id() != buffer_id);
                            let insert_at = reused_results
                                .confirmed_ranges
                                .partition_point(|range| range.start.cmp(&first.start, &snapshot).is_lt());
                            reused_results.confirmed_ranges.splice(insert_at..insert_at, anchor_ranges);
                        }
                    }
                    batch_changed
                });
                if batch_changed {
                    project_search.match_ranges = reused_results.current_match_ranges();
                    cx.notify();
                }
                batch_changed
            })
            .ok()?;
        chunk_changed |= batch_changed;
        async_macos::yield_now().await;
    }
    project_search
        .update(cx, |project_search, cx| {
            let newly_refreshed = !mem::replace(&mut project_search.results_refreshed, true);
            if chunk_changed || newly_refreshed {
                cx.notify();
            }
        })
        .ok()?;
    Some(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewEvent {
    UpdateTab,
    Activate,
    EditorEvent(EditorEvent),
    Dismiss,
}

impl EventEmitter<ViewEvent> for ProjectSearchView {}

fn render_landing_action_button<A: Action>(
    id: &'static str,
    label: &'static str,
    icon: SvgIcon,
    action: &'static A,
    focus_handle: FocusHandle,
    cx: &Context<ProjectSearchView>,
    handler: fn(&mut ProjectSearchView, &A, &mut Window, &mut Context<ProjectSearchView>),
) -> impl IntoElement {
    Button::new(id, label)
        .start_icon(Icon::new(icon).size(IconSize::Small))
        .key_binding(KeyBinding::for_action_in(action, &focus_handle, cx))
        .on_click({
            let focus_handle = focus_handle.clone();
            cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&focus_handle, cx);
                handler(this, action, window, cx);
            })
        })
}

static PROJECT_SEARCH_VIEW_ACTIONS: std::sync::LazyLock<gpui::ActionTable<ProjectSearchView>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<ProjectSearchView>::default();
        t.add(ProjectSearchView::open_text_finder);
        t
    });

impl Render for ProjectSearchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut key_context = KeyContext::default();
        key_context.add("ProjectSearchView");

        if self.has_matches() {
            div()
                .key_context(key_context)
                .action_table(&cx.entity(), &PROJECT_SEARCH_VIEW_ACTIONS)
                .flex_1()
                .size_full()
                .track_focus(&self.focus_handle(cx))
                .child(self.results_editor.clone())
        } else {
            let model = self.entity.read(cx);

            let heading_text = match model.search_state {
                SearchState::Running { .. } if model.search_state.no_results_so_far() => "No Results",
                SearchState::Running { activity: SearchActivity::WaitingForScan, .. } => "Loading project…",
                SearchState::Running { activity: SearchActivity::Searching, .. } => "Searching…",
                SearchState::Completed(SearchCompletion::NoResults) => "No Results",
                SearchState::Idle | SearchState::Completed(..) => "Search All Files",
            };

            let heading_text = div().justify_center().child(Label::new(heading_text).size(LabelSize::Large));

            let page_content: Option<AnyElement> = match model.search_state {
                SearchState::Idle => Some(self.landing_text_minor(cx).into_any_element()),
                SearchState::Running { .. } | SearchState::Completed(..) if model.search_state.no_results_so_far() => {
                    Some(
                        Label::new("No results found in this project for the provided query")
                            .size(LabelSize::Small)
                            .into_any_element(),
                    )
                }
                SearchState::Running { .. } | SearchState::Completed(..) => None,
            };

            let page_content = page_content.map(|text| div().child(text));

            h_flex()
                .key_context(key_context)
                .action_table(&cx.entity(), &PROJECT_SEARCH_VIEW_ACTIONS)
                .size_full()
                .items_center()
                .justify_center()
                .overflow_hidden()
                .bg(theme::theme().colors().editor_background)
                .track_focus(&self.focus_handle(cx))
                .child(
                    v_flex()
                        .id("project-search-landing-page")
                        .overflow_y_scroll()
                        .gap_1()
                        .child(heading_text)
                        .children(page_content),
                )
        }
    }
}

impl Focusable for ProjectSearchView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for ProjectSearchView {
    type Event = ViewEvent;
    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        let query_text = self.query_editor.read(cx).text(cx);

        query_text.is_empty().not().then(|| query_text.into()).or_else(|| Some("Project Search".into()))
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        _: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.results_editor.clone().into())
        } else {
            None
        }
    }
    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.results_editor.clone()))
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.results_editor.update(cx, |editor, cx| editor.deactivated(window, cx));
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(icons::MAGNIFYING_GLASS))
    }

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        let last_query: Option<SharedString> = self.entity.read(cx).last_search_query_text.as_ref().map(|query| {
            let query = query.replace('\n', "");
            let query_text = util::truncate_and_trailoff(&query, MAX_TAB_TITLE_LEN);
            query_text.into()
        });

        last_query.filter(|query| !query.is_empty()).unwrap_or_else(|| "Project Search".into())
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem)) {
        self.results_editor.for_each_project_item(cx, f);
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.results_editor.read(cx).active_project_path(cx)
    }

    fn can_save(&self, _: &App) -> bool {
        true
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.results_editor.read(cx).is_dirty(cx)
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.results_editor.read(cx).has_conflict(cx)
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        self.results_editor.update(cx, |editor, cx| editor.save(options, project, window, cx))
    }

    fn save_as(
        &mut self,
        _: Entity<Project>,
        _: ProjectPath,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        unreachable!("save_as should not have been called")
    }

    fn reload(
        &mut self,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        self.results_editor.update(cx, |editor, cx| editor.reload(project, window, cx))
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        self.results_editor.update(cx, |editor, cx| editor.added_to_workspace(workspace, window, cx));
    }

    fn set_nav_history(&mut self, nav_history: ItemNavHistory, _: &mut Window, cx: &mut Context<Self>) {
        self.results_editor.update(cx, |editor, _| {
            editor.set_nav_history(Some(nav_history));
        });
    }

    fn navigate(&mut self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.results_editor.update(cx, |editor, cx| editor.navigate(data, window, cx))
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        match event {
            ViewEvent::UpdateTab => {
                f(ItemEvent::UpdateActivePath);
                f(ItemEvent::UpdateTab);
            }
            ViewEvent::EditorEvent(editor_event) => {
                Editor::to_item_events(editor_event, f);
            }
            ViewEvent::Dismiss => f(ItemEvent::CloseItem),
            ViewEvent::Activate => {}
        }
    }
}

impl ProjectSearchView {
    pub fn get_matches(&self, cx: &App) -> Vec<Range<Anchor>> {
        self.entity.read(cx).match_ranges.clone()
    }

    fn open_text_finder(&mut self, _: &OpenTextFinder, window: &mut Window, cx: &mut Context<Self>) {
        TextFinder::open_from_project_search(cx.entity(), window, cx).detach();
    }

    fn toggle_replace(&mut self, _: &ToggleReplace, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_enabled = !self.replace_enabled;
        let editor_to_focus = if self.replace_enabled {
            self.replacement_editor.focus_handle(cx)
        } else {
            self.query_editor.focus_handle(cx)
        };
        window.focus(&editor_to_focus, cx);
        cx.notify();
    }

    fn toggle_filters_ui(&mut self, _: &ToggleFilters, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_filters(cx);
        self.included_files_editor.update(cx, |_, cx| cx.notify());
        self.excluded_files_editor.update(cx, |_, cx| cx.notify());
        if self.entity.read(cx).active_query.is_some() && !self.is_dirty(cx) {
            self.search(SearchMode::Refresh, cx);
        }
        window.refresh();
        cx.notify();
    }

    fn toggle_search_option_ui(&mut self, option: SearchOptions, cx: &mut Context<Self>) {
        self.toggle_search_option(option, cx);
        cx.notify();
    }

    fn toggle_filters(&mut self, cx: &mut Context<Self>) {
        self.filters_enabled = !self.filters_enabled;
        ActiveSettings::update_global(cx, |settings, cx| {
            settings.0.insert(self.entity.read(cx).project.downgrade(), self.current_settings());
        });
    }

    const fn current_settings(&self) -> ProjectSearchSettings {
        ProjectSearchSettings { search_options: self.search_options, filters_enabled: self.filters_enabled }
    }

    fn set_search_option_enabled(&mut self, option: SearchOptions, enabled: bool, cx: &mut Context<Self>) {
        if self.search_options.contains(option) != enabled {
            self.toggle_search_option(option, cx);
        }
    }

    fn toggle_search_option(&mut self, option: SearchOptions, cx: &mut Context<Self>) {
        self.search_options.toggle(option);
        ActiveSettings::update_global(cx, |settings, cx| {
            settings.0.insert(self.entity.read(cx).project.downgrade(), self.current_settings());
        });
        self.adjust_query_regex_language(cx);
    }

    const fn toggle_opened_only(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.included_opened_only = !self.included_opened_only;
    }

    fn replacement(&self, cx: &App) -> String {
        self.replacement_editor.read(cx).text(cx)
    }

    fn replace_next(&mut self, _: &ReplaceNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.entity.read(cx).pending_search.is_some() {
            self.pending_replace_next = self.entity.read(cx).phase == SearchPhase::Confirmed;
            return;
        }
        self.pending_replace_next = false;
        if let Some(last_search_query_text) = &self.entity.read(cx).last_search_query_text
            && self.query_editor.read(cx).text(cx) != *last_search_query_text
        {
            // search query has changed, restart search and bail
            self.search(SearchMode::Manual, cx);
            return;
        }
        if self.entity.read(cx).match_ranges.is_empty() {
            return;
        }
        let Some(active_index) = self.active_match_index else {
            return;
        };

        let query = self.entity.read(cx).active_query.clone();
        if let Some(query) = query {
            self.confirm_active_search(cx);
            let query = query.with_replacement(self.replacement(cx));

            let mat = self.entity.read(cx).match_ranges.get(active_index).cloned();
            self.results_editor.update(cx, |editor, cx| {
                if let Some(mat) = mat.as_ref() {
                    editor.replace(mat, &query, SearchToken::default(), window, cx);
                }
            });
            self.select_match(Direction::Next, window, cx);
        }
    }

    fn replace_all(&mut self, _: &ReplaceAll, window: &mut Window, cx: &mut Context<Self>) {
        if self.entity.read(cx).pending_search.is_some() {
            self.pending_replace_all = self.entity.read(cx).phase == SearchPhase::Confirmed;
            return;
        }
        let query_text = self.query_editor.read(cx).text(cx);
        let query_is_stale = self.entity.read(cx).last_search_query_text.as_deref() != Some(query_text.as_str());
        if query_is_stale {
            self.search(SearchMode::Manual, cx);
            self.pending_replace_all = self.entity.read(cx).pending_search.is_some();
            return;
        }
        self.pending_replace_all = false;
        if self.active_match_index.is_none() {
            return;
        }
        let Some(query) = self.entity.read(cx).active_query.as_ref() else {
            return;
        };
        let query = query.clone().with_replacement(self.replacement(cx));
        self.confirm_active_search(cx);

        let match_ranges = self.entity.update(cx, |model, _| mem::take(&mut model.match_ranges));
        if match_ranges.is_empty() {
            return;
        }

        self.results_editor.update(cx, |editor, cx| {
            editor.replace_all(&mut match_ranges.iter(), &query, SearchToken::default(), window, cx);
        });

        self.entity.update(cx, |model, _cx| {
            model.match_ranges = match_ranges;
        });
    }

    fn toggle_all_search_results(&self, _: &ToggleAllSearchResults, window: &mut Window, cx: &mut Context<Self>) {
        self.update_results_visibility(window, cx);
    }

    fn update_results_visibility(&self, window: &mut Window, cx: &mut Context<Self>) {
        let all_folded = self.results_editor.read(cx).are_all_buffers_folded(cx);
        self.results_editor.update(cx, |editor, cx| {
            if all_folded {
                editor.unfold_all(&UnfoldAll, window, cx);
            } else {
                editor.fold_all(&FoldAll, window, cx);
            }
        });
        cx.notify();
    }

    fn new(
        workspace: WeakEntity<Workspace>,
        entity: Entity<ProjectSearch>,
        window: &mut Window,
        cx: &mut Context<Self>,
        settings: Option<ProjectSearchSettings>,
    ) -> Self {
        let project;
        let excerpts;
        let mut replacement_text = None;
        let mut query_text = String::new();
        let mut subscriptions = Vec::new();

        // Read in settings if available
        let (mut options, filters_enabled) = if let Some(settings) = settings {
            (settings.search_options, settings.filters_enabled)
        } else {
            let search_options = SearchOptions::NONE;
            (search_options, false)
        };

        {
            let entity = entity.read(cx);
            project = entity.project.clone();
            excerpts = entity.excerpts.clone();
            if let Some(active_query) = entity.active_query.as_ref() {
                active_query.as_str().clone_into(&mut query_text);
                replacement_text = active_query.replacement().map(ToOwned::to_owned);
                options = SearchOptions::from_query(active_query);
            }
        }
        subscriptions.push(cx.observe_in(&entity, window, |this, _, window, cx| this.entity_changed(window, cx)));

        let query_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Search all files…", window, cx);
            editor.set_use_autoclose(false);
            editor.set_use_selection_highlight(false);
            editor.set_text(query_text, window, cx);
            editor
        });
        // Subscribe to query_editor in order to reraise editor events for workspace item activation purposes
        subscriptions.push(cx.subscribe_in(&query_editor, window, |this, _, event: &EditorEvent, window, cx| {
            if let EditorEvent::Edited { .. } = event
                && !this.is_dirty(cx)
            {
                if this.query_editor.read(cx).is_empty(cx) {
                    this.debounced_search = Some(cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(SEARCH_ON_TYPE_DEBOUNCE).await;
                        this.update_in(cx, |this, window, cx| {
                            if this.query_editor.read(cx).is_empty(cx) && !this.is_dirty(cx) {
                                this.last_search_signature = None;
                                this.pending_replace_next = false;
                                this.pending_replace_all = false;
                                if this.panels_with_errors.remove(&InputPanel::Query).is_some() {
                                    cx.notify();
                                }
                                this.entity.update(cx, ProjectSearch::clear);
                                this.results_editor.update(cx, |editor, cx| {
                                    editor.scroll(Point::default(), window, cx);
                                });
                            }
                        })
                        .ok();
                    }));
                } else {
                    this.schedule_search_on_type(cx);
                }
            }
            cx.emit(ViewEvent::EditorEvent(event.clone()));
        }));
        let replacement_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(REPLACE_PLACEHOLDER, window, cx);
            if let Some(text) = replacement_text {
                editor.set_text(text, window, cx);
            }
            editor
        });
        let results_editor = cx.new(|cx| {
            let mut editor = Editor::for_multibuffer(excerpts, Some(project.clone()), window, cx);
            editor.set_searchable(false);
            editor.set_in_project_search(true);
            editor
        });
        subscriptions.push(cx.observe(&results_editor, |_, _, cx| cx.emit(ViewEvent::UpdateTab)));
        subscriptions.push(cx.on_focus(&results_editor.focus_handle(cx), window, |this, _, cx| {
            this.confirm_active_search(cx);
        }));

        subscriptions.push(cx.subscribe(&results_editor, |this, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::SelectionsChanged { .. }) {
                this.update_match_index(cx);
            }
            // Reraise editor events for workspace item activation purposes
            cx.emit(ViewEvent::EditorEvent(event.clone()));
        }));
        subscriptions.push(cx.subscribe(&results_editor, |_this, _editor, _event: &SearchEvent, cx| cx.notify()));

        let included_files_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(INCLUDE_PLACEHOLDER, window, cx);

            editor
        });
        // Subscribe to include_files_editor in order to reraise editor events for workspace item activation purposes
        subscriptions.push(cx.subscribe(&included_files_editor, |this, _, event: &EditorEvent, cx| {
            this.schedule_search_on_type_for_filter_edit(event, cx);
            cx.emit(ViewEvent::EditorEvent(event.clone()));
        }));

        let excluded_files_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(EXCLUDE_PLACEHOLDER, window, cx);

            editor
        });
        // Subscribe to excluded_files_editor in order to reraise editor events for workspace item activation purposes
        subscriptions.push(cx.subscribe(&excluded_files_editor, |this, _, event: &EditorEvent, cx| {
            this.schedule_search_on_type_for_filter_edit(event, cx);
            cx.emit(ViewEvent::EditorEvent(event.clone()));
        }));

        let focus_handle = cx.focus_handle();
        subscriptions.push(cx.on_focus(&focus_handle, window, |_, window, cx| {
            cx.on_next_frame(window, |this, window, cx| {
                if this.focus_handle.is_focused(window) {
                    if this.has_matches() {
                        this.results_editor.focus_handle(cx).focus(window, cx);
                    } else {
                        this.query_editor.focus_handle(cx).focus(window, cx);
                    }
                }
            });
        }));

        // Check if Worktrees have all been previously indexed
        let mut this = ProjectSearchView {
            workspace,
            focus_handle,
            replacement_editor,
            search_id: entity.read(cx).search_id,
            entity,
            query_editor,
            results_editor,
            search_options: options,
            panels_with_errors: FxHashMap::default(),
            active_match_index: None,
            included_files_editor,
            excluded_files_editor,
            filters_enabled,
            replace_enabled: false,
            pending_replace_all: false,
            pending_replace_next: false,
            included_opened_only: false,
            debounced_search: None,
            last_search_signature: None,
            _subscriptions: subscriptions,
        };

        this.entity_changed(window, cx);
        this.adjust_query_regex_language(cx);
        this
    }

    fn new_search_with_filter(
        workspace: &mut Workspace,
        filter_str: String,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let weak_workspace = cx.entity().downgrade();

        let entity = cx.new(|cx| ProjectSearch::new(workspace.project().clone(), weak_workspace.clone(), cx));
        let search = cx.new(|cx| ProjectSearchView::new(weak_workspace, entity, window, cx, None));
        workspace.add_item_to_active_pane(Box::new(search.clone()), None, true, window, cx);
        search.update(cx, |search, cx| {
            search.included_files_editor.update(cx, |editor, cx| editor.set_text(filter_str, window, cx));
            search.filters_enabled = true;
            search.focus_query_editor(window, cx);
        });
    }

    /// Re-activate the most recently activated search in this pane or the most recent if it has been closed.
    /// If no search exists in the workspace, create a new one.
    fn deploy_search(
        workspace: &mut Workspace,
        action: &DeploySearch,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let existing = workspace.active_pane().read(cx).items().find_map(|item| item.downcast::<ProjectSearchView>());

        Self::existing_or_new_search(workspace, existing, action, window, cx);
    }

    fn search_in_new(workspace: &mut Workspace, _: &SearchInNew, window: &mut Window, cx: &mut Context<Workspace>) {
        if let Some(search_view) = workspace.active_item(cx).and_then(|item| item.downcast::<ProjectSearchView>()) {
            let new_query = search_view.update(cx, |search_view, cx| {
                let open_buffers = search_view.included_opened_only.then(|| search_view.open_buffers(cx, workspace));
                let new_query = search_view.build_search_query(cx, open_buffers);
                if new_query.is_some()
                    && let Some(old_query) = search_view.entity.read(cx).active_query.clone()
                {
                    search_view.query_editor.update(cx, |editor, cx| {
                        editor.set_text(old_query.as_str(), window, cx);
                    });
                    search_view.search_options = SearchOptions::from_query(&old_query);
                    search_view.adjust_query_regex_language(cx);
                }
                new_query
            });
            if let Some(new_query) = new_query {
                let weak_workspace = cx.entity().downgrade();
                let entity = cx.new(|cx| {
                    let mut entity = ProjectSearch::new(workspace.project().clone(), weak_workspace.clone(), cx);
                    entity.search(new_query, SearchMode::Manual, false, cx);
                    entity
                });
                workspace.add_item_to_active_pane(
                    Box::new(cx.new(|cx| ProjectSearchView::new(weak_workspace, entity, window, cx, None))),
                    None,
                    true,
                    window,
                    cx,
                );
            }
        }
    }

    // Add another search tab to the workspace.
    fn new_search(workspace: &mut Workspace, _: &NewSearch, window: &mut Window, cx: &mut Context<Workspace>) {
        Self::existing_or_new_search(workspace, None, &DeploySearch::default(), window, cx);
    }

    fn existing_or_new_search(
        workspace: &mut Workspace,
        existing: Option<Entity<ProjectSearchView>>,
        action: &DeploySearch,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let query_seed = workspace.active_item(cx).and_then(|item| {
            if let Some(buffer_search_query) = buffer_search_query(workspace, item.as_ref(), cx) {
                return Some(QuerySeed::Query(buffer_search_query));
            }

            // A split diff answers `Editor` with its right side; seed from the side last focused.
            let editor = match item.act_as::<SplittableEditor>(cx) {
                Some(split) => split.read(cx).focused_editor().clone(),
                None => item.act_as::<Editor>(cx)?,
            };
            let query = editor.query_suggestion(None, window, cx);
            if query.is_empty() { None } else { Some(QuerySeed::Text(query)) }
        });

        let search = if let Some(existing) = existing {
            workspace.activate_item(&existing, true, true, window, cx);
            existing
        } else {
            let settings = cx.global::<ActiveSettings>().0.get(&workspace.project().downgrade());

            let settings = settings.cloned();

            let weak_workspace = cx.entity().downgrade();

            let project_search =
                cx.new(|cx| ProjectSearch::new(workspace.project().clone(), weak_workspace.clone(), cx));
            let project_search_view =
                cx.new(|cx| ProjectSearchView::new(weak_workspace, project_search, window, cx, settings));

            workspace.add_item_to_active_pane(Box::new(project_search_view.clone()), None, true, window, cx);
            project_search_view
        };

        search.update(cx, |search, cx| {
            search.replace_enabled |= action.replace_enabled;
            if let Some(regex) = action.regex {
                search.set_search_option_enabled(SearchOptions::REGEX, regex, cx);
            }
            if let Some(case_sensitive) = action.case_sensitive {
                search.set_search_option_enabled(SearchOptions::CASE_SENSITIVE, case_sensitive, cx);
            }
            if let Some(whole_word) = action.whole_word {
                search.set_search_option_enabled(SearchOptions::WHOLE_WORD, whole_word, cx);
            }
            if let Some(include_ignored) = action.include_ignored {
                search.set_search_option_enabled(SearchOptions::INCLUDE_IGNORED, include_ignored, cx);
            }
            if let Some(query) = action.query.as_deref().filter(|query| !query.is_empty()) {
                search.set_query(query, window, cx);
            } else if let Some(query_seed) = query_seed {
                let query = query_seed.into_query(search.search_options);
                search.set_query(&query, window, cx);
            }
            if let Some(included_files) = action.included_files.as_deref() {
                search.included_files_editor.update(cx, |editor, cx| editor.set_text(included_files, window, cx));
                search.filters_enabled = true;
            }
            if let Some(excluded_files) = action.excluded_files.as_deref() {
                search.excluded_files_editor.update(cx, |editor, cx| editor.set_text(excluded_files, window, cx));
                search.filters_enabled = true;
            }
            search.focus_query_editor(window, cx);
        });
    }

    /// A failed save keeps the results, and the edits in them, as they are.
    fn prompt_to_save_if_dirty_then_search(
        &self,
        mode: SearchMode,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<anyhow::Result<()>> {
        let project = self.entity.read(cx).project.clone();

        let will_autosave = self.results_editor.can_autosave(cx);

        let is_dirty = self.is_dirty(cx);

        cx.spawn_in(window, async move |this, cx| {
            let skip_save_on_close = this
                .read_with(cx, |this, cx| {
                    this.workspace.read_with(cx, |workspace, cx| {
                        workspace::Pane::skip_save_on_close(&this.results_editor, workspace, cx)
                    })
                })?
                .unwrap_or(false);

            let should_prompt_to_save = !skip_save_on_close && !will_autosave && is_dirty;

            let should_search = if should_prompt_to_save {
                let options = &["Save", "Don't Save", "Cancel"];
                let result_channel = this.update_in(cx, |_, window, _| {
                    window.prompt(
                        gpui::PromptLevel::Warning,
                        "Project search buffer contains unsaved edits. Do you want to save it?",
                        None,
                        options,
                    )
                })?;
                let result = result_channel.await?;
                let should_save = result == 0;
                if should_save {
                    this.update_in(cx, |this, window, cx| {
                        this.save(SaveOptions { format: true, autosave: false }, project, window, cx)
                    })?
                    .await?;
                }

                result != 2
            } else {
                true
            };
            if should_search {
                this.update(cx, |this, cx| {
                    this.search(mode, cx);
                })?;
            }
            anyhow::Ok(())
        })
    }

    /// Runs the current search again with the inputs as they are. Returns the save prompt's task
    /// when the results hold unsaved edits.
    fn refresh(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<Task<anyhow::Result<()>>> {
        match refresh_action(self.entity.read(cx).active_query.is_some(), self.is_dirty(cx)) {
            RefreshAction::Nothing => None,
            RefreshAction::PromptToSave => {
                Some(self.prompt_to_save_if_dirty_then_search(SearchMode::Refresh, window, cx))
            }
            RefreshAction::Search => {
                self.search(SearchMode::Refresh, cx);
                None
            }
        }
    }

    fn search(&mut self, mode: SearchMode, cx: &mut Context<Self>) {
        let open_buffers = self.open_buffers_for_search(cx);
        let signature = self.search_signature_for(open_buffers.as_deref(), cx);
        self.search_with_signature(mode, signature, open_buffers, cx);
    }

    fn search_with_signature(
        &mut self,
        mode: SearchMode,
        signature: SearchSignature,
        open_buffers: Option<Vec<Entity<Buffer>>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(query) = self.build_search_query(cx, open_buffers) {
            self.debounced_search = None;
            let same_inputs = self.last_search_signature.as_ref() == Some(&signature);
            if !same_inputs {
                self.pending_replace_next = false;
                self.pending_replace_all = false;
            }
            self.last_search_signature = Some(signature);
            self.entity.update(cx, |model, cx| model.search(query, mode, same_inputs, cx));
        }
    }

    fn confirm_active_search(&mut self, cx: &mut Context<Self>) {
        let model = self.entity.read(cx);
        if model.phase == SearchPhase::Typing {
            self.search_id = model.search_id;
            self.entity.update(cx, |model, cx| {
                model.phase = SearchPhase::Confirmed;
                model.record_search_history(cx);
            });
            self.sync_search_results_status(cx);
        }
    }

    fn sync_search_results_status(&self, cx: &mut Context<Self>) {
        let model = self.entity.read(cx);
        let pending = model.pending_search.is_some();
        let status = SearchResultsStatus {
            pending,
            results_stale: pending && !model.results_refreshed,
            query_confirmed: model.phase == SearchPhase::Confirmed,
        };
        self.results_editor.update(cx, |editor, cx| editor.set_search_results_status(status, cx));
    }

    /// The signature captures search inputs, not project content; returning to a previously
    /// searched query shows the old results, and Enter then steps through them (`enter_action`).
    fn schedule_search_on_type(&mut self, cx: &Context<Self>) {
        if self.is_dirty(cx) {
            return;
        }
        self.debounced_search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_ON_TYPE_DEBOUNCE).await;
            this.update(cx, |this, cx| {
                if this.is_dirty(cx) {
                    return;
                }
                let open_buffers = this.open_buffers_for_search(cx);
                let signature = this.search_signature_for(open_buffers.as_deref(), cx);
                if this.last_search_signature.as_ref() != Some(&signature) {
                    this.search_with_signature(SearchMode::OnType, signature, open_buffers, cx);
                }
            })
            .ok();
        }));
    }

    fn search_signature(&self, cx: &App) -> SearchSignature {
        let open_buffers = self.open_buffers_for_search(cx);
        self.search_signature_for(open_buffers.as_deref(), cx)
    }

    fn open_buffers_for_search(&self, cx: &App) -> Option<Vec<Entity<Buffer>>> {
        self.included_opened_only
            .then(|| self.workspace.read_with(cx, |workspace, cx| self.open_buffers(cx, workspace)).unwrap_or_default())
    }

    fn search_signature_for(&self, open_buffers: Option<&[Entity<Buffer>]>, cx: &App) -> SearchSignature {
        SearchSignature {
            query: self.search_query_text(cx),
            included_files: if self.filters_enabled {
                self.included_files_editor.read(cx).text(cx)
            } else {
                String::default()
            },
            excluded_files: if self.filters_enabled {
                self.excluded_files_editor.read(cx).text(cx)
            } else {
                String::default()
            },
            options: self.search_options,
            filters_enabled: self.filters_enabled,
            included_opened_only: self.included_opened_only,
            opened_buffers: self.included_opened_only.then(|| {
                let mut buffer_ids = open_buffers.unwrap_or_default().iter().map(Entity::entity_id).collect::<Vec<_>>();
                buffer_ids.sort_unstable();
                buffer_ids.dedup();
                buffer_ids
            }),
        }
    }

    fn schedule_search_on_type_for_filter_edit(&mut self, event: &EditorEvent, cx: &Context<Self>) {
        if matches!(event, EditorEvent::Edited { .. })
            && self.filters_enabled
            && !self.query_editor.read(cx).is_empty(cx)
        {
            self.schedule_search_on_type(cx);
        }
    }

    pub fn search_query_text(&self, cx: &App) -> String {
        self.query_editor.read(cx).text(cx)
    }

    fn build_search_query(
        &mut self,
        cx: &mut Context<Self>,
        open_buffers: Option<Vec<Entity<Buffer>>>,
    ) -> Option<SearchQuery> {
        // Do not bail early in this function, as we want to fill out `self.panels_with_errors`.

        let text = self.search_query_text(cx);
        let included_files = if self.filters_enabled {
            {
                match Self::parse_path_matches(self.included_files_editor.read(cx).text(cx)) {
                    Ok(included_files) => {
                        let should_unmark_error = self.panels_with_errors.remove(&InputPanel::Include);
                        if should_unmark_error.is_some() {
                            cx.notify();
                        }
                        included_files
                    }
                    Err(e) => {
                        let should_mark_error = self.panels_with_errors.insert(InputPanel::Include, e.to_string());
                        if should_mark_error.is_none() {
                            cx.notify();
                        }
                        PathMatcher::default()
                    }
                }
            }
        } else {
            PathMatcher::default()
        };
        let excluded_files = if self.filters_enabled {
            {
                match Self::parse_path_matches(self.excluded_files_editor.read(cx).text(cx)) {
                    Ok(excluded_files) => {
                        let should_unmark_error = self.panels_with_errors.remove(&InputPanel::Exclude);
                        if should_unmark_error.is_some() {
                            cx.notify();
                        }

                        excluded_files
                    }
                    Err(e) => {
                        let should_mark_error = self.panels_with_errors.insert(InputPanel::Exclude, e.to_string());
                        if should_mark_error.is_none() {
                            cx.notify();
                        }
                        PathMatcher::default()
                    }
                }
            }
        } else {
            PathMatcher::default()
        };

        // If the project contains multiple visible worktrees, we match the
        // include/exclude patterns against full paths to allow them to be
        // disambiguated. For single worktree projects we use worktree relative
        // paths for convenience.
        let match_full_paths = self.entity.read(cx).project.read(cx).visible_worktrees(cx).count() > 1;

        let query =
            match self.search_options.build_query(text, included_files, excluded_files, match_full_paths, open_buffers)
            {
                Ok(query) => {
                    let should_unmark_error = self.panels_with_errors.remove(&InputPanel::Query);
                    if should_unmark_error.is_some() {
                        cx.notify();
                    }

                    Some(query)
                }
                Err(e) => {
                    let should_mark_error = self.panels_with_errors.insert(InputPanel::Query, e.to_string());
                    if should_mark_error.is_none() {
                        cx.notify();
                    }

                    None
                }
            };
        if !self.panels_with_errors.is_empty() {
            return None;
        }
        if query.as_ref().is_some_and(|x| x.is_empty()) {
            return None;
        }
        query
    }

    fn open_buffers(&self, cx: &App, workspace: &Workspace) -> Vec<Entity<Buffer>> {
        let mut buffers = Vec::new();
        for editor in workspace.items_of_type::<Editor>(cx) {
            if let Some(buffer) = editor.read(cx).buffer().read(cx).as_singleton() {
                buffers.push(buffer);
            }
        }
        buffers
    }

    /// The include/exclude path matchers currently configured on this view,
    /// honoring `filters_enabled`. Read-only (unlike `build_search_query` it does
    /// not record parse errors in `panels_with_errors`); invalid globs fall back
    /// to a default (match-all) matcher. Shared with the text finder, which is
    /// backed by the same view.
    fn file_path_filters(&self, cx: &App) -> (PathMatcher, PathMatcher) {
        if !self.filters_enabled {
            return (PathMatcher::default(), PathMatcher::default());
        }
        let included = Self::parse_path_matches(self.included_files_editor.read(cx).text(cx)).unwrap_or_default();
        let excluded = Self::parse_path_matches(self.excluded_files_editor.read(cx).text(cx)).unwrap_or_default();
        (included, excluded)
    }

    fn parse_path_matches(text: String) -> anyhow::Result<PathMatcher> {
        let queries = split_glob_patterns(&text)
            .into_iter()
            .map(str::trim)
            .filter(|maybe_glob_str| !maybe_glob_str.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        Ok(PathMatcher::new(&queries)?)
    }

    fn select_match(&self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.active_match_index {
            let match_ranges = self.entity.read(cx).match_ranges.clone();
            if match_ranges.is_empty() {
                return;
            }

            let new_index = self.results_editor.update(cx, |editor, cx| {
                editor.match_index_for_direction(&match_ranges, index, direction, 1, SearchToken::default(), window, cx)
            });
            self.activate_match(new_index, &match_ranges, window, cx);
        }
    }

    /// Selects the match at `index` and scrolls it into view.
    fn activate_match(
        &self,
        index: usize,
        match_ranges: &[Range<Anchor>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(range_to_select) = match_ranges.get(index) else {
            return;
        };
        self.results_editor.update(cx, |editor, cx| {
            let range_to_select = editor.range_for_match(range_to_select);
            editor.unfold_ranges(slice::from_ref(&range_to_select), false, true, cx);
            editor.change_selections(SelectionEffects::scroll(Autoscroll::fit()), window, cx, |s| {
                s.select_ranges([range_to_select]);
            });
        });
        self.highlight_matches(match_ranges, Some(index), cx);
    }

    /// `enter` in a search input, see [`enter_action`]. Focus stays in the input.
    fn confirm_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.debounced_search = None;
        if self.is_dirty(cx) {
            self.prompt_to_save_if_dirty_then_search(SearchMode::Manual, window, cx).detach_and_log_err(cx);
            return;
        }
        let model = self.entity.read(cx);
        let searched =
            model.active_query.is_some() && self.last_search_signature.as_ref() == Some(&self.search_signature(cx));
        let stale = model.pending_search.is_some() && !model.results_refreshed;
        match enter_action(searched, stale, !model.match_ranges.is_empty(), model.phase) {
            EnterAction::Search => self.search(SearchMode::Manual, cx),
            // The view's `search_id` stays behind, so the arriving results select their first match.
            EnterAction::Confirm => {
                self.entity.update(cx, |model, cx| {
                    if model.phase == SearchPhase::Typing {
                        model.phase = SearchPhase::Confirmed;
                        model.record_search_history(cx);
                    }
                });
                self.sync_search_results_status(cx);
            }
            EnterAction::Reveal => {
                self.confirm_active_search(cx);
                if let Some(index) = self.active_match_index {
                    let match_ranges = self.entity.read(cx).match_ranges.clone();
                    self.activate_match(index, &match_ranges, window, cx);
                }
            }
            EnterAction::Next => self.select_match(Direction::Next, window, cx),
        }
    }

    fn focus_query_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query_editor.update(cx, |query_editor, cx| {
            query_editor.select_all(&SelectAll, window, cx);
        });
        let editor_handle = self.query_editor.focus_handle(cx);
        window.focus(&editor_handle, cx);
    }

    /// Apply some state (from the textfinder) to the project search UI.
    fn adopt_text_finder_state(
        &mut self,
        search_options: SearchOptions,
        active_query: Option<SearchQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_options = search_options;
        self.adjust_query_regex_language(cx);
        if let Some(query) = active_query {
            let query_text = query.as_str().to_owned();
            self.entity.update(cx, |search, _| {
                search.active_query = Some(query.clone());
                search.last_search_query_text = Some(query_text.clone());
                search.phase = SearchPhase::Confirmed;
                // Force `entity_changed` to treat this as a new search so the
                // first match gets selected and scrolled into view. The text
                // finder ran its searches via `project.search` directly, so the
                // entity's `search_id` was never advanced.
                search.search_id += 1;
            });
            self.set_search_editor(SearchInputKind::Query, &query_text, window, cx);
            self.last_search_signature = Some(self.search_signature(cx));
            self.focus_results_editor(window, cx);
        } else {
            self.focus_query_editor(window, cx);
        }
        self.entity_changed(window, cx);
    }

    fn set_query(&self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_search_editor(SearchInputKind::Query, query, window, cx);
    }

    fn set_search_editor(&self, kind: SearchInputKind, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = match kind {
            SearchInputKind::Query => &self.query_editor,
            SearchInputKind::Include => &self.included_files_editor,

            SearchInputKind::Exclude => &self.excluded_files_editor,
        };
        editor.update(cx, |editor, cx| {
            editor.set_text(text, window, cx);
            editor.request_autoscroll(Autoscroll::fit(), cx);
        });
    }

    fn focus_results_editor(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query_editor.update(cx, |query_editor, cx| {
            let cursor = query_editor.selections.newest_anchor().head();
            query_editor
                .change_selections(SelectionEffects::no_scroll(), window, cx, |s| s.select_ranges([cursor..cursor]));
        });
        let results_handle = self.results_editor.focus_handle(cx);
        window.focus(&results_handle, cx);
    }

    fn entity_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.entity.read(cx);
        let phase = model.phase;
        let concluded_no_results = model.search_state.no_results_so_far();
        let search_pending = model.pending_search.is_some();
        let results_stale = search_pending && !model.results_refreshed;
        let preserve_view = phase == SearchPhase::Typing || results_stale;
        let match_ranges = model.match_ranges.clone();
        self.sync_search_results_status(cx);

        if phase == SearchPhase::Typing
            && let Some(first_match) = match_ranges.first()
        {
            self.results_editor.update(cx, |editor, cx| {
                let range_to_select = editor.range_for_match(first_match);
                if editor.selections.newest_anchor().range() != range_to_select {
                    editor.change_selections(SelectionEffects::no_scroll().nav_history(false), window, cx, |s| {
                        s.select_ranges([range_to_select]);
                    });
                }
            });
        }

        if match_ranges.is_empty() {
            self.active_match_index = None;
            if !results_stale {
                self.results_editor.update(cx, |editor, cx| {
                    editor.clear_background_highlights(HighlightKey::ProjectSearchView, cx);
                    if concluded_no_results {
                        editor.scroll(Point::default(), window, cx);
                    }
                });
            }
        } else {
            self.active_match_index = Some(0);
            self.update_match_index(cx);
            // While typing, do not advance `search_id` either: the old results are still on screen,
            // so a premature bump would make the eventual confirmed swap look like a stale search
            // and skip selecting/scrolling to the first match.
            if !preserve_view {
                let prev_search_id = mem::replace(&mut self.search_id, self.entity.read(cx).search_id);
                let is_new_search = self.search_id != prev_search_id;
                if is_new_search {
                    self.results_editor.update(cx, |editor, cx| {
                        let range_to_select = match_ranges.first().map(|range| editor.range_for_match(range));
                        editor.change_selections(SelectionEffects::default(), window, cx, |s| {
                            s.select_ranges(range_to_select);
                        });
                        editor.scroll(Point::default(), window, cx);
                    });
                }
            }
        }

        cx.emit(ViewEvent::UpdateTab);
        cx.notify();

        if self.entity.read(cx).pending_search.is_none() {
            if self.pending_replace_all {
                self.replace_all(&ReplaceAll, window, cx);
            } else if self.pending_replace_next {
                self.replace_next(&ReplaceNext, window, cx);
            }
        }
    }

    fn update_match_index(&mut self, cx: &mut Context<Self>) {
        let results_editor = self.results_editor.read(cx);
        let newest_anchor = results_editor.selections.newest_anchor().head();
        let buffer_snapshot = results_editor.buffer().read(cx).snapshot(cx);
        let new_index = self.entity.update(cx, |this, cx| {
            let new_index = active_match_index(Direction::Next, &this.match_ranges, &newest_anchor, &buffer_snapshot);

            self.highlight_matches(&this.match_ranges, new_index, cx);
            new_index
        });

        if self.active_match_index != new_index {
            self.active_match_index = new_index;
            cx.notify();
        }
    }

    fn highlight_matches(&self, match_ranges: &[Range<Anchor>], active_index: Option<usize>, cx: &mut App) {
        self.results_editor.update(cx, |editor, cx| {
            editor.highlight_background(
                HighlightKey::ProjectSearchView,
                match_ranges,
                move |index, theme| {
                    if active_index == Some(*index) {
                        theme.colors().search_active_match_background
                    } else {
                        theme.colors().search_match_background
                    }
                },
                cx,
            );
        });
    }

    const fn has_matches(&self) -> bool {
        self.active_match_index.is_some()
    }

    fn landing_text_minor(&self, cx: &Context<Self>) -> impl IntoElement {
        let focus_handle = self.focus_handle.clone();
        v_flex()
            .gap_1()
            .child(Label::new("Start typing to search. For more options:").color(Color::Muted).mb_2())
            .child(render_landing_action_button(
                "filter-paths",
                "Include/exclude specific paths",
                icons::FILTER,
                &ToggleFilters,
                focus_handle.clone(),
                cx,
                Self::toggle_filters_ui,
            ))
            .child(render_landing_action_button(
                "find-replace",
                "Find and replace",
                icons::REPLACE,
                &ToggleReplace,
                focus_handle.clone(),
                cx,
                Self::toggle_replace,
            ))
            .child(render_landing_action_button(
                "regex",
                "Match with regex",
                icons::REGEX,
                &ToggleRegex,
                focus_handle.clone(),
                cx,
                |this, _, _, cx| this.toggle_search_option_ui(SearchOptions::REGEX, cx),
            ))
            .child(render_landing_action_button(
                "match-case",
                "Match case",
                icons::CASE_SENSITIVE,
                &ToggleCaseSensitive,
                focus_handle.clone(),
                cx,
                |this, _, _, cx| this.toggle_search_option_ui(SearchOptions::CASE_SENSITIVE, cx),
            ))
            .child(render_landing_action_button(
                "match-whole-words",
                "Match whole words",
                icons::WHOLE_WORD,
                &ToggleWholeWord,
                focus_handle,
                cx,
                |this, _, _, cx| this.toggle_search_option_ui(SearchOptions::WHOLE_WORD, cx),
            ))
    }

    fn border_color_for(&self, panel: InputPanel) -> Hsla {
        if self.panels_with_errors.contains_key(&panel) { Color::Error.color() } else { theme::theme().colors().border }
    }

    fn move_focus_to_results(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.results_editor.focus_handle(cx).is_focused(window) && !self.entity.read(cx).match_ranges.is_empty() {
            cx.stop_propagation();
            self.focus_results_editor(window, cx);
        }
    }

    fn adjust_query_regex_language(&self, cx: &mut App) {
        highlight_query_as_regex(&self.query_editor, self.search_options.contains(SearchOptions::REGEX), cx);
    }
}

enum QuerySeed {
    /// Content of a search bar: already query syntax, with escaping already
    /// applied if it was seeded in regex mode, so it must never be re-escaped.
    /// It's carried over verbatim even if the source search's mode differs.
    Query(String),
    /// Raw text from a selection or the word under the cursor, so it gets
    /// escaped when entering a regex query.
    Text(String),
}

impl QuerySeed {
    fn into_query(self, options: SearchOptions) -> String {
        match self {
            QuerySeed::Query(query) => query,
            QuerySeed::Text(text) if options.contains(SearchOptions::REGEX) => regex::escape(&text),
            QuerySeed::Text(text) => text,
        }
    }
}

fn buffer_search_query(workspace: &Workspace, item: &dyn ItemHandle, cx: &Context<Workspace>) -> Option<String> {
    let buffer_search_bar = workspace
        .pane_for(item)
        .and_then(|pane| pane.read(cx).toolbar().read(cx).item_of_type::<BufferSearchBar>())?
        .read(cx);
    if buffer_search_bar.query_editor_focused() {
        let buffer_search_query = buffer_search_bar.query(cx);
        if !buffer_search_query.is_empty() {
            return Some(buffer_search_query);
        }
    }
    None
}

impl Default for ProjectSearchBar {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectSearchBar {
    pub const fn new() -> Self {
        Self { active_project_search: None, subscription: None }
    }

    fn confirm(&self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search_view) = self.active_project_search.as_ref() {
            search_view.update(cx, |search_view, cx| {
                if search_view.replacement_editor.focus_handle(cx).is_focused(window) {
                    return;
                }

                cx.stop_propagation();
                if search_view.query_editor.read(cx).is_empty(cx) {
                    return;
                }
                search_view.confirm_input(window, cx);
            });
        }
    }

    fn focus_next_field(&mut self, _: &FocusNextField, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_field(Direction::Next, window, cx);
    }

    fn focus_previous_field(&mut self, _: &FocusPreviousField, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_field(Direction::Prev, window, cx);
    }

    fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search_view) = self.active_project_search.as_ref() {
            search_view.update(cx, |search_view, cx| {
                search_view.focus_query_editor(window, cx);
            });
        }
    }

    fn cycle_field(&self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active_project_search) = &self.active_project_search else {
            return;
        };

        active_project_search.update(cx, |project_view, cx| {
            let mut views = vec![project_view.query_editor.focus_handle(cx)];
            if project_view.replace_enabled {
                views.push(project_view.replacement_editor.focus_handle(cx));
            }
            if project_view.filters_enabled {
                views.extend([
                    project_view.included_files_editor.focus_handle(cx),
                    project_view.excluded_files_editor.focus_handle(cx),
                ]);
            }
            let Some(current_index) = views.iter().position(|focus| focus.is_focused(window)) else {
                return;
            };

            let new_index = match direction {
                Direction::Next => (current_index + 1) % views.len(),
                Direction::Prev if current_index == 0 => views.len() - 1,
                Direction::Prev => (current_index - 1) % views.len(),
            };
            let next_focus_handle = &views[new_index];
            window.focus(next_focus_handle, cx);
        });
    }

    pub(crate) fn toggle_search_option(&self, option: SearchOptions, window: &Window, cx: &Context<Self>) -> bool {
        if self.active_project_search.is_none() {
            return false;
        }

        cx.spawn_in(window, async move |this, cx| {
            let task = this.update_in(cx, |this, window, cx| {
                let search_view = this.active_project_search.as_ref()?;
                search_view.update(cx, |search_view, cx| {
                    search_view.toggle_search_option(option, cx);
                    search_view.refresh(window, cx)
                })
            })?;
            if let Some(task) = task {
                task.await?;
            }
            this.update(cx, |_, cx| {
                cx.notify();
            })?;
            anyhow::Ok(())
        })
        .detach();
        true
    }

    fn toggle_replace(&mut self, action: &ToggleReplace, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = &self.active_project_search {
            search.update(cx, |this, cx| this.toggle_replace(action, window, cx));
        }
    }

    fn replace_next(&mut self, action: &ReplaceNext, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = &self.active_project_search {
            search.update(cx, |this, cx| this.replace_next(action, window, cx));
        }
    }

    fn replace_all(&mut self, action: &ReplaceAll, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = &self.active_project_search {
            search.update(cx, |this, cx| this.replace_all(action, window, cx));
        }
    }

    fn toggle_filters(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(search_view) = self.active_project_search.as_ref() {
            search_view.update(cx, |search_view, cx| search_view.toggle_filters_ui(&ToggleFilters, window, cx));
            cx.notify();
            true
        } else {
            false
        }
    }

    fn refresh(&mut self, _: &Refresh, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search_view) = &self.active_project_search
            && let Some(task) = search_view.update(cx, |search_view, cx| search_view.refresh(window, cx))
        {
            task.detach_and_log_err(cx);
        }
    }

    fn toggle_opened_only(&self, window: &Window, cx: &Context<Self>) -> bool {
        if self.active_project_search.is_none() {
            return false;
        }

        cx.spawn_in(window, async move |this, cx| {
            let task = this.update_in(cx, |this, window, cx| {
                let search_view = this.active_project_search.as_ref()?;
                search_view.update(cx, |search_view, cx| {
                    search_view.toggle_opened_only(window, cx);
                    search_view.refresh(window, cx)
                })
            })?;
            if let Some(task) = task {
                task.await?;
            }
            this.update(cx, |_, cx| {
                cx.notify();
            })?;
            anyhow::Ok(())
        })
        .detach();
        true
    }

    fn is_opened_only_enabled(&self, cx: &App) -> bool {
        if let Some(search_view) = self.active_project_search.as_ref() {
            search_view.read(cx).included_opened_only
        } else {
            false
        }
    }

    fn move_focus_to_results(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search_view) = self.active_project_search.as_ref() {
            search_view.update(cx, |search_view, cx| {
                search_view.move_focus_to_results(window, cx);
            });
            cx.notify();
        }
    }

    fn next_history_query(&self, _: &NextHistoryQuery, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search_view) = self.active_project_search.as_ref() {
            search_view.update(cx, |search_view, cx| {
                for (editor, kind) in [
                    (search_view.query_editor.clone(), SearchInputKind::Query),
                    (search_view.included_files_editor.clone(), SearchInputKind::Include),
                    (search_view.excluded_files_editor.clone(), SearchInputKind::Exclude),
                ] {
                    if editor.focus_handle(cx).is_focused(window) {
                        if !should_navigate_history(&editor, HistoryNavigationDirection::Next, cx) {
                            cx.propagate();
                            return;
                        }

                        let new_query = search_view.entity.update(cx, |model, cx| {
                            let project = model.project.clone();

                            if let Some(new_query) = project.update(cx, |project, _| {
                                project.search_history_mut(kind).next(model.cursor_mut(kind)).map(str::to_owned)
                            }) {
                                Some(new_query)
                            } else {
                                model.cursor_mut(kind).take_draft()
                            }
                        });
                        if let Some(new_query) = new_query {
                            search_view.set_search_editor(kind, &new_query, window, cx);
                        }
                    }
                }
            });
        }
    }

    fn previous_history_query(&self, _: &PreviousHistoryQuery, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search_view) = self.active_project_search.as_ref() {
            search_view.update(cx, |search_view, cx| {
                for (editor, kind) in [
                    (search_view.query_editor.clone(), SearchInputKind::Query),
                    (search_view.included_files_editor.clone(), SearchInputKind::Include),
                    (search_view.excluded_files_editor.clone(), SearchInputKind::Exclude),
                ] {
                    if editor.focus_handle(cx).is_focused(window) {
                        if !should_navigate_history(&editor, HistoryNavigationDirection::Previous, cx) {
                            cx.propagate();
                            return;
                        }

                        if editor.read(cx).text(cx).is_empty()
                            && let Some(new_query) = search_view
                                .entity
                                .read(cx)
                                .project
                                .read(cx)
                                .search_history(kind)
                                .current(search_view.entity.read(cx).cursor(kind))
                                .map(str::to_owned)
                        {
                            search_view.set_search_editor(kind, &new_query, window, cx);
                            return;
                        }

                        let current_query = editor.read(cx).text(cx);
                        if let Some(new_query) = search_view.entity.update(cx, |model, cx| {
                            let project = model.project.clone();
                            project.update(cx, |project, _| {
                                project
                                    .search_history_mut(kind)
                                    .previous(model.cursor_mut(kind), &current_query)
                                    .map(str::to_owned)
                            })
                        }) {
                            search_view.set_search_editor(kind, &new_query, window, cx);
                        }
                    }
                }
            });
        }
    }

    fn select_next_match(&mut self, _: &SelectNextMatch, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.active_project_search.as_ref() {
            search.update(cx, |this, cx| {
                this.select_match(Direction::Next, window, cx);
            });
        }
    }

    fn select_prev_match(&mut self, _: &SelectPreviousMatch, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(search) = self.active_project_search.as_ref() {
            search.update(cx, |this, cx| {
                this.select_match(Direction::Prev, window, cx);
            });
        }
    }

    fn open_text_finder(&mut self, _: &OpenTextFinder, window: &mut Window, cx: &mut Context<Self>) {
        let Some(search) = &self.active_project_search else {
            log::warn!("active_project_search was none");
            return;
        };

        TextFinder::open_from_project_search(Entity::clone(search), window, cx).detach();
    }
}

static PROJECT_SEARCH_BAR_QUERY_ACTIONS: std::sync::LazyLock<gpui::ActionTable<ProjectSearchBar>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<ProjectSearchBar>::default();
        t.add(|this, action, window, cx| this.confirm(action, window, cx));
        t.add(|this, action, window, cx| this.previous_history_query(action, window, cx));
        t.add(|this, action, window, cx| this.next_history_query(action, window, cx));
        t
    });

static PROJECT_SEARCH_BAR_FILTER_ACTIONS: std::sync::LazyLock<gpui::ActionTable<ProjectSearchBar>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<ProjectSearchBar>::default();
        t.add(|this, action, window, cx| this.previous_history_query(action, window, cx));
        t.add(|this, action, window, cx| this.next_history_query(action, window, cx));
        t
    });

static PROJECT_SEARCH_BAR_ACTIONS: std::sync::LazyLock<gpui::ActionTable<ProjectSearchBar>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<ProjectSearchBar>::default();
        t.add(|this, _: &ToggleFocus, window, cx| this.move_focus_to_results(window, cx));
        t.add(|this, _: &ToggleFilters, window, cx| {
            this.toggle_filters(window, cx);
        });
        t.add(ProjectSearchBar::refresh);
        t.add(ProjectSearchBar::focus_next_field);
        t.add(ProjectSearchBar::focus_previous_field);
        t.add(|this, action, window, cx| this.confirm(action, window, cx));
        t.add(|this, action, window, cx| {
            this.toggle_replace(action, window, cx);
        });
        t.add(|this, _: &ToggleWholeWord, window, cx| {
            this.toggle_search_option(SearchOptions::WHOLE_WORD, window, cx);
        });
        t.add(|this, _: &ToggleCaseSensitive, window, cx| {
            this.toggle_search_option(SearchOptions::CASE_SENSITIVE, window, cx);
        });
        t.add(|this, action, window, cx| {
            this.replace_next(action, window, cx);
        });
        t.add(|this, action, window, cx| {
            this.replace_all(action, window, cx);
        });
        t.add_if(
            |bar, cx| bar.active_project_search.as_ref().is_some_and(|search| search.read(cx).filters_enabled),
            |this, _: &ToggleIncludeIgnored, window, cx| {
                this.toggle_search_option(SearchOptions::INCLUDE_IGNORED, window, cx);
            },
        );
        t.add(ProjectSearchBar::select_next_match);
        t.add(ProjectSearchBar::select_prev_match);
        t.add(ProjectSearchBar::open_text_finder);
        t
    });

impl Render for ProjectSearchBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(search) = self.active_project_search.clone() else {
            return div().into_any_element();
        };
        let search = search.read(cx);
        let focus_handle = search.focus_handle(cx);

        let container_width = window.viewport_size().width;
        let input_width = SearchInputWidth::calc_width(container_width);

        let input_base_styles = |panel: InputPanel| {
            input_base_styles(search.border_color_for(panel), |div| match panel {
                InputPanel::Query | InputPanel::Replacement => div.w(input_width),
                InputPanel::Include | InputPanel::Exclude => div.flex_grow_1(),
            })
        };
        let theme_colors = theme::theme().colors();
        let project_search = search.entity.read(cx);
        let limit_reached = project_search.search_state.limit_reached();
        let is_search_underway = project_search.pending_search.is_some();

        let color_override = match (&project_search.active_query, &project_search.last_search_query_text) {
            (Some(query), Some(previous_query))
                if query.as_str() == previous_query
                    && project_search.search_state.no_results_so_far()
                    && project_search.match_ranges.is_empty() =>
            {
                Some(Color::Error)
            }
            _ => None,
        };

        // Only while there are matches, like the find-in-file pill.
        let match_text = search.active_match_index.filter(|_| !project_search.match_ranges.is_empty()).map(|index| {
            format!("{}/{}{}", index + 1, project_search.match_ranges.len(), if limit_reached { "+" } else { "" })
        });
        let nav_state = || search.active_match_index.is_none().then_some(ActionButtonState::Disabled);
        let divider = || div().flex_none().h_4().w_px().mx_1().bg(theme_colors.border);

        let query_focus = search.query_editor.focus_handle(cx);

        // One pill holds the query, its options, the match count and the navigation.
        let query_column = input_base_styles(InputPanel::Query)
            .action_table(&cx.entity(), &PROJECT_SEARCH_BAR_QUERY_ACTIONS)
            .child(div().flex_1().min_w_0().py_1().child(render_text_input(
                &search.query_editor,
                color_override,
                theme::theme().colors().toolbar_background,
                cx,
            )))
            .child(SearchOption::CaseSensitive.as_button(
                search.search_options,
                SearchSource::Project(cx),
                focus_handle.clone(),
            ))
            .child(SearchOption::WholeWord.as_button(
                search.search_options,
                SearchSource::Project(cx),
                focus_handle.clone(),
            ))
            .child(SearchOption::Regex.as_button(
                search.search_options,
                SearchSource::Project(cx),
                focus_handle.clone(),
            ))
            .when_some(match_text, |this, match_text| {
                this.child(
                    div()
                        .id("matches")
                        .flex_none()
                        .px_1()
                        .child(Label::new(match_text).size(LabelSize::Small).color(Color::Muted))
                        .when(limit_reached, |this| {
                            this.tooltip(Tooltip::text("Search Limits Reached\nTry narrowing your search"))
                        }),
                )
            })
            // The spinner takes the refresh button's place while a search runs.
            .when(is_search_underway, |this| {
                this.child(h_flex().flex_none().size_5().justify_center().child(
                    Icon::new(icons::ARROW_CIRCLE).color(Color::Muted).size(IconSize::Small).with_rotate_animation(2),
                ))
            })
            .when(!is_search_underway && project_search.active_query.is_some(), |this| {
                this.child(render_local_action_button(
                    "project-search",
                    icons::ARROW_CIRCLE,
                    None,
                    "Refresh Results",
                    &Refresh,
                    query_focus.clone(),
                    cx,
                    Self::refresh,
                ))
            })
            .child(divider())
            .child(render_local_action_button(
                "project-search-nav-button",
                icons::CHEVRON_UP,
                nav_state(),
                "Select Previous Match",
                &SelectPreviousMatch,
                query_focus.clone(),
                cx,
                Self::select_prev_match,
            ))
            .child(render_local_action_button(
                "project-search-nav-button",
                icons::CHEVRON_DOWN,
                nav_state(),
                "Select Next Match",
                &SelectNextMatch,
                query_focus,
                cx,
                Self::select_next_match,
            ));

        // The buttons after each row's pill share one width, so the pills line up.
        let trailing_column = || h_flex().flex_none().gap_1().w(rems_from_px(56_f32));
        let mode_column = trailing_column()
            .child(
                IconButton::new("project-search-filter-button", icons::FILTER)
                    .shape(IconButtonShape::Square)
                    .tooltip(|_window, cx| Tooltip::for_action("Toggle Filters", &ToggleFilters, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_filters(window, cx);
                    }))
                    .toggle_state(
                        self.active_project_search.as_ref().is_some_and(|search| search.read(cx).filters_enabled),
                    )
                    .tooltip({
                        let focus_handle = focus_handle.clone();
                        move |_window, cx| Tooltip::for_action_in("Toggle Filters", &ToggleFilters, &focus_handle, cx)
                    }),
            )
            .child(render_local_action_button(
                "project-search",
                icons::REPLACE,
                self.active_project_search
                    .as_ref()
                    .map(|search| search.read(cx).replace_enabled)
                    .and_then(|enabled| enabled.then_some(ActionButtonState::Toggled)),
                "Toggle Replace",
                &ToggleReplace,
                focus_handle.clone(),
                cx,
                Self::toggle_replace,
            ));

        let search_line = h_flex().w_full().gap_2().child(query_column).child(mode_column);

        let replace_line = search.replace_enabled.then(|| {
            let focus_handle = search.replacement_editor.read(cx).focus_handle(cx);
            let replace_column = input_base_styles(InputPanel::Replacement)
                .child(div().flex_1().min_w_0().py_1().child(render_text_input(
                    &search.replacement_editor,
                    None,
                    theme::theme().colors().toolbar_background,
                    cx,
                )))
                .child(divider())
                .child(render_local_action_button(
                    "project-search-replace-button",
                    icons::REPLACE_NEXT,
                    is_search_underway.then_some(ActionButtonState::Disabled),
                    "Replace Next Match",
                    &ReplaceNext,
                    focus_handle.clone(),
                    cx,
                    Self::replace_next,
                ))
                .child(render_local_action_button(
                    "project-search-replace-button",
                    icons::REPLACE_ALL,
                    Option::default(),
                    "Replace All Matches",
                    &ReplaceAll,
                    focus_handle,
                    cx,
                    Self::replace_all,
                ));
            h_flex().w_full().gap_2().child(replace_column).child(trailing_column())
        });

        let filter_line = search.filters_enabled.then(|| {
            let include = input_base_styles(InputPanel::Include)
                .action_table(&cx.entity(), &PROJECT_SEARCH_BAR_FILTER_ACTIONS)
                .child(render_text_input(
                    &search.included_files_editor,
                    None,
                    theme::theme().colors().toolbar_background,
                    cx,
                ));
            let exclude = input_base_styles(InputPanel::Exclude)
                .action_table(&cx.entity(), &PROJECT_SEARCH_BAR_FILTER_ACTIONS)
                .child(render_text_input(
                    &search.excluded_files_editor,
                    None,
                    theme::theme().colors().toolbar_background,
                    cx,
                ));
            let mode_column = trailing_column()
                .child(
                    IconButton::new("project-search-opened-only", icons::FOLDER_SEARCH)
                        .shape(IconButtonShape::Square)
                        .toggle_state(self.is_opened_only_enabled(cx))
                        .tooltip(Tooltip::text("Only Search Open Files"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_opened_only(window, cx);
                        })),
                )
                .child(SearchOption::IncludeIgnored.as_button(
                    search.search_options,
                    SearchSource::Project(cx),
                    focus_handle,
                ));

            h_flex()
                .w_full()
                .gap_2()
                .child(h_flex().w(input_width).gap_2().child(include).child(exclude))
                .child(mode_column)
        });

        let mut key_context = KeyContext::default();
        key_context.add("ProjectSearchBar");
        if search.replacement_editor.focus_handle(cx).is_focused(window) {
            key_context.add("in_replace");
        }

        let query_error_line = search
            .panels_with_errors
            .get(&InputPanel::Query)
            .map(|error| Label::new(error).size(LabelSize::Small).color(Color::Error).mt_neg_1().ml_2());

        let filter_error_line = search
            .panels_with_errors
            .get(&InputPanel::Include)
            .or_else(|| search.panels_with_errors.get(&InputPanel::Exclude))
            .map(|error| Label::new(error).size(LabelSize::Small).color(Color::Error).mt_neg_1().ml_2());

        v_flex()
            .gap_2()
            .w_full()
            .key_context(key_context)
            .action_table(&cx.entity(), &PROJECT_SEARCH_BAR_ACTIONS)
            .child(search_line)
            .children(query_error_line)
            .children(replace_line)
            .children(filter_line)
            .children(filter_error_line)
            .into_any_element()
    }
}

impl EventEmitter<ToolbarItemEvent> for ProjectSearchBar {}

impl ToolbarItemView for ProjectSearchBar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        cx.notify();
        self.subscription = None;
        self.active_project_search = None;
        if let Some(search) = active_pane_item.and_then(<dyn ItemHandle + 'static>::downcast::<ProjectSearchView>) {
            self.subscription = Some(cx.observe(&search, |_, _, cx| cx.notify()));
            self.active_project_search = Some(search);
            ToolbarItemLocation::PrimaryLeft {}
        } else {
            ToolbarItemLocation::Hidden
        }
    }
}

fn register_workspace_action<A: Action>(
    workspace_actions: &mut WorkspaceActions,
    callback: fn(&mut ProjectSearchBar, &A, &mut Window, &mut Context<ProjectSearchBar>),
) {
    workspace_actions.register_action(move |workspace, action: &A, window, cx| {
        if workspace.has_active_modal(window, cx) && !workspace.hide_modal(window, cx) {
            cx.propagate();
            return;
        }

        workspace.active_pane().update(cx, |pane, cx| {
            pane.toolbar().update(cx, move |workspace, cx| {
                if let Some(search_bar) = workspace.item_of_type::<ProjectSearchBar>() {
                    search_bar.update(cx, move |search_bar, cx| {
                        if search_bar.active_project_search.is_some() {
                            callback(search_bar, action, window, cx);
                            cx.notify();
                        } else {
                            cx.propagate();
                        }
                    });
                }
            });
        });
    });
}

fn register_workspace_action_for_present_search<A: Action>(
    workspace_actions: &mut WorkspaceActions,
    callback: fn(&mut Workspace, &A, &mut Window, &mut Context<Workspace>),
) {
    workspace_actions.register_action(move |workspace, action: &A, window, cx| {
        if workspace.has_active_modal(window, cx) && !workspace.hide_modal(window, cx) {
            cx.propagate();
            return;
        }

        let should_notify = workspace
            .active_pane()
            .read(cx)
            .toolbar()
            .read(cx)
            .item_of_type::<ProjectSearchBar>()
            .is_some_and(|search_bar| search_bar.read(cx).active_project_search.is_some());
        if should_notify {
            callback(workspace, action, window, cx);
            cx.notify();
        } else {
            cx.propagate();
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RefreshAction {
    Nothing,
    PromptToSave,
    Search,
}

/// What re-running the current search does: nothing without a query, and unsaved edits in the
/// results are offered for saving first, since the new results replace them.
const fn refresh_action(has_query: bool, results_dirty: bool) -> RefreshAction {
    match (has_query, results_dirty) {
        (false, _) => RefreshAction::Nothing,
        (true, true) => RefreshAction::PromptToSave,
        (true, false) => RefreshAction::Search,
    }
}

fn is_buffer_stale(workspace: Option<&Entity<Workspace>>, buffer: &Entity<Buffer>, cx: &App) -> bool {
    let buffer_entity_id = buffer.entity_id();
    let buffer = buffer.read(cx);
    if let Some(file) = buffer.file() {
        file.disk_state().is_deleted()
    } else if let Some(workspace) = workspace {
        !workspace.read(cx).items(cx).any(|item| {
            item.buffer_kind(cx) == ItemBufferKind::Singleton
                && item.project_item_model_ids(cx).contains(&buffer_entity_id)
        })
    } else {
        false
    }
}

fn input_base_styles(border_color: Hsla, map: impl FnOnce(gpui::Div) -> gpui::Div) -> gpui::Div {
    h_flex().map(map).min_w_32().h_8().pl_3().pr_1p5().gap_0p5().border_1().border_color(border_color).rounded_full()
}

#[cfg(test)]
mod tests {
    use super::EnterAction;
    use super::RefreshAction;
    use super::SearchPhase;
    use super::enter_action;
    use super::refresh_action;

    #[test]
    fn refresh_needs_a_query_and_saves_edits_first() {
        assert_eq!(refresh_action(false, false), RefreshAction::Nothing);
        assert_eq!(refresh_action(false, true), RefreshAction::Nothing);
        assert_eq!(refresh_action(true, true), RefreshAction::PromptToSave);
        assert_eq!(refresh_action(true, false), RefreshAction::Search);
    }

    #[test]
    fn enter_searches_then_reveals_then_steps() {
        // Nothing searched yet, or the inputs changed since.
        assert_eq!(enter_action(false, false, false, SearchPhase::Idle), EnterAction::Search);
        assert_eq!(enter_action(false, false, true, SearchPhase::Typing), EnterAction::Search);
        assert_eq!(enter_action(false, false, true, SearchPhase::Confirmed), EnterAction::Search);
        assert_eq!(enter_action(false, true, true, SearchPhase::Typing), EnterAction::Search);
        // Nothing to step through: search again.
        assert_eq!(enter_action(true, false, false, SearchPhase::Typing), EnterAction::Search);
        assert_eq!(enter_action(true, false, false, SearchPhase::Confirmed), EnterAction::Search);
        assert_eq!(enter_action(true, false, true, SearchPhase::Typing), EnterAction::Reveal);
        assert_eq!(enter_action(true, false, true, SearchPhase::Confirmed), EnterAction::Next);
    }

    #[test]
    fn enter_on_a_running_search_confirms_it_without_touching_the_previous_results() {
        assert_eq!(enter_action(true, true, true, SearchPhase::Typing), EnterAction::Confirm);
        assert_eq!(enter_action(true, true, false, SearchPhase::Typing), EnterAction::Confirm);
        assert_eq!(enter_action(true, true, true, SearchPhase::Confirmed), EnterAction::Confirm);
        assert_eq!(enter_action(true, true, false, SearchPhase::Confirmed), EnterAction::Confirm);
    }
}
