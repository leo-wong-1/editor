use actions::search::ToggleCaseSensitive;
use actions::search::ToggleIncludeIgnored;
use bitflags::bitflags;
pub use buffer_search::BufferSearchBar;
use gpui::Action;
use gpui::App;
use gpui::ClickEvent;
use gpui::Context;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::IntoElement;
use gpui::actions;
use icons::IconName;
use project::search::SearchQuery;
pub use project_search::ProjectSearchView;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::IconButton;
use ui::IconButtonShape;
use ui::Toggleable as _;
use ui::Tooltip;
use util::paths::PathMatcher;
use workspace::WorkspaceActions;

use crate::project_search::ProjectSearchBar;

pub mod buffer_search;
pub mod project_search;
pub(crate) mod search_bar;
pub mod search_status_button;

pub fn init(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
    buffer_search::init(workspace_actions);
    project_search::init(workspace_actions, cx);
    project_search::text_finder::init(workspace_actions);
}

actions!(
    search,
    [
        /// Toggles whole word matching.
        pub ToggleWholeWord,
        /// Toggles regular expression mode.
        pub ToggleRegex,
        /// Toggles the replace interface.
        pub ToggleReplace,
        /// Selects all search matches.
        pub SelectAllMatches,
        /// Navigates to the next query in search history.
        pub NextHistoryQuery,
        /// Navigates to the previous query in search history.
        pub PreviousHistoryQuery,
        /// Replaces all matches.
        pub ReplaceAll,
        /// Replaces the next match.
        pub ReplaceNext,
        /// Moves focus to the next input of the search bar.
        pub FocusNextField,
        /// Moves focus to the previous input of the search bar.
        pub FocusPreviousField,
    ]
);

bitflags! {
    #[derive(Debug, PartialEq, Eq, Clone, Copy, Default)]
    pub struct SearchOptions: u8 {
        // lint: expect(excess_visibility) visibility is written by the `bitflags!` macro
        const NONE = 0;
        // lint: expect(excess_visibility) visibility is written by the `bitflags!` macro
        const WHOLE_WORD = 1 << SearchOption::WholeWord as u8;
        // lint: expect(excess_visibility) visibility is written by the `bitflags!` macro
        const CASE_SENSITIVE = 1 << SearchOption::CaseSensitive as u8;
        // lint: expect(excess_visibility) visibility is written by the `bitflags!` macro
        const INCLUDE_IGNORED = 1 << SearchOption::IncludeIgnored as u8;
        // lint: expect(excess_visibility) visibility is written by the `bitflags!` macro
        const REGEX = 1 << SearchOption::Regex as u8;
        // lint: expect(excess_visibility) visibility is written by the `bitflags!` macro
        const ONE_MATCH_PER_LINE = 1 << SearchOption::OneMatchPerLine as u8;
        /// If set, reverse direction when finding the active match
        // lint: expect(excess_visibility) visibility is written by the `bitflags!` macro
        const BACKWARDS = 1 << SearchOption::Backwards as u8;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum SearchOption {
    WholeWord = 0,
    CaseSensitive,
    IncludeIgnored,
    Regex,
    OneMatchPerLine,
    Backwards,
}

const REPLACE_PLACEHOLDER: &str = "Replace in project…";
const INCLUDE_PLACEHOLDER: &str = "Include: e.g. src/**/*.rs";
const EXCLUDE_PLACEHOLDER: &str = "Exclude: e.g. vendor/*, *.lock";

enum SearchSource<'a, 'b> {
    BufferSearchBar(&'a Context<'b, BufferSearchBar>),
    Project(&'a Context<'b, ProjectSearchBar>),
}

impl SearchSource<'_, '_> {
    const fn discriminant(&self) -> u32 {
        match self {
            SearchSource::BufferSearchBar(_) => 1,
            SearchSource::Project(_) => 2,
        }
    }
}

impl SearchOption {
    const fn as_options(self) -> SearchOptions {
        SearchOptions::from_bits(1 << self as u8).expect("each option is a valid flag")
    }

    const fn label(self) -> &'static str {
        match self {
            SearchOption::WholeWord => "Match Whole Words",
            SearchOption::CaseSensitive => "Match Case Sensitivity",
            SearchOption::IncludeIgnored => "Also search files ignored by configuration",
            SearchOption::Regex => "Use Regular Expressions",
            SearchOption::OneMatchPerLine => "One Match Per Line",
            SearchOption::Backwards => "Search Backwards",
        }
    }

    fn icon(self) -> IconName {
        match self {
            SearchOption::WholeWord => IconName::WholeWord,
            SearchOption::CaseSensitive => IconName::CaseSensitive,
            SearchOption::IncludeIgnored => IconName::FileIgnored,
            SearchOption::Regex => IconName::Regex,
            // lint: expect(wildcard_match) only some variants matter here
            _ => panic!("{self:?} is not a named SearchOption"),
        }
    }

    fn to_toggle_action(self) -> &'static dyn Action {
        match self {
            SearchOption::WholeWord => &ToggleWholeWord,
            SearchOption::CaseSensitive => &ToggleCaseSensitive,
            SearchOption::IncludeIgnored => &ToggleIncludeIgnored,
            SearchOption::Regex => &ToggleRegex,
            // lint: expect(wildcard_match) only some variants matter here
            _ => panic!("{self:?} is not a toggle action"),
        }
    }

    fn as_button(
        &self,
        active: SearchOptions,
        search_source: SearchSource,
        focus_handle: FocusHandle,
    ) -> impl IntoElement {
        let action = self.to_toggle_action();
        let label = self.label();

        IconButton::new((label, search_source.discriminant()), self.icon())
            .map(|button| match search_source {
                SearchSource::BufferSearchBar(cx) => {
                    let focus_handle = focus_handle.clone();
                    let options = self.as_options();
                    button.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        window.focus(&focus_handle, cx);
                        this.toggle_search_option(options, window, cx);
                    }))
                }
                SearchSource::Project(cx) => {
                    let options = self.as_options();
                    button.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.toggle_search_option(options, window, cx);
                    }))
                }
            })
            .shape(IconButtonShape::Square)
            .toggle_state(active.contains(self.as_options()))
            .tooltip(move |_window, cx| Tooltip::for_action_in(label, action, &focus_handle, cx))
    }
}

