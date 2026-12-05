use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ops::ControlFlow;
use std::sync::Arc;

use path::rel_path::RelPath;
use path::rel_path::RelPathBuf;

/// Closest-ancestor search over worktree paths with labels, also returning the unexplored part
/// (dirs between the closest known ancestor and the path) so callers can scan just that.
pub(crate) struct RootPathTrie<Label> {
    worktree_relative_path: Arc<RelPath>,
    labels: BTreeMap<Label, LabelPresence>,
    children: BTreeMap<Arc<str>, RootPathTrie<Label>>,
}

/// KnownAbsent: no root here nor at any ancestor, so searches from the leaf stop there and each folder
/// is scanned for a root at most once (until invalidated by renames/removals).
#[derive(Clone, Copy, Debug, PartialOrd, PartialEq, Ord, Eq)]
pub(crate) enum LabelPresence {
    KnownAbsent,
    Present,
}

impl<Label: Ord + Clone> RootPathTrie<Label> {
    pub(crate) fn new() -> Self {
        Self::new_with_key(Arc::from(RelPath::empty()))
    }

    fn new_with_key(worktree_relative_path: Arc<RelPath>) -> Self {
        RootPathTrie { worktree_relative_path, labels: BTreeMap::default(), children: BTreeMap::default() }
    }

    // Internal implementation of inner that allows one to visit descendants of insertion point for a node.
    fn insert_inner(&mut self, path: &TriePath, value: Label, presence: LabelPresence) -> &mut Self {
        let mut current = self;

        let mut path_so_far = RelPathBuf::new();
        for key in path.0.iter() {
            path_so_far =
                path_so_far.join(RelPath::from_unix_str(key.as_ref()).expect("trie key is a valid path component"));
            current = match current.children.entry(Arc::clone(key)) {
                Entry::Vacant(vacant_entry) => {
                    vacant_entry.insert(RootPathTrie::new_with_key(Arc::from(path_so_far.as_rel_path())))
                }
                Entry::Occupied(occupied_entry) => occupied_entry.into_mut(),
            };
        }
        let _previous_value = current.labels.insert(value, presence);
        current
    }

    pub(crate) fn insert(&mut self, path: &TriePath, value: Label, presence: LabelPresence) {
        self.insert_inner(path, value, presence);
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn walk<'a>(
        &'a self,
        path: &TriePath,
        callback: &mut dyn for<'b> FnMut(&'b Arc<RelPath>, &'a BTreeMap<Label, LabelPresence>) -> ControlFlow<()>,
    ) {
        let mut current = self;
        for key in path.0.iter() {
            if !current.labels.is_empty() && (callback)(&current.worktree_relative_path, &current.labels).is_break() {
                return;
            }
            current = match current.children.get(key) {
                Some(child) => child,
                None => return,
            };
        }
        if !current.labels.is_empty() {
            _ = (callback)(&current.worktree_relative_path, &current.labels);
        }
    }

    pub(crate) fn remove(&mut self, path: &TriePath) {
        let mut current = self;
        for path in path.0.iter().take(path.0.len().saturating_sub(1)) {
            current = match current.children.get_mut(path) {
                Some(child) => child,
                None => return,
            };
        }
        if let Some(final_entry_name) = path.0.last() {
            current.children.remove(final_entry_name);
        }
    }
}

impl<Label: Ord + Clone> Default for RootPathTrie<Label> {
    fn default() -> Self {
        Self::new()
    }
}

/// [TriePath] is a [Path] preprocessed for amortizing the cost of doing multiple lookups in distinct [RootPathTrie]s.
#[derive(Clone)]
pub(crate) struct TriePath(Arc<[Arc<str>]>);

impl TriePath {
    fn new(value: &RelPath) -> Self {
        TriePath(value.components().map(Into::into).collect())
    }
}

impl From<&RelPath> for TriePath {
    fn from(value: &RelPath) -> Self {
        Self::new(value)
    }
}
