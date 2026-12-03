use editor::actions::Cancel;
use editor::actions::SelectAll;
use project::search_history::QueryInsertionBehavior;
use workspace::searchable;
mod registrar;

use std::sync::Arc;

use actions::search::FocusSearch;
use actions::search::SelectNextMatch;
use actions::search::SelectPreviousMatch;
use actions::search::ToggleCaseSensitive;
use editor::Editor;
use editor::scroll::Autoscroll;
use futures::channel::oneshot;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::KeyContext;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::Window;
use gpui::div;
use gpui_util::ResultExt as _;
use multi_buffer::MultiBufferOffset;
use project::search::SearchQuery;
use project::search_history::SearchHistory;
use project::search_history::SearchHistoryCursor;
use registrar::ForDeployed;
use registrar::ForDismissed;
use registrar::SearchActionsRegistrar;
pub use registrar::register_pane_search_actions;
use rustc_hash::FxHashMap;
use ui::Color;
use ui::Icon;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::h_flex;
use ui::rems_from_px;
use ui::v_flex;
use util::paths::PathMatcher;
use workspace::CopyPath;
use workspace::CopyRelativePath;
use workspace::ToolbarItemEvent;
use workspace::ToolbarItemLocation;
use workspace::ToolbarItemView;
use workspace::WorkspaceActions;
use workspace::item::ItemHandle;
use workspace::searchable::AnyMatches;
use workspace::searchable::Direction;
use workspace::searchable::SearchEvent;
use workspace::searchable::SearchToken;
use workspace::searchable::SearchableItemHandle;
use workspace::searchable::SeedQuery;
use workspace::searchable::SelectSearchOptions;
use workspace::searchable::WeakSearchableItemHandle;

use crate::FocusNextField;
use crate::FocusPreviousField;
use crate::NextHistoryQuery;
use crate::PreviousHistoryQuery;
use crate::ReplaceAll;
use crate::ReplaceNext;
use crate::SearchOption;
use crate::SearchOptions;
use crate::SearchSource;
use crate::SelectAllMatches;
use crate::ToggleRegex;
use crate::ToggleReplace;
use crate::buffer_search::registrar::WithResultsOrExternalQuery;
use crate::highlight_query_as_regex;
use crate::search_bar::ActionButtonState;
use crate::search_bar::HistoryNavigationDirection;
use crate::search_bar::render_local_action_button;
use crate::search_bar::render_text_input;
use crate::search_bar::should_navigate_history;

const MAX_BUFFER_SEARCH_HISTORY_SIZE: usize = 50;

use actions::buffer_search::Deploy;
use actions::buffer_search::DeployReplace;
use actions::buffer_search::Dismiss;
use actions::buffer_search::FocusEditor;
use actions::buffer_search::UseSelectionForFind;

enum Event {
    UpdateLocation,
    Dismissed,
}

/// Where the bar goes while it is shown.
const fn shown_location(docked: bool) -> ToolbarItemLocation {
    if docked { ToolbarItemLocation::PrimaryRight } else { ToolbarItemLocation::Floating }
}

#[derive(Debug, PartialEq, Eq)]
enum DockedDismiss {
    ClearQuery,
    FocusItem,
    Propagate,
}

/// A docked bar has nothing to close: dismissing clears the query (and so the matches), then
/// hands focus back to the item. With neither to do, the key belongs to the item.
const fn docked_dismiss(query_empty: bool, query_focused: bool) -> DockedDismiss {
    if !query_empty {
        DockedDismiss::ClearQuery
    } else if query_focused {
        DockedDismiss::FocusItem
    } else {
        DockedDismiss::Propagate
    }
}

pub(crate) fn init(workspace_actions: &mut WorkspaceActions) {
    BufferSearchBar::register(workspace_actions);
}

pub struct BufferSearchBar {
    query_editor: Entity<Editor>,
    query_editor_focused: bool,
    replacement_editor: Entity<Editor>,
    replacement_editor_focused: bool,
    active_searchable_item: Option<Box<dyn SearchableItemHandle>>,
    active_match_index: Option<usize>,

    active_searchable_item_subscriptions: Option<[Subscription; 2]>,

    pending_external_query: Option<(String, SearchOptions)>,
    active_search: Option<Arc<SearchQuery>>,
    searchable_items_with_matches: FxHashMap<Box<dyn WeakSearchableItemHandle>, (AnyMatches, SearchToken)>,
    pending_search: Option<Task<()>>,
    search_options: SearchOptions,
    default_options: SearchOptions,
    query_error: Option<String>,
    dismissed: bool,
    /// The active item keeps the bar in its toolbar row: always shown, never dismissed.
    docked: bool,
    search_history: SearchHistory,
    search_history_cursor: SearchHistoryCursor,
    replace_enabled: bool,
}

