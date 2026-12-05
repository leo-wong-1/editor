use std::borrow::Borrow;
use std::sync::Arc;

use gpui::SharedString;
use path::rel_path::RelPath;

/// The provider finds the directory holding the manifest for `path`; `depth` limits how many
/// ancestors are explored (2 on `foo/bar/baz` explores `foo/bar/baz` and `foo/bar`).
pub struct ManifestQuery {
    /// Path to the file, relative to worktree root.
    pub path: Arc<RelPath>,
    pub depth: usize,
    pub delegate: Arc<dyn ManifestDelegate>,
}

pub trait ManifestProvider {
    fn name(&self) -> ManifestName;
    fn search(&self, query: ManifestQuery) -> Option<Arc<RelPath>>;
}

pub trait ManifestDelegate: Send + Sync {
    fn exists(&self, path: &RelPath, is_dir: Option<bool>) -> bool;
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ManifestName(SharedString);

impl Borrow<SharedString> for ManifestName {
    fn borrow(&self) -> &SharedString {
        &self.0
    }
}

impl Borrow<str> for ManifestName {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<SharedString> for ManifestName {
    fn from(value: SharedString) -> Self {
        Self(value)
    }
}

impl From<ManifestName> for SharedString {
    fn from(value: ManifestName) -> Self {
        value.0
    }
}

impl AsRef<SharedString> for ManifestName {
    fn as_ref(&self) -> &SharedString {
        &self.0
    }
}
