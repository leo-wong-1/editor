gpui::actions!(
    git_panel,
    [
        // Shared by the git panel's changes list and the Git History changed files list.
        /// Expands the selected entry to show its children.
        pub ExpandSelectedEntry,
        /// Collapses the selected entry to hide its children.
        pub CollapseSelectedEntry,
        /// Toggles focus on the git panel.
        pub ToggleFocus,
        /// Closes the git panel.
        pub Close,
        /// Toggles the git panel.
        pub Toggle,
        /// Focuses on the commit message editor.
        pub FocusEditor,
        /// Focuses on the changes list.
        pub FocusChanges,
        /// Select next git panel menu item, and show it in the diff view
        pub NextEntry,
        /// Select previous git panel menu item, and show it in the diff view
        pub PreviousEntry,
        /// Select first git panel menu item, and show it in the diff view
        pub FirstEntry,
        /// Select last git panel menu item, and show it in the diff view
        pub LastEntry,
        /// Toggles showing entries in tree vs flat view.
        pub ToggleTreeView,
    ]
);
