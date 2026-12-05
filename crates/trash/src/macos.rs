use std::ffi::OsString;
use std::path::Path;

use objc2_foundation::NSFileManager;
use objc2_foundation::NSString;
use objc2_foundation::NSURL;

use crate::TrashError;
use crate::TrashItem;
use crate::restore_from;

/// `NSFileManager` needs no extra permissions and returns where the item landed, but Finder's
/// "Put Back" isn't offered.
pub(crate) fn delete(path: &Path) -> Result<TrashItem, TrashError> {
    // APFS and HFS+ file names are always valid UTF-8.
    let path_str =
        path.to_str().ok_or_else(|| TrashError::Unknown { description: format!("{path:?} is not UTF-8") })?;
    let url = NSURL::fileURLWithPath(&NSString::from_str(path_str));
    let mut trashed_url = None;
    NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url, Some(&mut trashed_url)).map_err(
        |error| TrashError::Unknown { description: format!("`trashItemAtURL` failed for {path:?}: {error}") },
    )?;

    // Without a resulting URL the item is trashed but can't be restored;
    // restoring then reports it as no longer in the trash.
    let id = trashed_url.and_then(|url| url.path()).map_or_default(|path| OsString::from(path.to_string()));
    Ok(TrashItem {
        id,
        name: path.file_name().expect("trashed paths are canonical and have a file name").to_owned(),
        original_parent: path.parent().expect("trashed paths are canonical and have a parent").to_owned(),
    })
}

/// Moves the item back by renaming. The trash's `.DS_Store` isn't updated,
/// which Finder tolerates.
pub(crate) fn restore(item: &TrashItem) -> Result<(), TrashError> {
    restore_from(Path::new(&item.id), item)
}
