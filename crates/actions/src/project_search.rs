gpui::actions!(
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
        pub OpenTextFinder,
    ]
);
