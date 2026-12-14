gpui::actions!(
    search,
    [
        /// Focuses on the search input field.
        pub FocusSearch,
        /// Selects the next search match.
        pub SelectNextMatch,
        /// Selects the previous search match.
        pub SelectPreviousMatch,
        /// Toggles case-sensitive search.
        pub ToggleCaseSensitive,
        /// Toggles searching in ignored files.
        pub ToggleIncludeIgnored,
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
    no_register [
        NewSearchInDirectory,
    ]
);

/// Internal forwarding target: the keybindable entry point is `project_panel::NewSearchInDirectory`,
/// which resolves the selected directory and dispatches this.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct NewSearchInDirectory {
    pub directory: String,
}
