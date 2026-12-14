//! Vendored from trash-rs (MIT, see `LICENSE-MIT`) merged with Zed's fork for returning and restoring
//! trashed items, trimmed to macOS.

use std::ffi::OsString;
use std::fmt;
use std::fmt::Display;
use std::fs;
use std::fs::OpenOptions;
use std::io;
use std::io::ErrorKind;
use std::os::unix;
use std::path;
use std::path::Path;
use std::path::PathBuf;

use exception::Exception;
use exception::exception;
use macos as platform;

mod macos;

/// An item in the trash, with enough information to restore it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashItem {
    /// Path to the item inside the trash.
    id: OsString,
    /// Name of the item at the time of trashing.
    name: OsString,
    /// Absolute path to the parent directory at the time of trashing.
    original_parent: PathBuf,
}

impl TrashItem {
    pub fn original_path(&self) -> PathBuf {
        self.original_parent.join(&self.name)
    }
}

#[derive(Debug, Clone)]
pub enum RestoreException {
    /// The original path is taken.
    Collision(Exception),
    Other(Exception),
}

/// Formats as its exception does.
impl Display for RestoreException {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Collision(exception) | Self::Other(exception) => Display::fmt(exception, f),
        }
    }
}

impl From<RestoreException> for Exception {
    fn from(error: RestoreException) -> Self {
        match error {
            RestoreException::Collision(exception) | RestoreException::Other(exception) => exception,
        }
    }
}

impl From<Exception> for RestoreException {
    fn from(exception: Exception) -> Self {
        Self::Other(exception)
    }
}

/// Moves `path` to the trash. Symlinks are trashed themselves, not their
/// targets.
pub fn delete_with_info(path: impl AsRef<Path>) -> Result<TrashItem, Exception> {
    platform::delete(&canonicalize_parent(path.as_ref())?)
}

/// Moves `item` back to its original path, failing with [`RestoreException::Collision`] if something
/// exists there.
pub fn restore(item: &TrashItem) -> Result<(), RestoreException> {
    platform::restore(item)
}

type FsError = (PathBuf, io::Error);

/// Makes `path` absolute and resolves symlinks in its parent only.
fn canonicalize_parent(path: &Path) -> Result<PathBuf, Exception> {
    let path = path::absolute(path)
        .map_err(|error| exception!(source = error, "could not make {} absolute", path.display()))?;
    let parent = path.parent().ok_or_else(|| exception!("cannot trash a filesystem root"))?;
    let name = path.file_name().ok_or_else(|| exception!("could not canonicalize {}", path.display()))?;
    let parent = parent
        .canonicalize()
        .map_err(|error| exception!(source = error, "could not canonicalize {}", parent.display()))?;
    Ok(parent.join(name))
}

/// Like `try_exists`, but a broken symlink counts as existing.
fn virtually_exists(path: &Path) -> Result<bool, Exception> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(exception!(source = error, "could not read {}", path.display())),
    }
}

fn restore_from(file_in_trash: &Path, item: &TrashItem) -> Result<(), RestoreException> {
    if !virtually_exists(file_in_trash)? {
        return Err(exception!("{} is no longer in the trash", file_in_trash.display()).into());
    }
    let original_path = item.original_path();
    fs::create_dir_all(&item.original_parent)
        .map_err(|error| exception!(source = error, "could not create {}", item.original_parent.display()))?;
    move_no_replace(file_in_trash, &original_path).map_err(|(path, error)| {
        if error.kind() == ErrorKind::AlreadyExists && path == original_path {
            RestoreException::Collision(exception!("{} already exists", path.display()))
        } else {
            RestoreException::Other(exception!(source = error, "could not restore {}", path.display()))
        }
    })
}

/// `rename` overwrites silently, so `dst` is first claimed with an empty placeholder; falls back to
/// copy + remove across filesystems.
fn move_no_replace(src: &Path, dst: &Path) -> Result<(), FsError> {
    let is_dir = fs::symlink_metadata(src).map_err(|error| (src.to_owned(), error))?.is_dir();
    #[expect(clippy::create_dir, reason = "must fail when dst exists")]
    let placeholder =
        if is_dir { fs::create_dir(dst) } else { OpenOptions::new().create_new(true).write(true).open(dst).map(drop) };
    placeholder.map_err(|error| (dst.to_owned(), error))?;

    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            log::debug!("cross-device move of {src:?}, falling back to copy + remove");
            copy_recursive(src, dst)?;
            let removed = if is_dir { fs::remove_dir_all(src) } else { fs::remove_file(src) };
            removed.map_err(|error| (src.to_owned(), error))
        }
        Err(error) => {
            if is_dir { fs::remove_dir(dst) } else { fs::remove_file(dst) }.ok();
            Err((src.to_owned(), error))
        }
    }
}

