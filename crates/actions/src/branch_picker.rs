gpui::actions!(
    branch_picker,
    [
        /// Deletes the selected git branch. For a remote-tracking branch, this only removes the local tracking ref.
        pub DeleteBranch,
        /// For a remote-tracking branch, this only removes the local tracking ref.
        pub ForceDeleteBranch,
        /// Show all branches.
        pub ShowAllBranches,
        /// Show only local branches.
        pub ShowLocalBranches,
        /// Show only remote branches.
        pub ShowRemoteBranches,
        /// Cycle through branch filters.
        pub CycleBranchFilter,
        /// Toggles the branch filter menu.
        pub ToggleFilterMenu,
    ]
);