impl EventEmitter<Event> for BufferSearchBar {}
impl EventEmitter<ToolbarItemEvent> for BufferSearchBar {}
static BUFFER_SEARCH_BAR_ACTIONS: std::sync::LazyLock<gpui::ActionTable<BufferSearchBar>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<BufferSearchBar>::default();
        t.add(BufferSearchBar::focus_next_field);
        t.add(BufferSearchBar::focus_previous_field);
        t.add(BufferSearchBar::previous_history_query);
        t.add(BufferSearchBar::next_history_query);
        t.add(BufferSearchBar::dismiss);
        t.add(BufferSearchBar::select_next_match);
        t.add(BufferSearchBar::select_prev_match);
        t.add(|this, _: &CopyPath, window, cx| {
            if let Some(active_searchable_item) = &mut this.active_searchable_item {
                active_searchable_item.relay_action(Box::new(CopyPath), window, cx);
            }
        });
        t.add(|this, _: &CopyRelativePath, window, cx| {
            if let Some(active_searchable_item) = &mut this.active_searchable_item {
                active_searchable_item.relay_action(Box::new(CopyRelativePath), window, cx);
            }
        });
        let replacement: fn(&BufferSearchBar, &App) -> bool = |bar, cx| bar.supported_options(cx).replacement;
        t.add_if(replacement, BufferSearchBar::toggle_replace);
        t.add_if(replacement, BufferSearchBar::replace_next);
        t.add_if(replacement, BufferSearchBar::replace_all);
        t.add_if(|bar, cx| bar.supported_options(cx).case, BufferSearchBar::toggle_case_sensitive);
        t.add_if(|bar, cx| bar.supported_options(cx).regex, BufferSearchBar::toggle_regex);
        t
    });

impl Render for BufferSearchBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.dismissed {
            return div().into_any_element();
        }

        let focus_handle = self.focus_handle(cx);
        let searchable::SearchOptions { case, regex, replacement, find_in_results, .. } = self.supported_options(cx);

        let docked = self.docked;
        let placeholder = if find_in_results { "Find in results" } else { "Find" };
        self.query_editor.update(cx, |query_editor, cx| {
            if query_editor.placeholder_text(cx).as_deref() != Some(placeholder) {
                query_editor.set_placeholder_text(placeholder, window, cx);
            }
        });
        self.replacement_editor.update(cx, |editor, cx| {
            if editor.placeholder_text(cx).is_none() {
                editor.set_placeholder_text("Replace with", window, cx);
            }
        });

        let has_query = !self.query(cx).is_empty();
        let match_count = self
            .active_searchable_item
            .as_ref()
            .and_then(|item| self.searchable_items_with_matches.get(&item.downgrade()))
            .map_or(0, |(matches, _)| matches.len());
        // A query that finds nothing (or doesn't parse) turns red and shows no count.
        let no_match = has_query && self.active_match_index.is_none();
        let match_text = self.active_match_index.map(|match_ix| format!("{}/{match_count}", match_ix + 1));

        let show_replace = self.replace_enabled && replacement;
        let in_replace = self.replacement_editor.focus_handle(cx).is_focused(window);

        let theme_colors = theme::theme().colors();
        // The item's own background with a strong edge: it stays apart from whatever it floats
        // over, a multibuffer header included, in both appearances.
        let background = if docked { theme_colors.toolbar_background } else { theme_colors.editor_background };
        let query_focus = self.query_editor.focus_handle(cx);
        let nav_state = || self.active_match_index.is_none().then_some(ActionButtonState::Disabled);
        let divider = || div().flex_none().h_4().w_px().mx_1().bg(theme_colors.border);

        let search_line = h_flex()
            // Docked, the pill's border counts towards the 32px toolbar row.
            .map(|this| if docked { this.h(rems_from_px(30_f32)) } else { this.h_8() })
            .pl_1()
            .pr_1p5()
            .gap_0p5()
            .when(docked, |this| {
                this.child(
                    div().pl_1p5().child(Icon::new(icons::MAGNIFYING_GLASS).size(IconSize::Small).color(Color::Muted)),
                )
            })
            .when(replacement, |this| {
                this.child(render_local_action_button(
                    "buffer-search-bar-toggle",
                    if show_replace { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT },
                    None,
                    "Toggle Replace",
                    &ToggleReplace,
                    focus_handle.clone(),
                    cx,
                    Self::toggle_replace,
                ))
            })
            .child(div().flex_1().min_w_0().pl_1p5().child(render_text_input(
                &self.query_editor,
                no_match.then_some(Color::Error),
                background,
                cx,
            )))
            .when(case, |this| {
                this.child(SearchOption::CaseSensitive.as_button(
                    self.search_options,
                    SearchSource::BufferSearchBar(cx),
                    focus_handle.clone(),
                ))
            })
            .when(regex, |this| {
                this.child(SearchOption::Regex.as_button(
                    self.search_options,
                    SearchSource::BufferSearchBar(cx),
                    focus_handle.clone(),
                ))
            })
            .when_some(match_text, |this, match_text| {
                this.child(
                    div().flex_none().px_1().child(Label::new(match_text).size(LabelSize::Small).color(Color::Muted)),
                )
            })
            // Docked, the bar is idle most of the time: the arrows only come with matches.
            .when(!docked || self.active_match_index.is_some(), |this| {
                this.child(divider())
                    .child(render_local_action_button(
                        "buffer-search-nav-button",
                        icons::CHEVRON_UP,
                        nav_state(),
                        "Select Previous Match",
                        &SelectPreviousMatch,
                        query_focus.clone(),
                        cx,
                        Self::select_prev_match,
                    ))
                    .child(render_local_action_button(
                        "buffer-search-nav-button",
                        icons::CHEVRON_DOWN,
                        nav_state(),
                        "Select Next Match",
                        &SelectNextMatch,
                        query_focus.clone(),
                        cx,
                        Self::select_next_match,
                    ))
            })
            .when(!docked, |this| {
                this.child(render_local_action_button(
                    "buffer-search-close-button",
                    icons::CLOSE,
                    None,
                    "Close Search",
                    &Dismiss,
                    query_focus,
                    cx,
                    Self::dismiss,
                ))
            });

        let replace_line = show_replace.then(|| {
            let focus_handle = self.replacement_editor.read(cx).focus_handle(cx);
            h_flex()
                .h_8()
                // The query row's leading chevron, so both inputs start at the same edge.
                .pl(rems_from_px(28_f32))
                .pr_1p5()
                .gap_0p5()
                .border_t_1()
                .border_color(theme_colors.border_variant)
                .child(div().flex_1().min_w_0().pl_1p5().child(render_text_input(
                    &self.replacement_editor,
                    None,
                    background,
                    cx,
                )))
                .child(divider())
                .child(render_local_action_button(
                    "buffer-search-replace-button",
                    icons::REPLACE_NEXT,
                    None,
                    "Replace Next Match",
                    &ReplaceNext,
                    focus_handle.clone(),
                    cx,
                    Self::replace_next,
                ))
                .child(render_local_action_button(
                    "buffer-search-replace-button",
                    icons::REPLACE_ALL,
                    None,
                    "Replace All Matches",
                    &ReplaceAll,
                    focus_handle,
                    cx,
                    Self::replace_all,
                ))
        });

        let mut key_context = KeyContext::new_with_defaults();
        key_context.add("BufferSearchBar");
        if in_replace {
            key_context.add("in_replace");
        }

        // A docked bar stays one row: the red query is the whole error.
        let query_error_line = self
            .query_error
            .as_ref()
            .filter(|_| !docked)
            .map(|error| div().px_3().pb_1().child(Label::new(error).size(LabelSize::Small).color(Color::Error)));

        let single_row = replace_line.is_none() && query_error_line.is_none();

        v_flex()
            .id("buffer_search")
            .w(rems_from_px(if replacement { 440_f32 } else { 320_f32 }))
            .border_1()
            .map(|this| {
                if docked {
                    // In the toolbar row: flat, with a quiet border, clear of the buttons after it.
                    this.flex_none().mr_2().border_color(theme_colors.border_variant)
                } else {
                    // A minimap is the item's right border as far as the pill goes.
                    this.mr(self
                        .active_searchable_item
                        .as_ref()
                        .map_or(gpui::Pixels::ZERO, |item| item.search_bar_right_inset(cx)))
                        .bg(background)
                        .border_color(theme_colors.border_disabled)
                        .shadow_md()
                }
            })
            // A pill while it is one row, a card once it grows.
            .map(|this| if single_row { this.rounded_full() } else { this.rounded_xl() })
            .overflow_hidden()
            .key_context(key_context)
            .action_table(&cx.entity(), &BUFFER_SEARCH_BAR_ACTIONS)
            .child(search_line)
            .children(query_error_line)
            .children(replace_line)
            .into_any_element()
    }
}

