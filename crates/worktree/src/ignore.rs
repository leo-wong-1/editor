use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;

use ignore::gitignore::Gitignore;

#[derive(Clone, Debug)]
pub(crate) struct IgnoreStack {
    pub(crate) repo_root: Option<Arc<Path>>,
    /// Repository root, or the worktree root outside any repository; global ignores match relative to it.
    pub(crate) global_ignore_root: Option<Arc<Path>>,
    top: Arc<IgnoreStackEntry>,
}

#[derive(Debug)]
enum IgnoreStackEntry {
    None,
    Global { ignore: Arc<Gitignore> },
    RepoExclude { ignore: Arc<Gitignore>, parent: Arc<IgnoreStackEntry> },
    Some { abs_base_path: Arc<Path>, ignore: Arc<Gitignore>, parent: Arc<IgnoreStackEntry> },
    All,
}

#[derive(Debug)]
pub(crate) enum IgnoreKind {
    Gitignore(Arc<Path>),
    RepoExclude,
}

impl IgnoreStack {
    pub(crate) fn none() -> Self {
        Self { repo_root: None, global_ignore_root: None, top: Arc::new(IgnoreStackEntry::None) }
    }

    pub(crate) fn all() -> Self {
        Self { repo_root: None, global_ignore_root: None, top: Arc::new(IgnoreStackEntry::All) }
    }

    pub(crate) fn global(ignore: Arc<Gitignore>) -> Self {
        Self { repo_root: None, global_ignore_root: None, top: Arc::new(IgnoreStackEntry::Global { ignore }) }
    }

    pub(crate) fn append(self, kind: IgnoreKind, ignore: Arc<Gitignore>) -> Self {
        let top = match self.top.as_ref() {
            IgnoreStackEntry::All => Arc::clone(&self.top),
            IgnoreStackEntry::None
            | IgnoreStackEntry::Global { .. }
            | IgnoreStackEntry::RepoExclude { .. }
            | IgnoreStackEntry::Some { .. } => Arc::new(match kind {
                IgnoreKind::Gitignore(abs_base_path) => {
                    IgnoreStackEntry::Some { abs_base_path, ignore, parent: Arc::clone(&self.top) }
                }
                IgnoreKind::RepoExclude => IgnoreStackEntry::RepoExclude { ignore, parent: Arc::clone(&self.top) },
            }),
        };
        Self { repo_root: self.repo_root, global_ignore_root: self.global_ignore_root, top }
    }

    pub(crate) fn is_abs_path_ignored(&self, abs_path: &Path, is_dir: bool) -> bool {
        if is_dir && abs_path.file_name() == Some(OsStr::new(".git")) {
            return true;
        }

        match self.top.as_ref() {
            IgnoreStackEntry::None => false,
            IgnoreStackEntry::All => true,
            IgnoreStackEntry::Global { ignore } => {
                let combined_path;
                let abs_path = if let Some(global_ignore_root) = self.global_ignore_root.as_ref() {
                    let Ok(relative_path) = abs_path.strip_prefix(global_ignore_root) else {
                        // The provided absolute path is outside of the repository or
                        // worktree and cannot be ignored by this global ignore.
                        return false;
                    };

                    combined_path = ignore.path().join(relative_path);
                    &combined_path
                } else {
                    abs_path
                };
                match ignore.matched(abs_path, is_dir) {
                    ignore::Match::None | ignore::Match::Whitelist(_) => false,
                    ignore::Match::Ignore(_) => true,
                }
            }
            IgnoreStackEntry::RepoExclude { ignore, parent } => {
                // Ignore rules from a repository that does not contain this path.
                if !abs_path.starts_with(ignore.path()) {
                    return IgnoreStack {
                        repo_root: self.repo_root.clone(),
                        global_ignore_root: self.global_ignore_root.clone(),
                        top: Arc::clone(parent),
                    }
                    .is_abs_path_ignored(abs_path, is_dir);
                }

                match ignore.matched(abs_path, is_dir) {
                    ignore::Match::None => IgnoreStack {
                        repo_root: self.repo_root.clone(),
                        global_ignore_root: self.global_ignore_root.clone(),
                        top: Arc::clone(parent),
                    }
                    .is_abs_path_ignored(abs_path, is_dir),
                    ignore::Match::Ignore(_) => true,
                    ignore::Match::Whitelist(_) => false,
                }
            }
            IgnoreStackEntry::Some { abs_base_path, ignore, parent: prev } => {
                match ignore
                    .matched(abs_path.strip_prefix(abs_base_path).expect("path is inside the ignore base"), is_dir)
                {
                    ignore::Match::None => IgnoreStack {
                        repo_root: self.repo_root.clone(),
                        global_ignore_root: self.global_ignore_root.clone(),
                        top: Arc::clone(prev),
                    }
                    .is_abs_path_ignored(abs_path, is_dir),
                    ignore::Match::Ignore(_) => true,
                    ignore::Match::Whitelist(_) => false,
                }
            }
        }
    }
}
