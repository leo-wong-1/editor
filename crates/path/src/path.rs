//! Relative, normalized, valid-unicode path types stored `/`-delimited. Unix paths only (local and
//! remote), so `std::path::Path` semantics apply everywhere.

use std::path::Path;
use std::path::PathBuf;

mod paths;
pub mod rel_path;

use exception::Exception;
use exception::exception;
pub use paths::FILE_ROW_COLUMN_DELIMITER;
pub use paths::NormalizeError;
pub use paths::PathExt;
pub use paths::PathMatcher;
pub use paths::PathWithPosition;
pub use paths::SanitizedPath;
pub use paths::SortMode;
pub use paths::SortOrder;
pub use paths::compare_paths;
pub use paths::compare_rel_paths_by;
pub use paths::expand_tilde;
pub use paths::home_dir;
pub use paths::normalize_lexically;

/// Joins `right` onto `left` with a `/`, without normalizing. Returns `None`
/// when `right` is absolute or either side isn't valid UTF-8.
pub fn join(left: impl AsRef<Path>, right: impl AsRef<Path>) -> Option<String> {
    let right = right.as_ref();
    if right.has_root() {
        return None;
    }
    let right = right.to_str()?;
    let left = left.as_ref().to_str()?;
    if left.is_empty() {
        Some(right.into())
    } else {
        Some(format!("{left}{}{right}", if left.ends_with('/') { "" } else { "/" }))
    }
}

/// Like [`join`], then lexically [`normalize`]s the result.
pub fn join_path(left: impl AsRef<Path>, right: impl AsRef<Path>) -> Result<PathBuf, Exception> {
    Ok(PathBuf::from(normalize(&join_checked(left.as_ref(), right.as_ref())?)))
}

/// Like [`join`], but errors instead of returning `None`, and keeps `.`/`..`.
pub fn join_path_preserving_components(left: impl AsRef<Path>, right: impl AsRef<Path>) -> Result<PathBuf, Exception> {
    Ok(PathBuf::from(join_checked(left.as_ref(), right.as_ref())?))
}

fn join_checked(left: &Path, right: &Path) -> Result<String, Exception> {
    left.to_str().ok_or_else(|| exception!("Path contains invalid UTF-8"))?;
    right.to_str().ok_or_else(|| exception!("Path contains invalid UTF-8"))?;
    join(left, right).ok_or_else(|| exception!(format!("Path must be relative: {right:?}")))
}

/// Lexically resolves `.`, `..` and repeated separators in a `/`-separated
/// string. Leading `..` is kept for relative paths and dropped for absolute ones.
pub fn normalize(path_like: &str) -> String {
    let is_absolute = path_like.starts_with('/');
    let remainder = if is_absolute { path_like.trim_start_matches('/') } else { path_like };

    let mut components = Vec::new();
    for component in remainder.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                if components.last().is_some_and(|component| *component != "..") {
                    components.pop();
                } else if !is_absolute {
                    components.push(component);
                }
            }
            component => components.push(component),
        }
    }

    let normalized = components.join("/");
    if is_absolute { format!("/{normalized}") } else { normalized }
}

/// Splits a `/`-separated string at its last separator into the directory
/// (including the trailing `/`) and the file name.
pub fn split(path_like: &str) -> (Option<&str>, &str) {
    match path_like.rfind('/') {
        Some(pos) => (Some(&path_like[..=pos]), &path_like[pos + 1..]),
        None => (None, path_like),
    }
}

#[cfg(test)]
mod tests {

    use super::PathBuf;
    use super::join;
    use super::join_path;
    use super::join_path_preserving_components;
    use super::normalize;
    use super::split;

    #[test]
    fn join_works() {
        assert_eq!(join("a", "b").as_deref(), Some("a/b"));
        assert_eq!(join("a/", "b").as_deref(), Some("a/b"));
        assert_eq!(join("", "b").as_deref(), Some("b"));
        assert_eq!(join("/a", "../b").as_deref(), Some("/a/../b"));
        assert_eq!(join("a", "/b"), None);
    }

    #[test]
    fn join_path_works() {
        assert_eq!(join_path("/a/b", "../c").unwrap(), PathBuf::from("/a/c"));
        assert_eq!(join_path("a", "./b/").unwrap(), PathBuf::from("a/b"));
        join_path("a", "/b").unwrap_err();
        assert_eq!(join_path_preserving_components("/a/b", "../c").unwrap(), PathBuf::from("/a/b/../c"));
        join_path_preserving_components("a", "/b").unwrap_err();
    }

    #[test]
    fn normalize_works() {
        assert_eq!(normalize("/"), "/");
        assert_eq!(normalize("//a//./b/"), "/a/b");
        assert_eq!(normalize("/../a/../../b"), "/b");
        assert_eq!(normalize("../a/./../../b"), "../../b");
        assert_eq!(normalize("a/b/.."), "a");
        assert_eq!(normalize(""), "");
    }

    #[test]
    fn split_works() {
        assert_eq!(split("a/b/c"), (Some("a/b/"), "c"));
        assert_eq!(split("/c"), (Some("/"), "c"));
        assert_eq!(split("c"), (None, "c"));
        assert_eq!(split("a/"), (Some("a/"), ""));
    }
}
