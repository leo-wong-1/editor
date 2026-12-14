use std::ffi::CString;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Display;
use std::fs;
use std::fs::File;
use std::io;
use std::io::Write as _;
use std::mem::MaybeUninit;
use std::os::fd::AsFd as _;
use std::os::fd::AsRawFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::FileTypeExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Weak;
use std::thread::Builder;
use std::time::Duration;
use std::time::SystemTime;

use async_macos::command::new_command;
use async_macos::unblock;
use exception::Exception;
use exception::exception;
use futures::Stream;
use futures::StreamExt as _;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use futures::stream::iter;
use git::repository::GitRepository;
use git::repository::RealGitRepository;
use gpui::App;
use gpui::BackgroundExecutor;
use gpui::Global;
use gpui::ReadGlobal as _;
use parking_lot::Mutex;
use rope::Rope;
use serde::Deserialize;
use serde::Serialize;
use slotmap::SlotMap;
use text::LineEnding;
use trash::RestoreException;

mod fs_watcher;
mod fsevents;

/// Returned where callers handle a missing or an existing path instead of reporting it.
#[derive(Debug, Clone)]
pub enum IoException {
    NotFound(Exception),
    AlreadyExists(Exception),
    Other(Exception),
}

impl IoException {
    fn new(message: &str, error: io::Error) -> Self {
        let kind = error.kind();
        let exception = exception!(source = error, "{message}");
        match kind {
            io::ErrorKind::NotFound => Self::NotFound(exception),
            io::ErrorKind::AlreadyExists => Self::AlreadyExists(exception),
            _ => Self::Other(exception),
        }
    }
}

/// Formats as its exception does.
impl Display for IoException {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(exception) | Self::AlreadyExists(exception) | Self::Other(exception) => {
                Display::fmt(exception, f)
            }
        }
    }
}

impl From<IoException> for Exception {
    fn from(error: IoException) -> Self {
        match error {
            IoException::NotFound(exception)
            | IoException::AlreadyExists(exception)
            | IoException::Other(exception) => exception,
        }
    }
}

impl From<Exception> for IoException {
    fn from(exception: Exception) -> Self {
        Self::Other(exception)
    }
}

pub trait Watcher: Send + Sync {
    fn add(&self, path: &Path) -> Result<(), Exception>;
    fn remove(&self, path: &Path) -> Result<(), Exception>;
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum PathEventKind {
    Removed,
    Created,
    Changed,
    Rescan,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct PathEvent {
    pub path: PathBuf,
    pub kind: Option<PathEventKind>,
}

impl From<PathEvent> for PathBuf {
    fn from(event: PathEvent) -> Self {
        event.path
    }
}

struct GlobalFs(Arc<Fs>);

impl Global for GlobalFs {}

#[derive(Copy, Clone, Default)]
pub struct CreateOptions {
    pub overwrite: bool,
    pub ignore_if_exists: bool,
}

#[derive(Copy, Clone, Default)]
pub struct CopyOptions {
    pub overwrite: bool,
    pub ignore_if_exists: bool,
}

#[derive(Copy, Clone, Default)]
pub struct RenameOptions {
    pub overwrite: bool,
    pub ignore_if_exists: bool,
    /// Whether to create parent directories if they do not exist.
    pub create_parents: bool,
}

#[derive(Copy, Clone, Default)]
pub struct RemoveOptions {
    pub recursive: bool,
    pub ignore_if_not_exists: bool,
}

#[derive(Copy, Clone, Debug)]
pub struct Metadata {
    pub inode: u64,
    pub mtime: MTime,
    pub is_symlink: bool,
    pub is_dir: bool,
    pub len: u64,
    pub is_fifo: bool,
    pub is_executable: bool,
    pub is_writable: bool,
}

/// Not always valid to compare with `<` / `>` (mtimes can go backwards), so don't derive Ord or arithmetic.
/// See https://apenwarr.ca/log/20181113.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(transparent)]
pub struct MTime(SystemTime);

impl MTime {
    /// For presentation only; never use for dirtiness decisions.
    pub const fn timestamp_for_user(self) -> SystemTime {
        self.0
    }

    /// Temporary method to split out the behavior changes from introduction of this newtype.
    pub fn bad_is_greater_than(self, other: MTime) -> bool {
        self.0 > other.0
    }
}

slotmap::new_key_type! { pub struct TrashId; }

pub struct Fs {
    this: Weak<Self>,
    executor: BackgroundExecutor,
    native_watcher: Arc<fs_watcher::OsWatcher>,
    trash: Arc<Mutex<SlotMap<TrashId, trash::TrashItem>>>,
}

/// Current path of an open file, following renames and moves since it was opened.
pub fn file_current_path(file: &File) -> Result<PathBuf, Exception> {
    use std::ffi::CStr;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let fd = file.as_fd();
    let mut path_buf = MaybeUninit::<[u8; libc::PATH_MAX as usize]>::uninit();

    let result = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETPATH, path_buf.as_mut_ptr()) };
    if !(result != -1) {
        return Err(exception!("fcntl returned -1"));
    }