impl Focusable for BufferSearchBar {
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.query_editor.focus_handle(cx)
    }
}

impl ToolbarItemView for BufferSearchBar {
    fn set_active_pane_item(
        &mut self,
        item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        cx.notify();
        self.active_searchable_item_subscriptions.take();
        self.pending_search.take();

        if let Some(item) = self.active_searchable_item.take() {
            item.set_select_search_options(None, cx);
        }
        // Leaving a docked item: the bar must not follow as a floating pill.
        let was_shown = !self.dismissed;
        if std::mem::take(&mut self.docked) {
            self.dismissed = true;
        }

        if let Some(searchable_item_handle) = item.and_then(|item| item.to_searchable_item_handle(cx)) {
            let this = cx.entity().downgrade();

            let search_event_subscription = searchable_item_handle.subscribe_to_search_events(
                window,
                cx,
                Box::new(move |search_event, window, cx| {
                    if let Some(this) = this.upgrade() {
                        this.update(cx, |this, cx| this.on_active_searchable_item_event(search_event, window, cx));
                    }
                }),
            );

            {
                let item_focus_handle = searchable_item_handle.item_focus_handle(cx);

                self.active_searchable_item_subscriptions = Some([
                    search_event_subscription,
                    cx.on_focus(&item_focus_handle, window, |this, window, cx| {
                        if this.query_editor_focused || this.replacement_editor_focused {
                            // no need to read pasteboard since focus came from toolbar
                            return;
                        }

                        cx.defer_in(window, |this, window, cx| {
                            let Some(item) = cx.read_from_find_pasteboard() else {
                                return;
                            };
                            let Some(text) = item.text() else {
                                return;
                            };

                            if this.query(cx) == text {
                                return;
                            }

                            let search_options = item
                                .metadata()
                                .and_then(|m| m.parse().ok())
                                .and_then(SearchOptions::from_bits)
                                .unwrap_or(this.search_options);

                            // Docked, the bar is always up: it only takes the query when asked
                            // (next / previous match), or every focus would start a search.
                            if this.dismissed || this.docked {
                                this.pending_external_query = Some((text, search_options));
                            } else {
                                drop(this.search(&text, Some(search_options), true, window, cx));
                            }
                        });
                    }),
                ]);
            }

            let is_project_search = searchable_item_handle.supported_options(cx).find_in_results;
            if searchable_item_handle.search_bar_docked(cx) {
                // A query left behind by a closed bar would search a view nobody asked to search.
                if !was_shown {
                    self.query_editor.update(cx, |editor, cx| editor.clear(window, cx));
                }
                self.docked = true;
                self.dismissed = false;
                searchable_item_handle.search_bar_visibility_changed(true, window, cx);
            }
            self.active_searchable_item = Some(searchable_item_handle);
            self.sync_select_search_options(cx);
            drop(self.update_matches(true, false, window, cx));
            if !self.is_dismissed() {
                if is_project_search {
                    self.dismiss(&Dismiss, window, cx);
                } else {
                    return self.shown_location();
                }
            }
        }
        ToolbarItemLocation::Hidden
    }
}

