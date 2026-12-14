gpui::actions!(
    project_panel,
    [
        /// Selects the next entry with diagnostics.
        pub SelectNextDiagnostic,
        /// Selects the previous entry with diagnostics.
        pub SelectPrevDiagnostic,
        /// Toggles the project panel.
        pub Toggle,
        /// Toggles focus on the project panel.
        pub ToggleFocus,
        /// Expands the selected entry in the project tree.
        pub ExpandSelectedEntry,
        /// Collapses the selected entry in the project tree.
        pub CollapseSelectedEntry,
        /// Collapses the selected entry and its children in the project tree.
        pub CollapseSelectedEntryAndChildren,
        /// Expands the selected entry and its children in the project tree.
        pub ExpandSelectedEntryAndChildren,
        /// Collapses all entries in the project tree.
        pub CollapseAllEntries,
        /// Expands all entries in the project tree.
        pub ExpandAllEntries,
        /// Creates a new directory.
        pub NewDirectory,
        /// Creates a new file.
        pub NewFile,
        /// Copies the selected file or directory.
        pub Copy,
        /// Duplicates the selected file or directory.
        pub Duplicate,
        /// Reveals the selected item in the system file manager.
        pub RevealInFileManager,
        /// Removes the selected folder from the project.
        pub RemoveFromProject,
        /// Cuts the selected file or directory.
        pub Cut,
        /// Pastes the previously cut or copied item.
        pub Paste,
        /// Renames the selected file or directory.
        pub Rename,
        /// Opens the selected file in the editor.
        pub Open,
        /// Opens the selected file in a permanent tab.
        pub OpenPermanent,
        /// Opens the selected file in a vertical split.
        pub OpenSplitVertical,
        /// Opens the selected file in a horizontal split.
        pub OpenSplitHorizontal,
        /// Toggles visibility of git-ignored files.
        pub ToggleHideGitIgnore,
        /// Toggles visibility of hidden files.
        pub ToggleHideHidden,
        /// Starts a new search in the selected directory.
        pub NewSearchInDirectory,
        /// Unfolds the selected directory.
        pub UnfoldDirectory,
        /// Folds the selected directory.
        pub FoldDirectory,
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
        /// Selects the parent directory.
        pub SelectParent,
        /// Selects the next entry with git changes.
        pub SelectNextGitEntry,
        /// Selects the previous entry with git changes.
        pub SelectPrevGitEntry,
        /// Selects the next directory.
        pub SelectNextDirectory,
        /// Selects the previous directory.
        pub SelectPrevDirectory,
        /// Opens a diff view to compare two marked files.
        pub CompareMarkedFiles,
        /// Undoes the last file operation.
        pub Undo,
        /// Redoes the last undone file operation.
        pub Redo,
        /// Opens a markdown preview for the selected file.
        pub OpenMarkdownPreview,
        /// Opens the context menu for the selected entry.
        pub OpenContextMenu,
    ]
    with_fields [
        Delete,
    ]
);

/// Moves the selected files or directories to the system trash. Undoable.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct Delete {
    pub skip_prompt: bool,
}