    // SAFETY: `fcntl` will initialize the path buffer.
    let c_str = unsafe { CStr::from_ptr(path_buf.as_ptr().cast()) };
    if !(!c_str.is_empty()) {
        return Err(exception!("Could find a path for the file handle"));
    }
    let path = PathBuf::from(OsStr::from_bytes(c_str.to_bytes()));
    Ok(path)
}

fn rename_without_replace(source: &Path, target: &Path) -> io::Result<()> {
    let source = path_to_c_string(source)?;
    let target = path_to_c_string(target)?;

    let result = unsafe { libc::renamex_np(source.as_ptr(), target.as_ptr(), libc::RENAME_EXCL) };

    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

fn path_to_c_string(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, format!("{err}: {}", path.display())))
}

// std::fs::ReadDir panics in Drop when closedir(2) fails (EBADF from FSEventStream, ENXIO/ETIMEDOUT on
// exotic filesystems), so use rustix's ReadDir which doesn't.

fn read_dir_entries(path: PathBuf) -> Result<impl Send + Iterator<Item = Result<PathBuf, Exception>>, Exception> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    use rustix::fs::Dir;
    use rustix::fs::Mode;
    use rustix::fs::OFlags;

    let directory_fd = rustix::fs::open(&path, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
        .map_err(|error| exception!(source = error, "failed to open directory {path:?}"))?;
    let directory =
        Dir::new(directory_fd).map_err(|error| exception!(source = error, "failed to read directory {path:?}"))?;

    Ok(directory.filter_map(move |entry| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                return Some(Err(exception!(source = error, "failed to read directory entry in {path:?}")));
            }
        };
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            return None;
        }
        Some(Ok(path.join(OsStr::from_bytes(name))))
    }))
}

