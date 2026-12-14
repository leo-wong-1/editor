gpui::actions!(
    worktree_picker,
    [
        /// Deletes the selected git worktree.
        pub DeleteWorktree,
        /// Force deletes the selected git worktree.
        pub ForceDeleteWorktree,
    ]
);
