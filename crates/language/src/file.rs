use std::any::Any;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use fs::MTime;
use gpui::App;
use gpui::Task;
use path::rel_path::RelPath;

use crate::WorktreeId;

/// The file associated with a buffer.
pub trait File: Send + Sync + Any {
    /// Returns the [`LocalFile`] associated with this file, if the
    /// file is local.
    fn as_local(&self) -> Option<&dyn LocalFile>;

    /// Returns whether the file is new, exists in storage, or has been deleted. Includes metadata
    /// only available in some states, such as modification time.
    fn disk_state(&self) -> DiskState;

    /// Returns the path of this file relative to the worktree's root directory.
    fn path(&self) -> &Arc<RelPath>;

    /// Returns the path of this file relative to the worktree's parent directory (this means it
    /// includes the name of the worktree's root folder).
    fn full_path(&self, cx: &App) -> PathBuf;

    /// Returns the absolute path to this file on disk, if it has one.
    fn file_system_abs_path(&self, cx: &App) -> Option<PathBuf> {
        self.as_local().map(|file| file.abs_path(cx))
    }

    /// Returns the last component of this handle's absolute path. If this handle refers to the root
    /// of its worktree, then this method will return the name of the worktree itself.
    fn file_name<'a>(&'a self, cx: &'a App) -> &'a str;

    /// Returns the id of the worktree to which this file belongs.
    ///
    /// This is needed for looking up project-specific settings.
    fn worktree_id(&self, cx: &App) -> WorktreeId;

    fn can_open(&self) -> bool {
        true
    }

    /// Returns whether this file belongs to a worktree shown as a project root.
    /// Files elsewhere (e.g. external library sources) are labeled by their full path.
    fn is_in_visible_worktree(&self, _cx: &App) -> bool {
        true
    }

    /// Whether `other` shows the same content, so its tab can be reused. Only
    /// for files outside the project (e.g. a file at a commit), whose buffers
    /// are built per view; project files share one buffer already.
    fn is_same_file(&self, _other: &dyn File) -> bool {
        false
    }
}

/// The file's storage status - whether it's stored (`Present`), and if so when it was last
/// modified. In the case where the file is not stored, it can be either `New` or `Deleted`. In the
/// UI these two states are distinguished. For example, the buffer tab does not display a deletion
/// indicator for new files.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DiskState {
    /// File created in ed that has not been saved.
    New,
    /// File present on the filesystem.
    Present { mtime: MTime, size: u64 },
    /// Deleted file that was previously present.
    Deleted,
    /// An old version of a file that was previously present
    /// usually from a version control system. e.g. A git blob.
    Historic { was_deleted: bool },
}

impl DiskState {
    /// Returns the file's last known modification time on disk.
    pub const fn mtime(self) -> Option<MTime> {
        match self {
            DiskState::New => None,
            DiskState::Present { mtime, .. } => Some(mtime),
            DiskState::Deleted => None,
            DiskState::Historic { .. } => None,
        }
    }

    pub const fn exists(&self) -> bool {
        match self {
            DiskState::New => false,
            DiskState::Present { .. } => true,
            DiskState::Deleted => false,
            DiskState::Historic { .. } => false,
        }
    }

    /// Returns true if this state represents a deleted file.
    pub const fn is_deleted(&self) -> bool {
        match self {
            DiskState::Deleted => true,
            DiskState::Historic { was_deleted } => *was_deleted,
            DiskState::New | DiskState::Present { .. } => false,
        }
    }
}

/// The file associated with a buffer, in the case where the file is on the local disk.
pub trait LocalFile: File {
    /// Returns the absolute path of this file.
    fn abs_path(&self, cx: &App) -> PathBuf;

    /// Loads the file's contents from disk.
    fn load_bytes(&self, cx: &App) -> Task<Result<Vec<u8>>>;
}

#[cfg(test)]
mod tests {
    use super::DiskState;

    #[test]
    fn disk_state_queries() {
        assert!(!DiskState::New.exists());
        assert!(!DiskState::New.is_deleted());
        assert_eq!(DiskState::New.mtime(), None);
        assert!(DiskState::Deleted.is_deleted());
        assert!(!DiskState::Deleted.exists());
        assert!(DiskState::Historic { was_deleted: true }.is_deleted());
        assert!(!DiskState::Historic { was_deleted: false }.is_deleted());
        assert!(!DiskState::Historic { was_deleted: false }.exists());
    }
}
