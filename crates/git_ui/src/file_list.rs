//! Changed-file rows shared by the git panel, the diff views and the commit details.

use git::RepoPath;
use git::status::DiffStat;
use git::status::FileStatus;
use git::status::StageStatus;
use gpui::Pixels;
use gpui::Rems;
use gpui::actions;
use gpui::px;
use gpui::rems;

// TODO: We should revise this part. It seems the indentation width is not aligned with the one in project panel
pub(crate) const TREE_INDENT: f32 = 16.0;
// Horizontal offset that aligns the tree indent guides with the row icon column.
pub(crate) const INDENT_GUIDE_LEFT_OFFSET: Pixels = px(19.);
/// Changed-file row height, shared with the Git History changed files list.
pub(crate) const LIST_ITEM_HEIGHT: Rems = rems(1.75);

// Shared by the git panel's changes list and the Git History changed files list.
actions!(
    git_panel,
    [
        /// Expands the selected entry to show its children.
        pub ExpandSelectedEntry,
        /// Collapses the selected entry to hide its children.
        pub CollapseSelectedEntry,
    ]
);

#[derive(Debug, PartialEq, Eq, Clone)]
pub(crate) struct GitStatusEntry {
    pub(crate) repo_path: RepoPath,
    pub(crate) status: FileStatus,
    pub(crate) staging: StageStatus,
    pub(crate) diff_stat: Option<DiffStat>,
}

impl GitStatusEntry {
    pub(crate) fn display_name(&self) -> String {
        self.repo_path.file_name().map_or_else(|| self.repo_path.display().to_owned(), |name| name.to_owned())
    }

    pub(crate) fn parent_dir(&self) -> Option<String> {
        self.repo_path.parent().map(|parent| parent.display().to_owned())
    }
}