impl SearchOptions {
    pub const fn none() -> SearchOptions {
        SearchOptions::NONE
    }

    fn from_query(query: &SearchQuery) -> SearchOptions {
        let mut options = SearchOptions::NONE;
        options.set(SearchOptions::WHOLE_WORD, query.whole_word());
        options.set(SearchOptions::CASE_SENSITIVE, query.case_sensitive());
        options.set(SearchOptions::INCLUDE_IGNORED, query.include_ignored());
        options.set(SearchOptions::REGEX, query.is_regex());
        options
    }

    /// Build a [`SearchQuery`] from these options, selecting the regex or text
    /// constructor based on [`SearchOptions::REGEX`]. Inverse of
    /// [`SearchOptions::from_query`].
    fn build_query(
        self,
        query: impl ToString,
        files_to_include: PathMatcher,
        files_to_exclude: PathMatcher,
        match_full_paths: bool,
        buffers: Option<Vec<Entity<language::Buffer>>>,
    ) -> anyhow::Result<SearchQuery> {
        if self.contains(SearchOptions::REGEX) {
            SearchQuery::regex(
                query,
                self.contains(SearchOptions::WHOLE_WORD),
                self.contains(SearchOptions::CASE_SENSITIVE),
                self.contains(SearchOptions::INCLUDE_IGNORED),
                self.contains(SearchOptions::ONE_MATCH_PER_LINE),
                files_to_include,
                files_to_exclude,
                match_full_paths,
                buffers,
            )
        } else {
            SearchQuery::text(
                query,
                self.contains(SearchOptions::WHOLE_WORD),
                self.contains(SearchOptions::CASE_SENSITIVE),
                self.contains(SearchOptions::INCLUDE_IGNORED),
                files_to_include,
                files_to_exclude,
                match_full_paths,
                buffers,
            )
        }
    }
}

/// Highlights a search query editor with the fallback regex syntax while regex
/// mode is on.
pub(crate) fn highlight_query_as_regex(query_editor: &Entity<editor::Editor>, regex: bool, cx: &mut App) {
    let Some(query_buffer) = query_editor.read(cx).buffer().read(cx).as_singleton() else {
        return;
    };
    query_buffer.update(cx, |query_buffer, cx| {
        query_buffer.set_fallback_syntax(regex.then_some("regex"), cx);
    });
}
