use std::hash::Hash;
use std::hash::Hasher;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use path::SanitizedPath;

/// Equal when containing the same paths regardless of order; `ordered_paths()` returns
/// them in the original order.
#[derive(Default, Debug, Clone)]
pub struct PathList {
    /// The paths, in lexicographic order.
    paths: Arc<[PathBuf]>,
    /// The order in which the paths were provided.
    order: Arc<[usize]>,
}

impl PartialEq for PathList {
    fn eq(&self, other: &Self) -> bool {
        self.paths == other.paths
    }
}

impl Eq for PathList {}

impl Hash for PathList {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.paths.hash(state);
    }
}

impl PathList {
    pub(crate) fn new<P: AsRef<Path>>(paths: &[P]) -> Self {
        let mut indexed_paths: Vec<(usize, PathBuf)> =
            paths.iter().enumerate().map(|(ix, path)| (ix, SanitizedPath::new(path).into())).collect();
        indexed_paths.sort_by(|(_, a), (_, b)| a.cmp(b));
        let order = indexed_paths.iter().map(|e| e.0).collect::<Vec<_>>().into();
        let paths = indexed_paths.into_iter().map(|e| e.1).collect::<Vec<_>>().into();
        Self { paths, order }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    /// Get the paths in lexicographic order.
    pub fn paths(&self) -> &[PathBuf] {
        self.paths.as_ref()
    }

    /// Get the paths in the original order.
    pub fn ordered_paths(&self) -> impl Iterator<Item = &PathBuf> {
        let mut paths = self.order.iter().zip(self.paths.iter()).collect::<Vec<_>>();
        paths.sort_by_key(|(i, _)| **i);
        paths.into_iter().map(|(_, path)| path)
    }
}

#[cfg(test)]
mod tests {
    use std::hash::DefaultHasher;

    use super::*;

    fn hash_of(list: &PathList) -> u64 {
        let mut hasher = DefaultHasher::new();
        list.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn new_sorts_paths_and_keeps_original_order() {
        let list = PathList::new(&["/b", "/c", "/a"]);
        assert_eq!(list.paths(), [PathBuf::from("/a"), PathBuf::from("/b"), PathBuf::from("/c")]);
        assert_eq!(
            list.ordered_paths().cloned().collect::<Vec<_>>(),
            [PathBuf::from("/b"), PathBuf::from("/c"), PathBuf::from("/a")]
        );
    }

    #[test]
    fn is_empty() {
        assert!(PathList::new::<&str>(&[]).is_empty());
        assert!(PathList::default().is_empty());
        assert!(!PathList::new(&["/a"]).is_empty());
    }

    #[test]
    fn eq_and_hash_ignore_order() {
        let a = PathList::new(&["/x", "/y"]);
        let b = PathList::new(&["/y", "/x"]);
        assert_eq!(a, b);
        assert_eq!(hash_of(&a), hash_of(&b));
        assert_ne!(a, PathList::new(&["/x"]));
    }
}
