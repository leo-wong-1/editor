gpui::actions!(
    git_graph,
    [
        /// Switches the window to Git History mode and brings the active
        /// repository's graph to the front, even over its own commit tabs.
        pub Open,
        /// Copies the short SHA of the selected commit to the clipboard.
        pub CopyCommitSha,
        /// Copies a tag from the selected commit to the clipboard.
        pub CopyCommitTag,
        /// Opens the commit view for the selected commit.
        pub OpenCommitView,
        /// Toggles the selected commit's changed files between flat and tree views.
        pub ToggleChangedFilesView,
        /// Focuses the search field.
        pub FocusSearch,
        /// Focuses the next git graph tab stop.
        pub FocusNextTabStop,
        /// Focuses the previous git graph tab stop.
        pub FocusPreviousTabStop,
        /// Selects a commit half a page above the current selection.
        pub ScrollUp,
        /// Selects a commit half a page below the current selection.
        pub ScrollDown,
        /// Rereads the repository's refs and reloads the commits.
        pub Refresh,
        /// Extends the selection to the commit above, for a combined diff.
        pub ExtendSelectionUp,
        /// Extends the selection to the commit below, for a combined diff.
        pub ExtendSelectionDown,
    ]
    no_build [
        OpenAtCommit,
    ]
);

/// Opens the Git Graph Tab at a specific commit.
#[derive(Clone, PartialEq, Eq)]
pub struct OpenAtCommit {
    pub sha: String,
    /// The commit's repository; the active repository when omitted.
    pub repo_id: Option<u64>,
}
