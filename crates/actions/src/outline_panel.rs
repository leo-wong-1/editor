gpui::actions!(
    outline_panel,
    [
        /// Collapses all entries in the outline tree.
        pub CollapseAllEntries,
        /// Collapses the currently selected entry.
        pub CollapseSelectedEntry,
        /// Expands all entries in the outline tree.
        pub ExpandAllEntries,
        /// Expands the currently selected entry.
        pub ExpandSelectedEntry,
        /// Folds the selected directory.
        pub FoldDirectory,
        /// Opens the selected entry in the editor.
        pub OpenSelectedEntry,
        /// Reveals the selected item in the system file manager.
        pub RevealInFileManager,
        /// Scroll half a page upwards
        pub ScrollUp,
        /// Scroll half a page downwards
        pub ScrollDown,
        /// Scroll until the cursor displays at the center
        pub ScrollCursorCenter,
        /// Scroll until the cursor displays at the top
        pub ScrollCursorTop,
        /// Scroll until the cursor displays at the bottom
        pub ScrollCursorBottom,
        /// Selects the parent of the current entry.
        pub SelectParent,
        /// Toggles the pin status of the active editor.
        pub ToggleActiveEditorPin,
        /// Unfolds the selected directory.
        pub UnfoldDirectory,
        /// Toggles the outline panel.
        pub Toggle,
        /// Toggles focus on the outline panel.
        pub ToggleFocus,
    ]
);