/// Copies `src` onto `dst`, which may be an empty placeholder. Symlinks are
/// copied as links.
fn copy_recursive(src: &Path, dst: &Path) -> Result<(), FsError> {
    let file_type = fs::symlink_metadata(src).map_err(|error| (src.to_owned(), error))?.file_type();
    if file_type.is_dir() {
        fs::create_dir_all(dst).map_err(|error| (dst.to_owned(), error))?;
        for entry in fs::read_dir(src).map_err(|error| (src.to_owned(), error))? {
            let entry = entry.map_err(|error| (src.to_owned(), error))?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
    } else if file_type.is_symlink() {
        let target = fs::read_link(src).map_err(|error| (src.to_owned(), error))?;
        fs::remove_file(dst).ok();
        unix::fs::symlink(target, dst).map_err(|error| (dst.to_owned(), error))?;
    } else {
        fs::copy(src, dst).map_err(|error| (src.to_owned(), error))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix;
    use std::path::PathBuf;

    use exception::Exception;

    use crate::RestoreException;
    use crate::delete_with_info;
    use crate::move_no_replace;
    use crate::restore;

    /// Fresh canonical scratch dir, unique per test name; tests remove it on success.
    pub(crate) fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("trash-test-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn move_no_replace_refuses_existing_destination() {
        let dir = test_dir("move_no_replace_refuses");
        let src = dir.join("src");
        let dst = dir.join("dst");
        fs::write(&src, "new").unwrap();
        fs::write(&dst, "old").unwrap();

        let (path, error) = move_no_replace(&src, &dst).unwrap_err();
        assert_eq!(path, dst);
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&dst).unwrap(), "old");
        assert_eq!(fs::read_to_string(&src).unwrap(), "new");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn move_no_replace_moves_directories_and_symlinks() {
        let dir = test_dir("move_no_replace_moves");
        let src = dir.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("file"), "content").unwrap();
        unix::fs::symlink("missing", src.join("link")).unwrap();
        let dst = dir.join("dst");

        move_no_replace(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read_to_string(dst.join("file")).unwrap(), "content");
        assert_eq!(fs::read_link(dst.join("link")).unwrap().to_str(), Some("missing"));
        fs::remove_dir_all(dir).unwrap();
    }

    // Uses the real system trash.
    #[test]
    fn trash_and_restore_roundtrip() {
        let dir = test_dir("trash_and_restore_roundtrip");
        let file = dir.join("trash-roundtrip.txt");
        fs::write(&file, "content").unwrap();
        let folder = dir.join("trash-roundtrip-dir");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("nested"), "nested").unwrap();
        let link = dir.join("trash-roundtrip-link");
        unix::fs::symlink(&file, &link).unwrap();

        let file_item = delete_with_info(&file).unwrap();
        let folder_item = delete_with_info(&folder).unwrap();
        let link_item = delete_with_info(&link).unwrap();
        assert!(!file.exists() && !folder.exists() && link.symlink_metadata().is_err());

        restore(&link_item).unwrap();
        restore(&folder_item).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), file);
        assert_eq!(fs::read_to_string(folder.join("nested")).unwrap(), "nested");

        fs::write(&file, "replacement").unwrap();
        let error = restore(&file_item).unwrap_err();
        assert!(matches!(error, RestoreException::Collision(_)), "{error:?}");
        assert_eq!(Exception::from(error).message, format!("{} already exists", file.display()));
        assert_eq!(fs::read_to_string(&file).unwrap(), "replacement");

        fs::remove_file(&file).unwrap();
        restore(&file_item).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "content");
        let error = restore(&file_item).unwrap_err();
        assert!(matches!(error, RestoreException::Other(_)), "{error:?}");
        assert!(Exception::from(error).message.ends_with("is no longer in the trash"));
        fs::remove_dir_all(dir).unwrap();
    }
}
