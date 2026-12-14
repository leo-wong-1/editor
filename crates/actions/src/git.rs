use std::path::PathBuf;

gpui::actions!(
    git,
    [
        /// Checks out a different git branch.
        pub CheckoutBranch,
        /// Switches to a different git branch.
        pub Switch,
        /// Selects a different repository.
        pub SelectRepo,
        /// Opens the git branch selector.
        pub Branch,
        /// Shows uncommitted changes across the project.
        pub ViewUncommittedChanges,
        /// Opens the git stash selector.
        pub ViewStash,
        /// Opens the git worktree selector.
        pub Worktree,
        // per-hunk
        /// Toggles the staged state of the hunk or status entry at cursor.
        pub ToggleStaged,
        /// Stage status entries between an anchor entry and the cursor.
        pub StageRange,
        /// Stages the current hunk and moves to the next one.
        pub StageAndNext,
        /// Unstages the current hunk and moves to the next one.
        pub UnstageAndNext,
        /// Restores the selected hunks to their original state.
        pub Restore,
        /// Restores the selected hunks to their original state and moves to the
        /// next one.
        pub RestoreAndNext,
        // per-file
        /// Shows git blame information for the current file.
        pub Blame,
        /// Shows the git history for the selected file, folder, or project.
        pub FileHistory,
        /// Opens the selected file in the editor without a diff view.
        pub OpenFile,
        /// Stages the current file.
        pub StageFile,
        /// Unstages the current file.
        pub UnstageFile,
        // repo-wide
        /// Stages all changes in the repository.
        pub StageAll,
        /// Unstages all changes in the repository.
        pub UnstageAll,
        /// Stashes all changes in the repository, including untracked files.
        pub StashAll,
        /// Stashes tracked changes in the repository, leaving untracked files in place.
        pub StashTracked,
        /// Pops the most recent stash.
        pub StashPop,
        /// Apply the most recent stash.
        pub StashApply,
        /// Restores all tracked files to their last committed state.
        pub RestoreTrackedFiles,
        /// Deletes all untracked files (moves them to the system trash).
        pub DeleteUntrackedFiles,
        /// Undoes the last commit, keeping changes in the working directory.
        pub Uncommit,
        /// Pushes commits to the remote repository.
        pub Push,
        /// Pushes commits and every local tag to the remote repository.
        pub PushWithTags,
        /// Pulls with rebase, carrying uncommitted changes across via autostash.
        pub Pull,
        /// Continues a rebase that stopped on conflicts.
        pub RebaseContinue,
        /// Aborts a rebase that stopped on conflicts, restoring the state before it.
        pub RebaseAbort,
        /// Fetches changes from the remote repository.
        pub Fetch,
        /// Creates a new commit with staged changes.
        pub Commit,
        /// Runs the next commit with `git commit --no-verify`.
        pub SkipHooks,
        /// Amends the last commit with staged changes.
        pub Amend,
        /// Enable the --signoff option.
        pub Signoff,
        /// Cancels the current git operation.
        pub Cancel,
        /// Toggles whether the commit message editor fills all the available
        /// vertical space within the git panel.
        pub ToggleFillCommitEditor,
        /// Toggles whether the commit message editor is shown in the git panel.
        pub ToggleCommitEditor,
        /// Opens all modified files in the editor.
        pub OpenModifiedFiles,
        /// Opens the current file in a solo diff view.
        pub OpenFileDiff,
        pub ViewCommit,
        /// Adds a file to .gitignore.
        pub AddToGitignore,
        /// Adds a file to the repository's .git/info/exclude.
        pub AddToGitInfoExclude,
        /// Copies the current branch name to the clipboard.
        pub CopyBranchName,
        /// Creates a tag at HEAD.
        pub CreateTagAtHead,
        pub ApplyCurrentStash,
        pub PopCurrentStash,
        pub DropCurrentStash,
        /// Shows working changes relative to HEAD.
        pub Diff,
        /// Adds files to the git staging area.
        pub Add,
        /// Compare with a specific branch
        pub CompareWithBranch,
        /// Shows the diff between the working directory and your default
        /// branch (typically main or master).
        pub DiffBranch,
        /// Renames a git branch.
        pub RenameBranch,
    ]
    with_fields [
        RestoreFile,
    ]
    no_build [
        CreateWorktree,
        SwitchWorktree,
        OpenWorktreeInNewWindow,
    ]
);

/// The worktree is always created detached; a branch can be created afterwards
/// from the worktree itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum NewWorktreeBranchTarget {
    /// Create a detached worktree from the current HEAD.
    #[default]
    CurrentBranch,
    /// Create a detached worktree at the tip of an existing branch.
    ExistingBranch { name: String },
    /// Create a detached worktree at the tip of a remote-tracking branch.
    RemoteBranch { remote_name: String, branch_name: String },
}

/// Creates a new git worktree and switches the workspace to it.
/// Dispatched by the unified worktree picker when the user selects a "Create new worktree" entry.
#[derive(Clone, PartialEq, Eq)]
pub struct CreateWorktree {
    /// When this is None, ed will randomly generate a worktree name.
    pub worktree_name: Option<String>,
    pub branch_target: NewWorktreeBranchTarget,
}

/// Switches the workspace to an existing linked worktree.
/// Dispatched by the unified worktree picker when the user selects an existing worktree.
#[derive(Clone, PartialEq, Eq)]
pub struct SwitchWorktree {
    pub path: PathBuf,
    pub display_name: String,
}

/// Opens an existing worktree in a new window.
/// Dispatched by the worktree picker's "Open in New Window" button.
#[derive(Clone, PartialEq, Eq)]
pub struct OpenWorktreeInNewWindow {
    pub path: PathBuf,
}

/// Restores a file to its last committed state, discarding local changes.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RestoreFile {
    pub skip_prompt: bool,
}