impl Fs {
    pub fn new(executor: BackgroundExecutor) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            this: Weak::clone(this),
            native_watcher: fs_watcher::OsWatcher::new(executor.clone()),
            executor,
            trash: Arc::new(Mutex::new(SlotMap::with_key())),
        })
    }

    /// Returns the global [`Fs`].
    pub fn global(cx: &App) -> Arc<Self> {
        Arc::clone(&GlobalFs::global(cx).0)
    }

    /// Sets the global [`Fs`].
    pub fn set_global(fs: Arc<Self>, cx: &mut App) {
        cx.set_global(GlobalFs(fs));
    }

    pub async fn create_dir(&self, path: &Path) -> Result<(), Exception> {
        async_macos::fs::create_dir_all(path)
            .await
            .map_err(|error| exception!(source = error, "could not create directory {path:?}"))
    }

    pub async fn create_file(&self, path: &Path, options: CreateOptions) -> Result<(), Exception> {
        let mut open_options = fs::OpenOptions::new();
        open_options.write(true).create(true);
        if options.overwrite {
            open_options.truncate(true);
        } else if !options.ignore_if_exists {
            open_options.create_new(true);
        }
        let path = path.to_owned();
        unblock(move || {
            open_options.open(&path).map_err(|error| exception!(source = error, "Failed to create file at {path:?}"))
        })
        .await?;
        Ok(())
    }

    async fn copy_file(&self, source: &Path, target: &Path, options: CopyOptions) -> Result<(), Exception> {
        if !options.overwrite && async_macos::fs::metadata(target).await.is_ok() {
            if options.ignore_if_exists {
                return Ok(());
            }
            return Err(exception!("{target:?} already exists"));
        }

        async_macos::fs::copy(source, target).await?;
        Ok(())
    }

    pub async fn rename(&self, source: &Path, target: &Path, options: RenameOptions) -> Result<(), IoException> {
        if options.create_parents
            && let Some(parent) = target.parent()
        {
            self.create_dir(parent).await?;
        }

        let rename_failed = |error| IoException::new(&format!("could not rename {source:?} to {target:?}"), error);
        if options.overwrite {
            return async_macos::fs::rename(source, target).await.map_err(rename_failed);
        }

        let use_metadata_fallback = {
            let source = source.to_path_buf();
            let target = target.to_path_buf();
            match self.executor.spawn(async move { rename_without_replace(&source, &target) }).await {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if options.ignore_if_exists {
                        return Ok(());
                    }
                    return Err(rename_failed(error));
                }
                Err(error)
                    if error.raw_os_error().is_some_and(|code| {
                        code == libc::ENOSYS
                            || code == libc::ENOTSUP
                            || code == libc::EOPNOTSUPP
                            || code == libc::EINVAL
                    }) =>
                {
                    // No atomic no-overwrite rename, e.g. EINVAL from FUSE without RENAME_NOREPLACE.
                    true
                }
                Err(error) => return Err(rename_failed(error)),
            }
        };

        if use_metadata_fallback && async_macos::fs::metadata(target).await.is_ok() {
            if options.ignore_if_exists {
                return Ok(());
            }
            return Err(IoException::AlreadyExists(exception!("{target:?} already exists")));
        }

        async_macos::fs::rename(source, target).await.map_err(rename_failed)
    }

    pub async fn remove_dir(&self, path: &Path, options: RemoveOptions) -> Result<(), Exception> {
        let result = if options.recursive {
            async_macos::fs::remove_dir_all(path).await
        } else {
            async_macos::fs::remove_dir(path).await
        };
        match result {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound && options.ignore_if_not_exists => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn remove_file(&self, path: &Path, options: RemoveOptions) -> Result<(), Exception> {
        match async_macos::fs::remove_file(path).await {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound && options.ignore_if_not_exists => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    pub async fn trash(&self, path: &Path, _options: RemoveOptions) -> Result<TrashId, Exception> {
        // Trash resolves relative paths against the process cwd, not the worktree; `absolute` (not
        // `canonicalize`) keeps symlinks so trashing a link doesn't trash its target.
        let path =
            path::absolute(path).map_err(|error| exception!(source = error, "Could not make the path absolute"))?;

        let item = unblock(move || trash::delete_with_info(path))
            .await
            .map_err(|error| exception!(source = error, "Could not trash file or dir"))?;

        Ok(self.trash.lock().insert(item))
    }

    pub fn open_sync(&self, path: &Path) -> Result<File, IoException> {
        File::open(path).map_err(|error| IoException::new(&format!("could not open {}", path.display()), error))
    }

    pub async fn load(&self, path: &Path) -> Result<String, IoException> {
        let path = path.to_path_buf();
        self.executor
            .spawn(async move {
                fs::read_to_string(&path)
                    .map_err(|error| IoException::new(&format!("Failed to read file {}", path.display()), error))
            })
            .await
    }

    /// Like [`Self::load`], but fails on anything other than a regular file. For reads that hold shared
    /// state, where opening a FIFO would block until a writer shows up.
    pub async fn load_regular_file(&self, path: &Path) -> Result<String, Exception> {
        let path = path.to_path_buf();
        self.executor.spawn(async move { read_regular_file(&path) }).await
    }

    pub async fn load_bytes(&self, path: &Path) -> Result<Vec<u8>, Exception> {
        let path = path.to_path_buf();
        let bytes = self.executor.spawn(async move { fs::read(path) }).await?;
        Ok(bytes)
    }

    pub async fn atomic_write(&self, path: PathBuf, data: String) -> Result<(), Exception> {
        unblock(move || {
            // Temp file next to the destination avoids cross-device link errors on persist.
            let mut tmp_file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(app_paths::temp_dir()))?;
            tmp_file.write_all(data.as_bytes())?;
            tmp_file.persist(path)?;
            Ok::<_, Exception>(())
        })
        .await?;

        Ok(())
    }

    pub async fn save(&self, path: &Path, text: &Rope, line_ending: LineEnding) -> Result<(), Exception> {
        let buffer_size = text.summary().len.min(10 * 1024);
        if let Some(path) = path.parent() {
            self.create_dir(path)
                .await
                .map_err(|error| exception!(source = error, "Failed to create directory at {path:?}"))?;
        }
        let path = path.to_owned();
        let text = text.clone();
        unblock(move || {
            let file =
                File::create(&path).map_err(|error| exception!(source = error, "Failed to create file at {path:?}"))?;
            let mut writer = io::BufWriter::with_capacity(buffer_size, file);
            for chunk in text::chunks_with_line_ending(&text, line_ending) {
                writer.write_all(chunk.as_bytes())?;
            }
            writer.flush()?;
            Ok::<_, Exception>(())
        })
        .await?;
        Ok(())
    }

    pub async fn write(&self, path: &Path, content: &[u8]) -> Result<(), Exception> {
        if let Some(path) = path.parent() {
            self.create_dir(path)
                .await
                .map_err(|error| exception!(source = error, "Failed to create directory at {path:?}"))?;
        }
        let path = path.to_owned();
        let contents = content.to_owned();
        self.executor
            .spawn(async move {
                fs::write(path, contents)?;
                Ok(())
            })
            .await
    }

    pub async fn canonicalize(&self, path: &Path) -> Result<PathBuf, Exception> {
        let path = path.to_owned();
        self.executor
            .spawn(async move {
                let result = fs::canonicalize(&path);

                result.map_err(|error| exception!(source = error, "canonicalizing {path:?}"))
            })
            .await
    }

    pub async fn is_file(&self, path: &Path) -> bool {
        let path = path.to_owned();
        self.executor.spawn(async move { fs::metadata(path).is_ok_and(|metadata| metadata.is_file()) }).await
    }

    pub async fn is_dir(&self, path: &Path) -> bool {
        let path = path.to_owned();
        self.executor.spawn(async move { fs::metadata(path).is_ok_and(|metadata| metadata.is_dir()) }).await
    }

    pub async fn metadata(&self, path: &Path) -> Result<Option<Metadata>, Exception> {
        let path_buf = path.to_owned();
        let symlink_metadata = match self.executor.spawn(async move { fs::symlink_metadata(&path_buf) }).await {
            Ok(metadata) => metadata,
            Err(err) => {
                return match err.kind() {
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Ok(None),
                    _ => Err(exception!(source = err, "could not read metadata of {path:?}")),
                };
            }
        };

        let is_symlink = symlink_metadata.file_type().is_symlink();
        let metadata = if is_symlink {
            let path_buf = path.to_path_buf();
            // Read target metadata, if the target exists
            match self.executor.spawn(async move { fs::metadata(path_buf) }).await {
                Ok(target_metadata) => target_metadata,
                Err(err) => {
                    if err.kind() != io::ErrorKind::NotFound {
                        // TODO: Also FilesystemLoop when that's stable
                        log::warn!("Failed to read symlink target metadata for path {path:?}: {err:#}");
                    }
                    // Broken or recursive symlink (or one into an unreadable dir): return the link's own metadata.
                    symlink_metadata
                }
            }
        } else {
            symlink_metadata
        };

        let inode = metadata.ino();

        let is_fifo = metadata.file_type().is_fifo();

        let is_executable = metadata.is_file() && metadata.permissions().mode() & 0o111 != 0;

        Ok(Some(Metadata {
            inode,
            mtime: MTime(metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH)),
            len: metadata.len(),
            is_symlink,
            is_dir: metadata.file_type().is_dir(),
            is_fifo,
            is_executable,
            is_writable: !metadata.permissions().readonly(),
        }))
    }

    pub async fn read_link(&self, path: &Path) -> Result<PathBuf, Exception> {
        let path = path.to_owned();
        let path = self.executor.spawn(async move { fs::read_link(&path) }).await?;
        Ok(path)
    }

    pub async fn read_dir(
        &self,
        path: &Path,
    ) -> Result<Pin<Box<dyn Send + Stream<Item = Result<PathBuf, Exception>>>>, Exception> {
        let path = path.to_owned();
        let entries = self.executor.spawn(async move { read_dir_entries(path) }).await?;
        Ok(Box::pin(iter(entries)))
    }

    fn path_exists(&self, path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    /// Asks the volume backing `path`, so each worktree follows its own volume.
    pub fn is_case_sensitive(&self, path: &Path) -> bool {
        !fs_watcher::case_insensitive_path(path)
    }

    pub async fn watch(
        &self,
        path: &Path,
        latency: Duration,
    ) -> (Pin<Box<dyn Send + Stream<Item = Vec<PathEvent>>>>, Arc<dyn Watcher>) {
        let this = self.this.upgrade().expect("Fs is only constructed inside an Arc");
        fs_watcher::watch(this, Arc::clone(&self.native_watcher), self.executor.clone(), path, latency).await
    }

    pub fn open_repo(
        &self,
        dotgit_path: &Path,
        git_binary_path: Option<&Path>,
    ) -> Result<Arc<dyn GitRepository>, Exception> {
        Ok(Arc::new(RealGitRepository::new(
            dotgit_path,
            git_binary_path.map(Path::to_path_buf),
            self.executor.clone(),
        )?))
    }

    /// Returns stdout on success, stderr as the error otherwise.
    pub async fn git_config(&self, abs_work_directory: &Path, args: Vec<String>) -> Result<String, Exception> {
        let output = new_command("git")
            .current_dir(abs_work_directory)
            .args(std::iter::once(String::from("config")).chain(args))
            .output()
            .await?;

        if !output.status.success() {
            let err = String::from_utf8(output.stderr)?;
            return Err(exception!("{err}"));
        }

        Ok(String::from_utf8(output.stdout)?)
    }

    pub fn original_path_for_trash_id(&self, trash_id: TrashId) -> Option<PathBuf> {
        self.trash.lock().get(trash_id).map(trash::TrashItem::original_path)
    }

    pub async fn restore(&self, trash_id: TrashId) -> Result<PathBuf, RestoreException> {
        // Unreachable in theory (undo consumes Change::Trashed); an error so duplicate messages don't crash.
        let item =
            self.trash.lock().get(trash_id).cloned().ok_or_else(|| exception!("the item was already restored"))?;
        let restored_item_path = item.original_path();

        let (tx, rx) = oneshot::channel();
        Builder::new()
            .name("restore trashed item".to_owned())
            .spawn(move || {
                let res = trash::restore(&item);
                tx.send(res)
            })
            .expect("The OS can spawn a threads");

        rx.await.expect("restore never panics")?;
        self.trash.lock().remove(trash_id);
        Ok(restored_item_path)
    }
}

pub async fn copy_recursive<'a>(
    fs: &'a Fs,
    source: &'a Path,
    target: &'a Path,
    options: CopyOptions,
) -> Result<(), Exception> {
    for (item, is_dir) in read_dir_items(fs, source).await? {
        let Ok(item_relative_path) = item.strip_prefix(source) else {
            continue;
        };
        let target_item =
            if item_relative_path == Path::new("") { target.to_path_buf() } else { target.join(item_relative_path) };
        if is_dir {
            if !options.overwrite && fs.metadata(&target_item).await.is_ok_and(|m| m.is_some()) {
                if options.ignore_if_exists {
                    continue;
                }
                return Err(exception!("{target_item:?} already exists"));
            }
            fs.remove_dir(&target_item, RemoveOptions { recursive: true, ignore_if_not_exists: true }).await.ok();
            fs.create_dir(&target_item).await?;
        } else {
            fs.copy_file(&item, &target_item, options).await?;
        }
    }
    Ok(())
}

/// Returns (path, is_dir) for every entry, recursively.
async fn read_dir_items<'a>(fs: &'a Fs, source: &'a Path) -> Result<Vec<(PathBuf, bool)>, Exception> {
    let mut items = Vec::new();
    read_recursive(fs, source, &mut items).await?;
    Ok(items)
}