impl BufferSearchBar {
    pub(crate) const fn query_editor_focused(&self) -> bool {
        self.query_editor_focused
    }

    fn register(registrar: &mut impl SearchActionsRegistrar) {
        registrar.register_handler(ForDeployed(|this, _: &FocusSearch, window, cx| {
            this.query_editor.focus_handle(cx).focus(window, cx);
            this.select_query(window, cx);
        }));
        registrar.register_handler(ForDeployed(|this, action: &ToggleCaseSensitive, window, cx| {
            if this.supported_options(cx).case {
                this.toggle_case_sensitive(action, window, cx);
            }
        }));
        registrar.register_handler(ForDeployed(|this, action: &ToggleRegex, window, cx| {
            if this.supported_options(cx).regex {
                this.toggle_regex(action, window, cx);
            }
        }));
        registrar.register_handler(ForDeployed(|this, action: &ToggleReplace, window, cx| {
            if this.supported_options(cx).replacement {
                this.toggle_replace(action, window, cx);
            } else {
                cx.propagate();
            }
        }));
        registrar.register_handler(WithResultsOrExternalQuery(|this, action: &SelectNextMatch, window, cx| {
            if this.supported_options(cx).find_in_results {
                cx.propagate();
            } else {
                this.select_next_match(action, window, cx);
            }
        }));
        registrar.register_handler(WithResultsOrExternalQuery(|this, action: &SelectPreviousMatch, window, cx| {
            if this.supported_options(cx).find_in_results {
                cx.propagate();
            } else {
                this.select_prev_match(action, window, cx);
            }
        }));
        registrar.register_handler(WithResultsOrExternalQuery(|this, action: &SelectAllMatches, window, cx| {
            if this.supported_options(cx).find_in_results {
                cx.propagate();
            } else {
                this.select_all_matches(action, window, cx);
            }
        }));
        registrar.register_handler(ForDeployed(|this, _: &Cancel, window, cx| {
            this.dismiss(&Dismiss, window, cx);
        }));
        registrar.register_handler(ForDeployed(|this, _: &Dismiss, window, cx| {
            this.dismiss(&Dismiss, window, cx);
        }));

        // register deploy buffer search for both search bar states, since we want to focus into the search bar
        // when the deploy action is triggered in the buffer.
        registrar.register_handler(ForDeployed(|this, deploy, window, cx| {
            this.deploy(deploy, None, window, cx);
        }));
        registrar.register_handler(ForDismissed(|this, deploy, window, cx| {
            this.deploy(deploy, None, window, cx);
        }));
        registrar.register_handler(ForDeployed(|this, _: &DeployReplace, window, cx| {
            if this.supported_options(cx).find_in_results {
                cx.propagate();
            } else {
                this.deploy(&Deploy::replace(), None, window, cx);
            }
        }));
        registrar.register_handler(ForDismissed(|this, _: &DeployReplace, window, cx| {
            if this.supported_options(cx).find_in_results {
                cx.propagate();
            } else {
                this.deploy(&Deploy::replace(), None, window, cx);
            }
        }));
        registrar.register_handler(ForDeployed(|this, action: &UseSelectionForFind, window, cx| {
            this.use_selection_for_find(action, window, cx);
        }));
        registrar.register_handler(ForDismissed(|this, action: &UseSelectionForFind, window, cx| {
            this.use_selection_for_find(action, window, cx);
        }));
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_use_autoclose(false);
            editor.set_use_selection_highlight(false);
            editor
        });
        cx.subscribe_in(&query_editor, window, Self::on_query_editor_event).detach();
        let replacement_editor = cx.new(|cx| Editor::single_line(window, cx));
        cx.subscribe(&replacement_editor, Self::on_replacement_editor_event).detach();

        let search_options = SearchOptions::NONE;

        let this = Self {
            query_editor,
            query_editor_focused: false,
            replacement_editor,
            replacement_editor_focused: false,
            active_searchable_item: None,
            active_searchable_item_subscriptions: None,
            pending_external_query: None,
            active_match_index: None,
            searchable_items_with_matches: FxHashMap::default(),
            default_options: search_options,
            search_options,
            pending_search: None,
            query_error: None,
            dismissed: true,
            docked: false,
            search_history: SearchHistory::new(
                Some(MAX_BUFFER_SEARCH_HISTORY_SIZE),
                QueryInsertionBehavior::ReplacePreviousIfContains,
            ),
            search_history_cursor: SearchHistoryCursor::default(),
            active_search: None,
            replace_enabled: false,
        };
        this.adjust_query_regex_language(cx);
        this
    }

    const fn is_dismissed(&self) -> bool {
        self.dismissed
    }

    const fn shown_location(&self) -> ToolbarItemLocation {
        shown_location(self.docked)
    }

    fn dismiss_docked(&self, window: &mut Window, cx: &mut Context<Self>) {
        let query_focused = self.query_editor.focus_handle(cx).is_focused(window);
        match docked_dismiss(self.query(cx).is_empty(), query_focused) {
            DockedDismiss::ClearQuery => self.query_editor.update(cx, |editor, cx| editor.clear(window, cx)),
            DockedDismiss::FocusItem => {
                if let Some(item) = self.active_searchable_item.as_ref() {
                    let handle = item.item_focus_handle(cx);
                    self.focus(&handle, window, cx);
                }
            }
            DockedDismiss::Propagate => cx.propagate(),
        }
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.docked {
            self.dismiss_docked(window, cx);
            return;
        }
        self.dismissed = true;
        cx.emit(Event::Dismissed);
        self.query_error = None;
        self.sync_select_search_options(cx);

        for searchable_item in self.searchable_items_with_matches.keys() {
            if let Some(searchable_item) = WeakSearchableItemHandle::upgrade(searchable_item.as_ref(), cx) {
                searchable_item.clear_matches(window, cx);
            }
        }

        if let Some(active_editor) = self.active_searchable_item.as_mut() {
            self.replace_enabled = false;
            active_editor.search_bar_visibility_changed(false, window, cx);
            let handle = active_editor.item_focus_handle(cx);
            self.focus(&handle, window, cx);
        }

        cx.emit(Event::UpdateLocation);
        cx.emit(ToolbarItemEvent::ChangeLocation(ToolbarItemLocation::Hidden));
        cx.notify();
    }

    fn deploy(
        &mut self,
        deploy: &Deploy,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.show(window, cx) {
            self.search_suggested(seed_query_override, window, cx);
            let replace_enabled = deploy.replace_enabled && self.supported_options(cx).replacement;
            self.replace_enabled |= replace_enabled;
            if deploy.focus {
                let mut handle = self.query_editor.focus_handle(cx);
                let mut select_query = true;

                let has_seed_text = self.query_suggestion(seed_query_override, window, cx).is_some();
                if replace_enabled && has_seed_text {
                    handle = self.replacement_editor.focus_handle(cx);
                    select_query = false;
                }

                if select_query {
                    self.select_query(window, cx);
                }

                window.focus(&handle, cx);
            }
            return true;
        }

        cx.propagate();
        false
    }

    pub fn toggle(&mut self, action: &Deploy, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_dismissed() {
            self.deploy(action, None, window, cx);
        } else {
            self.dismiss(&Dismiss, window, cx);
        }
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(handle) = self.active_searchable_item.as_ref() else {
            return false;
        };

        // This isn't a normal setting; it's only applicable to vim search.
        self.search_options.remove(SearchOptions::BACKWARDS);

        self.dismissed = false;
        self.sync_select_search_options(cx);
        self.adjust_query_regex_language(cx);
        handle.search_bar_visibility_changed(true, window, cx);
        cx.notify();
        cx.emit(Event::UpdateLocation);
        cx.emit(ToolbarItemEvent::ChangeLocation(self.shown_location()));
        true
    }

    fn supported_options(&self, cx: &App) -> searchable::SearchOptions {
        self.active_searchable_item.as_ref().map_or_default(|item| item.supported_options(cx))
    }

    // The query editor would otherwise fold itself, so relay the fold-all
    // actions to the searched editor while keeping the focus in the search bar.
    fn search_suggested(
        &mut self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let search = self.query_suggestion(seed_query_override, window, cx).map(|suggestion| {
            let suggestion = if query_is_regex(self.default_options, self.supported_options(cx)) {
                regex::escape(&suggestion)
            } else {
                suggestion
            };
            self.search(&suggestion, Some(self.default_options), true, window, cx)
        });

        let search = search.or_else(|| {
            self.pending_external_query
                .take()
                .map(|(query, options)| self.search(&query, Some(options), true, window, cx))
        });

        if let Some(search) = search {
            cx.spawn_in(window, async move |this, cx| {
                if search.await.is_ok() {
                    this.update_in(cx, |this, window, cx| {
                        if !this.dismissed {
                            this.activate_current_match(window, cx);
                        }
                    })
                } else {
                    Ok(())
                }
            })
            .detach_and_log_err(cx);
        }
    }

    fn activate_current_match(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(match_ix) = self.active_match_index
            && let Some(active_searchable_item) = self.active_searchable_item.as_ref()
            && let Some((matches, token)) = self.searchable_items_with_matches.get(&active_searchable_item.downgrade())
        {
            active_searchable_item.activate_match(match_ix, matches, *token, window, cx);
        }
    }

    fn select_query(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query_editor.update(cx, |query_editor, cx| {
            query_editor.select_all(&SelectAll, window, cx);
        });
    }

    pub fn query(&self, cx: &App) -> String {
        self.query_editor.read(cx).text(cx)
    }

    fn replacement(&self, cx: &App) -> String {
        self.replacement_editor.read(cx).text(cx)
    }

    fn query_suggestion(
        &self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.active_searchable_item
            .as_ref()
            .map(|searchable_item| searchable_item.query_suggestion(seed_query_override, window, cx))
            .filter(|suggestion| !suggestion.is_empty())
    }

    fn search(
        &mut self,
        query: &str,
        options: Option<SearchOptions>,
        add_to_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<()> {
        let options = options.unwrap_or(self.default_options);
        let updated = query != self.query(cx) || self.search_options != options;
        if updated {
            self.query_editor.update(cx, |query_editor, cx| {
                query_editor.buffer().update(cx, |query_buffer, cx| {
                    let len = query_buffer.len(cx);
                    query_buffer.edit([(MultiBufferOffset(0)..len, query)], None, cx);
                });
                query_editor.request_autoscroll(Autoscroll::fit(), cx);
            });
            self.set_search_options(options, cx);
            self.clear_matches(window, cx);

            self.update_find_pasteboard(cx);
            cx.notify();
        }
        self.update_matches(!updated, add_to_history, window, cx)
    }

    fn update_find_pasteboard(&self, cx: &App) {
        cx.write_to_find_pasteboard(gpui::ClipboardItem::new_string_with_metadata(
            self.query(cx),
            self.search_options.bits().to_string(),
        ));
    }

    fn use_selection_for_find(&mut self, _: &UseSelectionForFind, window: &mut Window, cx: &mut Context<Self>) {
        self.deploy(&Deploy { focus: false, replace_enabled: false }, Some(SeedQuery::Always), window, cx);
    }

    fn focus_editor(&self, _: &FocusEditor, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active_editor) = self.active_searchable_item.as_ref() {
            let handle = active_editor.item_focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    pub(crate) fn toggle_search_option(
        &mut self,
        search_option: SearchOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search_options.toggle(search_option);
        self.default_options = self.search_options;
        drop(self.update_matches(false, false, window, cx));
        self.adjust_query_regex_language(cx);
        self.sync_select_search_options(cx);
        cx.notify();
    }

    fn set_search_options(&mut self, search_options: SearchOptions, cx: &mut Context<Self>) {
        self.search_options = search_options;
        self.adjust_query_regex_language(cx);
        self.sync_select_search_options(cx);
        cx.notify();
    }

    fn select_next_match(&mut self, _: &SelectNextMatch, window: &mut Window, cx: &mut Context<Self>) {
        self.select_match(Direction::Next, 1, window, cx);
    }

    fn select_prev_match(&mut self, _: &SelectPreviousMatch, window: &mut Window, cx: &mut Context<Self>) {
        self.select_match(Direction::Prev, 1, window, cx);
    }

    fn select_all_matches(&self, _: &SelectAllMatches, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dismissed
            && self.active_match_index.is_some()
            && let Some(searchable_item) = self.active_searchable_item.as_ref()
            && let Some((matches, token)) = self.searchable_items_with_matches.get(&searchable_item.downgrade())
        {
            searchable_item.select_matches(matches, *token, window, cx);
            self.focus_editor(&FocusEditor, window, cx);
        }
    }

    fn select_match(&mut self, direction: Direction, count: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((query, options)) = self.pending_external_query.take() {
            let search_rx = self.search(&query, Some(options), true, window, cx);
            cx.spawn_in(window, async move |this, cx| {
                if search_rx.await.is_ok() {
                    this.update_in(cx, |this, window, cx| {
                        this.activate_current_match(window, cx);
                    })
                    .ok();
                }
            })
            .detach();

            return;
        }

        if let Some(index) = self.active_match_index
            && let Some(searchable_item) = self.active_searchable_item.as_ref()
            && let Some((matches, token)) = self
                .searchable_items_with_matches
                .get(&searchable_item.downgrade())
                .filter(|(matches, _)| !matches.is_empty())
        {
            let new_match_index =
                searchable_item.match_index_for_direction(matches, index, direction, count, *token, window, cx);
            self.active_match_index = Some(new_match_index);

            searchable_item.update_matches(matches, Some(new_match_index), *token, window, cx);
            searchable_item.activate_match(new_match_index, matches, *token, window, cx);
        }
    }

    fn on_query_editor_event(
        &mut self,
        _editor: &Entity<Editor>,
        event: &editor::EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            editor::EditorEvent::Focused => self.query_editor_focused = true,
            editor::EditorEvent::Blurred => self.query_editor_focused = false,
            editor::EditorEvent::Edited { .. } => {
                self.clear_matches(window, cx);
                let search = self.update_matches(false, true, window, cx);

                cx.spawn_in(window, async move |this, cx| {
                    if search.await.is_ok() {
                        this.update_in(cx, |this, window, cx| {
                            this.activate_current_match(window, cx);

                            this.update_find_pasteboard(cx);
                        })?;
                    }
                    anyhow::Ok(())
                })
                .detach_and_log_err(cx);
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        }
    }

    fn on_replacement_editor_event(&mut self, _: Entity<Editor>, event: &editor::EditorEvent, _: &mut Context<Self>) {
        match event {
            editor::EditorEvent::Focused => self.replacement_editor_focused = true,
            editor::EditorEvent::Blurred => self.replacement_editor_focused = false,
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        }
    }

    fn on_active_searchable_item_event(&mut self, event: &SearchEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SearchEvent::MatchesInvalidated => {
                drop(self.update_matches(false, false, window, cx));
            }
            SearchEvent::ActiveMatchChanged => self.update_match_index(window, cx),
        }
    }

    fn toggle_case_sensitive(&mut self, _: &ToggleCaseSensitive, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_search_option(SearchOptions::CASE_SENSITIVE, window, cx);
    }

    fn toggle_regex(&mut self, _: &ToggleRegex, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_search_option(SearchOptions::REGEX, window, cx);
    }

    fn clear_active_searchable_item_matches(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(active_searchable_item) = self.active_searchable_item.as_ref() {
            self.active_match_index = None;
            self.searchable_items_with_matches.remove(&active_searchable_item.downgrade());
            active_searchable_item.clear_matches(window, cx);
        }
    }

    fn clear_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut active_item_matches = None;
        for (searchable_item, matches) in self.searchable_items_with_matches.drain() {
            if let Some(searchable_item) = WeakSearchableItemHandle::upgrade(searchable_item.as_ref(), cx) {
                if Some(&searchable_item) == self.active_searchable_item.as_ref() {
                    active_item_matches = Some((searchable_item.downgrade(), matches));
                } else {
                    searchable_item.clear_matches(window, cx);
                }
            }
        }

        self.searchable_items_with_matches.extend(active_item_matches);
    }

    fn update_matches(
        &mut self,
        reuse_existing_query: bool,
        add_to_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<()> {
        let (done_tx, done_rx) = oneshot::channel();
        let query = self.query(cx);
        self.pending_search.take();

        self.pending_external_query.take();

        if let Some(active_searchable_item) = self.active_searchable_item.as_ref() {
            self.query_error = None;
            if query.is_empty() {
                self.clear_active_searchable_item_matches(window, cx);
                done_tx.send(()).ok();
                cx.notify();
            } else {
                let query: Arc<_> = if let Some(search) = self.active_search.take().filter(|_| reuse_existing_query) {
                    search
                } else {
                    // Value doesn't matter, we only construct empty matchers with it

                    if query_is_regex(self.search_options, self.supported_options(cx)) {
                        match SearchQuery::regex(
                            query,
                            self.search_options.contains(SearchOptions::WHOLE_WORD),
                            self.search_options.contains(SearchOptions::CASE_SENSITIVE),
                            false,
                            self.search_options.contains(SearchOptions::ONE_MATCH_PER_LINE),
                            PathMatcher::default(),
                            PathMatcher::default(),
                            false,
                            None,
                        ) {
                            Ok(query) => query.with_replacement(self.replacement(cx)),
                            Err(e) => {
                                self.query_error = Some(e.to_string());
                                self.clear_active_searchable_item_matches(window, cx);
                                cx.notify();
                                return done_rx;
                            }
                        }
                    } else {
                        match SearchQuery::text(
                            query,
                            self.search_options.contains(SearchOptions::WHOLE_WORD),
                            self.search_options.contains(SearchOptions::CASE_SENSITIVE),
                            false,
                            PathMatcher::default(),
                            PathMatcher::default(),
                            false,
                            None,
                        ) {
                            Ok(query) => query.with_replacement(self.replacement(cx)),
                            Err(e) => {
                                self.query_error = Some(e.to_string());
                                self.clear_active_searchable_item_matches(window, cx);
                                cx.notify();
                                return done_rx;
                            }
                        }
                    }
                    .into()
                };

                self.active_search = Some(Arc::clone(&query));
                let query_text = query.as_str().to_owned();

                let matches_with_token = active_searchable_item.find_matches_with_token(query, window, cx);

                let active_searchable_item = active_searchable_item.downgrade();
                self.pending_search = Some(cx.spawn_in(window, async move |this, cx| {
                    let (matches, token) = matches_with_token.await;

                    this.update_in(cx, |this, window, cx| {
                        if let Some(active_searchable_item) =
                            WeakSearchableItemHandle::upgrade(active_searchable_item.as_ref(), cx)
                        {
                            this.searchable_items_with_matches
                                .insert(active_searchable_item.downgrade(), (matches, token));

                            this.update_match_index(window, cx);

                            if add_to_history {
                                this.search_history.add(&mut this.search_history_cursor, query_text);
                            }
                            if !this.dismissed {
                                let (matches, token) =
                                    &this.searchable_items_with_matches[&active_searchable_item.downgrade()];
                                if matches.is_empty() {
                                    active_searchable_item.clear_matches(window, cx);
                                } else {
                                    active_searchable_item.update_matches(
                                        matches,
                                        this.active_match_index,
                                        *token,
                                        window,
                                        cx,
                                    );
                                }
                            }
                            done_tx.send(()).ok();
                            cx.notify();
                        }
                    })
                    .log_err();
                }));
            }
        }
        done_rx
    }

    const fn reverse_direction_if_backwards(&self, direction: Direction) -> Direction {
        if self.search_options.contains(SearchOptions::BACKWARDS) { direction.opposite() } else { direction }
    }

    fn update_match_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let direction = self.reverse_direction_if_backwards(Direction::Next);
        let new_index = self.active_searchable_item.as_ref().and_then(|searchable_item| {
            let (matches, token) = self.searchable_items_with_matches.get(&searchable_item.downgrade())?;
            searchable_item.active_match_index(direction, matches, *token, window, cx)
        });
        if new_index != self.active_match_index {
            self.active_match_index = new_index;
            if !self.dismissed
                && let Some(searchable_item) = self.active_searchable_item.as_ref()
                && let Some((matches, token)) = self.searchable_items_with_matches.get(&searchable_item.downgrade())
                && !matches.is_empty()
            {
                searchable_item.update_matches(matches, new_index, *token, window, cx);
            }
            cx.notify();
        }
    }

    fn focus_next_field(&mut self, _: &FocusNextField, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_field(Direction::Next, window, cx);
    }

    fn focus_previous_field(&mut self, _: &FocusPreviousField, window: &mut Window, cx: &mut Context<Self>) {
        self.cycle_field(Direction::Prev, window, cx);
    }

    fn cycle_field(&self, direction: Direction, window: &mut Window, cx: &mut Context<Self>) {
        let mut handles = vec![self.query_editor.focus_handle(cx)];
        if self.replace_enabled {
            handles.push(self.replacement_editor.focus_handle(cx));
        }
        if let Some(item) = self.active_searchable_item.as_ref() {
            handles.push(item.item_focus_handle(cx));
        }
        let Some(current_index) = handles.iter().position(|focus| focus.is_focused(window)) else {
            return;
        };

        let new_index = match direction {
            Direction::Next => (current_index + 1) % handles.len(),
            Direction::Prev if current_index == 0 => handles.len() - 1,
            Direction::Prev => (current_index - 1) % handles.len(),
        };
        let next_focus_handle = &handles[new_index];
        self.focus(next_focus_handle, window, cx);
    }

    fn next_history_query(&mut self, _: &NextHistoryQuery, window: &mut Window, cx: &mut Context<Self>) {
        if !should_navigate_history(&self.query_editor, HistoryNavigationDirection::Next, cx) {
            cx.propagate();
            return;
        }

        if let Some(new_query) = self.search_history.next(&mut self.search_history_cursor).map(str::to_owned) {
            drop(self.search(&new_query, Some(self.search_options), false, window, cx));
        } else if let Some(draft) = self.search_history_cursor.take_draft() {
            drop(self.search(&draft, Some(self.search_options), false, window, cx));
        }
    }

    fn previous_history_query(&mut self, _: &PreviousHistoryQuery, window: &mut Window, cx: &mut Context<Self>) {
        if !should_navigate_history(&self.query_editor, HistoryNavigationDirection::Previous, cx) {
            cx.propagate();
            return;
        }

        if self.query(cx).is_empty()
            && let Some(new_query) = self.search_history.current(&self.search_history_cursor).map(str::to_owned)
        {
            drop(self.search(&new_query, Some(self.search_options), false, window, cx));
            return;
        }

        let current_query = self.query(cx);
        if let Some(new_query) =
            self.search_history.previous(&mut self.search_history_cursor, &current_query).map(str::to_owned)
        {
            drop(self.search(&new_query, Some(self.search_options), false, window, cx));
        }
    }

    fn focus(&self, handle: &gpui::FocusHandle, window: &mut Window, cx: &mut App) {
        window.invalidate_character_coordinates();
        window.focus(handle, cx);
    }

    fn toggle_replace(&mut self, _: &ToggleReplace, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_searchable_item.is_some() {
            self.replace_enabled = !self.replace_enabled;
            let handle = if self.replace_enabled {
                self.replacement_editor.focus_handle(cx)
            } else {
                self.query_editor.focus_handle(cx)
            };
            self.focus(&handle, window, cx);
            cx.notify();
        }
    }

    fn replace_next(&mut self, _: &ReplaceNext, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dismissed
            && self.active_search.is_some()
            && let Some(searchable_item) = self.active_searchable_item.as_ref()
            && let Some(query) = self.active_search.as_ref()
            && let Some((matches, token)) = self.searchable_items_with_matches.get(&searchable_item.downgrade())
        {
            if let Some(active_index) = self.active_match_index {
                let query = query.as_ref().clone().with_replacement(self.replacement(cx));
                searchable_item.replace(active_index, matches, &query, *token, window, cx);
                self.select_next_match(&SelectNextMatch, window, cx);
            }
            cx.stop_propagation();
        }
    }

    fn replace_all(&mut self, _: &ReplaceAll, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dismissed
            && self.active_search.is_some()
            && let Some(searchable_item) = self.active_searchable_item.as_ref()
            && let Some(query) = self.active_search.as_ref()
            && let Some((matches, token)) = self.searchable_items_with_matches.get(&searchable_item.downgrade())
        {
            let query = query.as_ref().clone().with_replacement(self.replacement(cx));
            searchable_item.replace_all(matches, &query, *token, window, cx);
        }
    }

    fn adjust_query_regex_language(&self, cx: &mut App) {
        let is_regex = query_is_regex(self.search_options, self.supported_options(cx));
        highlight_query_as_regex(&self.query_editor, is_regex, cx);
    }

    /// Updates the searchable item's search options to match the
    /// search bar's current settings. This ensures that
    /// editor's `select_next`/ `select_previous` operations respect the buffer
    /// search bar's search options.
    ///
    /// Clears them when the search bar is dismissed so that
    /// only the editor's settings are respected.
    fn sync_select_search_options(&self, cx: &mut Context<Self>) {
        let search_options = if self.dismissed {
            None
        } else {
            Some(SelectSearchOptions {
                case_sensitive: self.search_options.contains(SearchOptions::CASE_SENSITIVE),
                whole_word: self.search_options.contains(SearchOptions::WHOLE_WORD),
            })
        };

        if let Some(active_searchable_item) = self.active_searchable_item.as_ref() {
            active_searchable_item.set_select_search_options(search_options, cx);
        }
    }
}

/// The regex option is a preference kept across items: it only applies where the item supports it.
const fn query_is_regex(options: SearchOptions, supported: searchable::SearchOptions) -> bool {
    options.contains(SearchOptions::REGEX) && supported.regex
}

#[cfg(test)]
mod tests {
    use workspace::ToolbarItemLocation;

    use super::DockedDismiss;
    use super::SearchOptions;
    use super::docked_dismiss;
    use super::query_is_regex;
    use super::searchable;
    use super::shown_location;

    #[test]
    fn regex_only_applies_where_the_item_supports_it() {
        let literal_only = searchable::SearchOptions::default();
        let regex = searchable::SearchOptions { regex: true, ..literal_only };
        assert!(query_is_regex(SearchOptions::REGEX, regex));
        assert!(!query_is_regex(SearchOptions::REGEX, literal_only));
        assert!(!query_is_regex(SearchOptions::NONE, regex));
    }

    #[test]
    fn docked_bar_sits_in_the_toolbar_row() {
        assert_eq!(shown_location(true), ToolbarItemLocation::PrimaryRight);
        assert_eq!(shown_location(false), ToolbarItemLocation::Floating);
    }

    #[test]
    fn docked_dismiss_clears_then_returns_focus() {
        assert_eq!(docked_dismiss(false, true), DockedDismiss::ClearQuery);
        assert_eq!(docked_dismiss(false, false), DockedDismiss::ClearQuery);
        assert_eq!(docked_dismiss(true, true), DockedDismiss::FocusItem);
        assert_eq!(docked_dismiss(true, false), DockedDismiss::Propagate);
    }
}