fn read_recursive<'a>(
    fs: &'a Fs,
    source: &'a Path,
    output: &'a mut Vec<(PathBuf, bool)>,
) -> BoxFuture<'a, Result<(), Exception>> {
    use futures::future::FutureExt as _;

    async move {
        let metadata = fs.metadata(source).await?.ok_or_else(|| exception!("path does not exist: {source:?}"))?;

        if metadata.is_dir {
            output.push((source.to_path_buf(), true));
            let mut children = fs.read_dir(source).await?;
            while let Some(child_path) = children.next().await {
                if let Ok(child_path) = child_path {
                    read_recursive(fs, &child_path, output).await?;
                }
            }
        } else {
            output.push((source.to_path_buf(), false));
        }
        Ok(())
    }
    .boxed()
}

fn read_regular_file(path: &Path) -> Result<String, Exception> {
    if !(fs::metadata(path).is_ok_and(|metadata| metadata.is_file())) {
        return Err(exception!("{path:?} is not a file"));
    }
    fs::read_to_string(path).map_err(|error| exception!(source = error, "Failed to read file {}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::thread;

    use gpui::PlatformDispatcher;
    use gpui::Priority;
    use gpui::RunnableVariant;
    use gpui::block_on;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn io_exception_new_keeps_the_kinds_callers_handle() {
        let new = |kind| IoException::new("op", io::Error::from(kind));
        assert!(matches!(new(io::ErrorKind::NotFound), IoException::NotFound(_)));
        assert!(matches!(new(io::ErrorKind::AlreadyExists), IoException::AlreadyExists(_)));
        assert!(matches!(new(io::ErrorKind::PermissionDenied), IoException::Other(_)));
    }

    #[test]
    fn io_exception_converts_to_and_from_exception() {
        let exception = Exception::from(IoException::new("op", io::Error::from(io::ErrorKind::NotFound)));
        assert_eq!(exception.message, "op");
        assert!(exception.source.is_some());
        assert!(matches!(IoException::from(exception), IoException::Other(_)));
    }

    struct ThreadDispatcher;

    impl PlatformDispatcher for ThreadDispatcher {
        fn is_main_thread(&self) -> bool {
            false
        }

        fn dispatch(&self, runnable: RunnableVariant, _: Priority) {
            thread::spawn(move || runnable.run());
        }

        fn dispatch_on_main_thread(&self, runnable: RunnableVariant) {
            thread::spawn(move || runnable.run());
        }

        fn dispatch_after(&self, duration: Duration, runnable: RunnableVariant) {
            thread::spawn(move || {
                thread::sleep(duration);
                runnable.run();
            });
        }
    }

    #[test]
    fn rename_and_load_report_missing_and_existing_paths() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("file");
        let other = dir.path().join("other");
        let missing = dir.path().join("missing");
        fs::write(&file, "x").unwrap();
        fs::write(&other, "y").unwrap();
        let fs = Fs::new(BackgroundExecutor::new(Arc::new(ThreadDispatcher)));
        assert!(matches!(fs.open_sync(&missing), Err(IoException::NotFound(_))));
        assert!(matches!(block_on(fs.load(&missing)), Err(IoException::NotFound(_))));
        let rename = fs.rename(&file, &other, RenameOptions::default());
        assert!(matches!(block_on(rename), Err(IoException::AlreadyExists(_))));
        let rename = fs.rename(&missing, &file, RenameOptions { overwrite: true, ..RenameOptions::default() });
        assert!(matches!(block_on(rename), Err(IoException::NotFound(_))));
    }

    #[test]
    fn rename_creates_missing_parents_and_still_refuses_to_overwrite() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("file");
        let other = dir.path().join("other");
        let nested = dir.path().join("a/b/file");
        fs::write(&file, "x").unwrap();
        fs::write(&other, "y").unwrap();
        let fs = Fs::new(BackgroundExecutor::new(Arc::new(ThreadDispatcher)));
        let options = RenameOptions { create_parents: true, ..RenameOptions::default() };
        block_on(fs.rename(&file, &nested, options)).unwrap();
        assert_eq!(fs::read_to_string(&nested).unwrap(), "x");
        assert!(matches!(block_on(fs.rename(&other, &nested, options)), Err(IoException::AlreadyExists(_))));
        let elsewhere = dir.path().join("c/file");
        assert!(matches!(block_on(fs.rename(&file, &elsewhere, options)), Err(IoException::NotFound(_))));
    }

    #[test]
    fn read_regular_file_rejects_fifos() {
        use std::os::unix::ffi::OsStrExt as _;

        let dir = TempDir::new().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "x").unwrap();
        assert_eq!(read_regular_file(&file).unwrap(), "x");
        read_regular_file(&dir.path().join("missing")).unwrap_err();

        // Opening a FIFO for reading blocks until a writer opens it.
        let fifo = dir.path().join("fifo");
        let fifo_c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        read_regular_file(&fifo).unwrap_err();
    }

    #[test]
    fn file_current_path_follows_renames() {
        let dir = TempDir::new().unwrap();
        let dir_path = fs::canonicalize(dir.path()).unwrap();
        let old = dir_path.join("old.txt");
        let new = dir_path.join("new.txt");
        fs::write(&old, "x").unwrap();

        let file = File::open(&old).unwrap();
        assert_eq!(file_current_path(&file).unwrap(), old);
        fs::rename(&old, &new).unwrap();
        assert_eq!(file_current_path(&file).unwrap(), new);
    }
}
