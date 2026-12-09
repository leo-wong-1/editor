use std::borrow::Cow;
use std::iter;
use std::slice;
use std::str;

use exception::Exception;
use exception::exception;
use futures::future;
mod gitignore;
mod ignore;
mod worktree_settings;

use std::any::Any;
use std::borrow::Borrow as _;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::collections::hash_map;
use std::ffi::OsStr;
use std::fmt;
use std::io::Read;
use std::io::Seek as _;
use std::mem;
use std::ops::Bound;
use std::ops::Deref;
use std::ops::DerefMut;
use std::ops::Range;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;
use std::time::Instant;

use async_channel::Sender;
use async_macos::yield_now;
use file_content::ByteContent;
use file_content::DecodingReader;
use file_content::decode_byte_header;
use file_content::detect_encoding;
use file_content::read_byte_header;
use fs::Fs;
use fs::MTime;
use fs::PathEvent;
use fs::PathEventKind;
use fs::RemoveOptions;
use fs::TrashId;
use fs::Watcher;
use fs::copy_recursive;
use futures::FutureExt as _;
use futures::Stream;
use futures::StreamExt as _;
use futures::channel::mpsc;
use futures::channel::mpsc::UnboundedSender;
use futures::channel::oneshot;
use futures::select_biased;
use futures::stream;
use futures::task::Poll;
use fuzzy::CharBag;
use git::BISECT_LOG;
use git::COMMIT_MESSAGE;
use git::DOT_GIT;
use git::FETCH_HEAD;
use git::FSMONITOR_DAEMON;
use git::GC_PID;
use git::GITIGNORE;
use git::HOOKS_DIR;
use git::INFO_DIR;
use git::LFS_DIR;
use git::LOGS_DIR;
use git::LOGS_REF_STASH;
use git::OBJECTS_DIR;
use git::ORIG_HEAD;
use git::REBASE_APPLY_DIR;
use git::REBASE_MERGE_DIR;
use git::REFS_DIR;
use git::REFTABLE_DIR;
use git::REPO_EXCLUDE;
use git::SEQUENCER_DIR;
use git::status::GitSummary;
use gitignore::Gitignore;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::BackgroundExecutor;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::Priority;
use gpui::Task;
pub(crate) use ignore::IgnoreKind;
pub(crate) use ignore::IgnoreStack;
use language::DiskState;
use language::WorktreeId;
use parking_lot::Mutex;
use path::SanitizedPath;
use path::home_dir;
use path::rel_path::RelPath;
use path::rel_path::RelPathBuf;
use rope::Rope;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use smallvec::SmallVec;
use smallvec::smallvec;
use sum_tree::Bias;
use sum_tree::Dimensions;
use sum_tree::Edit;
use sum_tree::KeyedItem;
use sum_tree::SeekTarget;
use sum_tree::SumTree;
use sum_tree::Summary;
use sum_tree::TreeMap;
use sum_tree::TreeSet;
use text::LineEnding;
pub use worktree_settings::WorktreeSettings;

pub mod error_code {
    use exception::ErrorCode;

    pub const FILE_TOO_LARGE: ErrorCode = ErrorCode::new("FILE_TOO_LARGE");
}

const FS_WATCH_LATENCY: Duration = Duration::from_millis(100);

/// Native watchers report the root itself moving, but not an ancestor rename, which leaves the
/// watcher attached to a vanished path.
const ROOT_PATH_CHECK_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum CreatedEntry {
    /// Got created and indexed by the worktree, receiving a corresponding entry.
    Included(Entry),
    /// Got created, but not indexed due to falling under exclusion filters.
    Excluded { abs_path: PathBuf },
}

#[derive(Debug)]
pub struct LoadedFile {
    pub file: Arc<File>,
    pub text: Rope,
    pub line_ending: LineEnding,
    pub is_writable: bool,
}

pub struct LoadedBinaryFile {
    pub file: Arc<File>,
    pub content: Vec<u8>,
}

impl fmt::Debug for LoadedBinaryFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedBinaryFile")
            .field("file", &self.file)
            .field("content_bytes", &self.content.len())
            .finish()
    }
}

pub struct Worktree {
    snapshot: LocalSnapshot,
    scan_requests_tx: Sender<ScanRequest>,
    path_prefixes_to_scan_tx: Sender<PathPrefixScanRequest>,
    is_scanning: (watch::Sender<bool>, watch::Receiver<bool>),
    snapshot_subscriptions: VecDeque<(usize, oneshot::Sender<()>)>,
    background_scanner_tasks: Vec<Task<()>>,
    fs: Arc<Fs>,
    fs_case_sensitive: bool,
    visible: bool,
    library_name: Option<Arc<str>>,
    next_entry_id: Arc<AtomicUsize>,
    settings: WorktreeSettings,
    scanning_enabled: bool,
}

struct PathPrefixScanRequest {
    path: Arc<RelPath>,
    done: SmallVec<[oneshot::Sender<()>; 1]>,
}

struct ScanRequest {
    relative_paths: Vec<Arc<RelPath>>,
    /// Reload the whole tree and every repository's git state.
    rescan: bool,
    done: SmallVec<[oneshot::Sender<()>; 1]>,
}

impl ScanRequest {
    fn merge(&mut self, other: ScanRequest) {
        self.relative_paths.extend(other.relative_paths);
        self.rescan |= other.rescan;
        self.done.extend(other.done);
    }
}

#[derive(Clone)]
pub struct Snapshot {
    id: WorktreeId,
    /// The absolute path of the worktree root.
    abs_path: Arc<SanitizedPath>,
    root_name: Arc<RelPath>,
    root_char_bag: CharBag,
    entries_by_path: SumTree<Entry>,
    entries_by_id: SumTree<PathEntry>,
    root_repo_common_dir: Option<Arc<SanitizedPath>>,
    root_repo_is_linked_worktree: bool,

    /// Bumped each time a scan of some paths starts, from a worktree operation or a filesystem event.
    scan_id: usize,

    /// Latest scan completed along with all before it; may lag `scan_id` by more than one.
    completed_scan_id: usize,
}

/// Usually the folder containing `.git`, but the project root when a subfolder of a repository is opened.
#[derive(Clone, Debug, Ord, PartialOrd, Eq, PartialEq, Hash)]
enum WorkDirectory {
    InProject { relative_path: Arc<RelPath> },
    AboveProject { absolute_path: Arc<Path>, location_in_repo: Arc<Path> },
}

impl WorkDirectory {
    fn path_key(&self) -> PathKey {
        match self {
            WorkDirectory::InProject { relative_path } => PathKey(Arc::clone(relative_path)),
            WorkDirectory::AboveProject { .. } => PathKey(RelPath::empty_arc()),
        }
    }

    /// The path may still belong to a nested repository in between.
    fn directory_contains(&self, path: &RelPath) -> bool {
        match self {
            WorkDirectory::InProject { relative_path } => path.starts_with(relative_path),
            WorkDirectory::AboveProject { .. } => true,
        }
    }
}

impl Default for WorkDirectory {
    fn default() -> Self {
        Self::InProject { relative_path: Arc::from(RelPath::empty()) }
    }
}

#[derive(Clone)]
pub struct LocalSnapshot {
    snapshot: Snapshot,
    global_gitignore: Option<Arc<Gitignore>>,
    /// Exclude files for all git repositories in the worktree, indexed by their absolute path.
    /// The boolean indicates whether the gitignore needs to be updated.
    repo_exclude_by_work_dir_abs_path: FxHashMap<Arc<Path>, (Arc<Gitignore>, bool)>,
    /// All of the gitignore files in the worktree, indexed by their absolute path.
    /// The boolean indicates whether the gitignore needs to be updated.
    ignores_by_parent_abs_path: FxHashMap<Arc<Path>, (Arc<Gitignore>, bool)>,
    /// All of the git repositories in the worktree, indexed by the project entry
    /// id of their parent directory.
    git_repositories: TreeMap<ProjectEntryId, LocalRepositoryEntry>,
    /// The file handle of the worktree root
    /// (so we can find it after it's been moved).
    root_file_handle: Option<Arc<std::fs::File>>,
    /// Translates FSEvents canonical paths of watched external symlinked dirs back to worktree paths.
    external_canonical_to_relative: BTreeMap<Arc<Path>, Arc<RelPath>>,
}

struct BackgroundScannerState {
    snapshot: LocalSnapshot,
    symlink_paths_by_target: FxHashMap<Arc<Path>, SmallVec<[Arc<RelPath>; 1]>>,
    scanned_dirs: FxHashSet<ProjectEntryId>,
    watched_dir_abs_paths_by_entry_id: FxHashMap<ProjectEntryId, Arc<Path>>,
    path_prefixes_to_scan: FxHashSet<Arc<RelPath>>,
    paths_to_scan: FxHashSet<Arc<RelPath>>,
    removed_entries: RemovedEntries,
    changed_paths: Vec<Arc<RelPath>>,
    prev_snapshot: Snapshot,
    scanning_enabled: bool,
}

/// Ids may be reused when the inode reappears elsewhere or the path is re-created; symlink aliases
/// share an inode, so the path index lets an exact match beat the inode rename heuristic.
#[derive(Default)]
struct RemovedEntries {
    current: RemovedEntriesGeneration,
    previous: RemovedEntriesGeneration,
}

#[derive(Default)]
struct RemovedEntriesGeneration {
    by_inode: FxHashMap<u64, Entry>,
    by_path: FxHashMap<Arc<RelPath>, Entry>,
}

impl RemovedEntries {
    fn is_empty(&self) -> bool {
        self.current.is_empty() && self.previous.is_empty()
    }

    fn insert(&mut self, entry: &Entry) {
        self.current.insert(entry);
    }

    fn take_by_path(&mut self, path: &RelPath, inode: u64) -> Option<Entry> {
        self.current.take_by_path(path, inode).or_else(|| self.previous.take_by_path(path, inode))
    }

    fn take_by_inode(&mut self, inode: u64) -> Option<Entry> {
        self.current.take_by_inode(inode).or_else(|| self.previous.take_by_inode(inode))
    }

    fn rotate(&mut self) -> impl Iterator<Item = Entry> {
        let dropped = mem::replace(&mut self.previous, mem::take(&mut self.current));
        dropped.by_inode.into_values().chain(dropped.by_path.into_values())
    }
}

impl RemovedEntriesGeneration {
    fn is_empty(&self) -> bool {
        self.by_inode.is_empty() && self.by_path.is_empty()
    }

    fn insert(&mut self, entry: &Entry) {
        self.by_path.insert(Arc::clone(&entry.path), entry.clone());
        match self.by_inode.entry(entry.inode) {
            hash_map::Entry::Occupied(mut o) => {
                if entry.id > o.get().id {
                    o.insert(entry.clone());
                }
            }
            hash_map::Entry::Vacant(v) => {
                v.insert(entry.clone());
            }
        }
    }

    fn take_by_path(&mut self, path: &RelPath, inode: u64) -> Option<Entry> {
        if self.by_path.get(path)?.inode != inode {
            return None;
        }
        let removed = self.by_path.remove(path)?;
        if let hash_map::Entry::Occupied(o) = self.by_inode.entry(removed.inode)
            && o.get().id == removed.id
        {
            o.remove();
        }
        Some(removed)
    }

    fn take_by_inode(&mut self, inode: u64) -> Option<Entry> {
        let removed = self.by_inode.remove(&inode)?;
        if let hash_map::Entry::Occupied(o) = self.by_path.entry(Arc::clone(&removed.path))
            && o.get().id == removed.id
        {
            o.remove();
        }
        Some(removed)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct EventRoot {
    path: Arc<RelPath>,
    was_rescanned: bool,
}

#[derive(Debug, Clone)]
struct LocalRepositoryEntry {
    work_directory_id: ProjectEntryId,
    work_directory: WorkDirectory,
    work_directory_abs_path: Arc<Path>,
    git_dir_scan_id: usize,
    /// The .git entry that created this repository; may be a gitfile pointing elsewhere.
    dot_git_abs_path: Arc<Path>,
    /// Same as `dot_git_abs_path` normally, the main repo's `.git` for a linked worktree, and
    /// `repository_dir_abs_path` for a submodule (no `commondir` file).
    common_dir_abs_path: Arc<Path>,
    /// A subdirectory of the commondir (e.g. `.git/modules/foo`) for submodules and linked worktrees.
    repository_dir_abs_path: Arc<Path>,
}

impl sum_tree::Item for LocalRepositoryEntry {
    type Summary = PathSummary<sum_tree::NoSummary>;

    fn summary(&self, (): <Self::Summary as Summary>::Context<'_>) -> Self::Summary {
        PathSummary { max_path: self.work_directory.path_key().0, item_summary: sum_tree::NoSummary }
    }
}

impl KeyedItem for LocalRepositoryEntry {
    type Key = PathKey;

    fn key(&self) -> Self::Key {
        self.work_directory.path_key()
    }
}

impl Deref for LocalRepositoryEntry {
    type Target = WorkDirectory;

    fn deref(&self) -> &Self::Target {
        &self.work_directory
    }
}

impl Deref for LocalSnapshot {
    type Target = Snapshot;

    fn deref(&self) -> &Self::Target {
        &self.snapshot
    }
}

impl DerefMut for LocalSnapshot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.snapshot
    }
}

#[allow(clippy::large_enum_variant)]
enum ScanState {
    Started,
    Updated {
        snapshot: LocalSnapshot,
        changes: UpdatedEntriesSet,
        barrier: SmallVec<[oneshot::Sender<()>; 1]>,
        scanning: bool,
    },
    RootUpdated {
        new_path: Arc<SanitizedPath>,
    },
    RootDeleted,
}

#[derive(Debug, Clone)]
pub enum Event {
    UpdatedEntries(UpdatedEntriesSet),
    UpdatedGitRepositories(UpdatedGitRepositoriesSet),
    DeletedEntry(ProjectEntryId),
    /// The worktree root itself has been deleted (for single-file worktrees).
    Deleted,
}

impl EventEmitter<Event> for Worktree {}

impl Worktree {
    pub async fn local(
        path: impl Into<Arc<Path>>,
        visible: bool,
        fs: Arc<Fs>,
        next_entry_id: Arc<AtomicUsize>,
        scanning_enabled: bool,
        worktree_id: WorktreeId,
        cx: &mut AsyncApp,
    ) -> Result<Entity<Self>, Exception> {
        let abs_path = path.into();
        let metadata =
            fs.metadata(&abs_path).await.map_err(|error| exception!("failed to stat worktree path", source = error))?;

        let fs_case_sensitive = fs.is_case_sensitive(&abs_path);

        let root_file_handle = if metadata.as_ref().is_some() {
            match fs.open_sync(&abs_path).map(Arc::new).map_err(|error| {
                exception!(format!("failed to open local worktree root at {}", abs_path.display()), source = error)
            }) {
                Ok(handle) => Some(handle),
                Err(error) => {
                    log::error!("{error:#}");
                    None
                }
            }
        } else {
            None
        };

        let (root_repo_common_dir, root_repo_is_linked_worktree) = if visible {
            discover_root_repo_metadata(&abs_path, fs.as_ref())
                .await
                .map_or((None, false), |(common_dir, is_linked_worktree)| {
                    (Some(SanitizedPath::from_arc(common_dir)), is_linked_worktree)
                })
        } else {
            (None, false)
        };
        Ok(cx.new(move |cx: &mut Context<Worktree>| {
            let mut snapshot = LocalSnapshot {
                ignores_by_parent_abs_path: FxHashMap::default(),
                global_gitignore: Option::default(),
                repo_exclude_by_work_dir_abs_path: FxHashMap::default(),
                git_repositories: TreeMap::default(),
                external_canonical_to_relative: BTreeMap::default(),
                snapshot: Snapshot::new(
                    worktree_id,
                    abs_path.file_name().and_then(|f| f.to_str()).map_or_else(RelPath::empty_arc, |f| {
                        RelPath::from_unix_str(f).expect("file name is a valid relative path").into()
                    }),
                    Arc::clone(&abs_path),
                ),
                root_file_handle,
            };
            snapshot.root_repo_common_dir = root_repo_common_dir;
            snapshot.root_repo_is_linked_worktree = root_repo_is_linked_worktree;

            let settings = WorktreeSettings::get().clone();

            if let Some(metadata) = metadata {
                let mut entry = Entry::new(
                    RelPath::empty_arc(),
                    &metadata,
                    ProjectEntryId::new(&next_entry_id),
                    snapshot.root_char_bag,
                    None,
                );
                if metadata.is_dir {
                    if !scanning_enabled {
                        entry.kind = EntryKind::UnloadedDir;
                    }
                } else if let Some(file_name) = abs_path.file_name()
                    && let Some(file_name) = file_name.to_str()
                    && let Ok(path) = RelPath::from_unix_str(file_name)
                {
                    entry.is_hidden = settings.is_path_hidden(path);
                }
                snapshot.insert_entry(entry, None);
            }

            let (scan_requests_tx, scan_requests_rx) = async_channel::unbounded();
            let (path_prefixes_to_scan_tx, path_prefixes_to_scan_rx) = async_channel::unbounded();
            let mut worktree = Worktree {
                next_entry_id,
                snapshot,
                is_scanning: watch::channel(true),
                snapshot_subscriptions: VecDeque::default(),
                scan_requests_tx,
                path_prefixes_to_scan_tx,
                background_scanner_tasks: Vec::new(),
                fs,
                fs_case_sensitive,
                visible,
                library_name: None,
                settings,
                scanning_enabled,
            };
            worktree.start_background_scanner(scan_requests_rx, path_prefixes_to_scan_rx, cx);
            worktree
        }))
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.snapshot.clone()
    }

    pub fn completed_scan_id(&self) -> usize {
        self.snapshot.completed_scan_id
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    /// Library sources (e.g. a registry crate) are invisible worktrees with their own panel section, opened read-only.
    pub const fn library_name(&self) -> Option<&Arc<str>> {
        self.library_name.as_ref()
    }

    pub fn set_library_name(&mut self, library_name: Option<Arc<str>>) {
        self.library_name = library_name;
    }

    pub fn abs_path(&self) -> Arc<Path> {
        SanitizedPath::cast_arc(Arc::clone(&self.abs_path))
    }

    pub fn trash_entry(
        &mut self,
        entry_id: ProjectEntryId,
        cx: &mut Context<Worktree>,
    ) -> Option<Task<Result<TrashId, Exception>>> {
        let entry = self.entry_for_id(entry_id)?.clone();

        let task = self.trash_entry_inner(entry.clone(), cx);

        let mut ids = vec![entry_id];
        self.get_children_ids_recursive(&entry.path, &mut ids);

        for id in ids {
            cx.emit(Event::DeletedEntry(id));
        }
        Some(task)
    }

    pub fn delete_entry(
        &mut self,
        entry_id: ProjectEntryId,
        cx: &mut Context<Worktree>,
    ) -> Option<Task<Result<(), Exception>>> {
        let entry = self.entry_for_id(entry_id)?.clone();

        let task = self.delete_entry_inner(entry.clone(), cx);

        let mut ids = vec![entry_id];
        let path = entry.path;

        self.get_children_ids_recursive(&path, &mut ids);

        for id in ids {
            cx.emit(Event::DeletedEntry(id));
        }
        Some(task)
    }

    fn get_children_ids_recursive(&self, path: &RelPath, ids: &mut Vec<ProjectEntryId>) {
        let children_iter = self.child_entries(path);
        for child in children_iter {
            ids.push(child.id);
            self.get_children_ids_recursive(&child.path, ids);
        }
    }

    pub fn is_single_file(&self) -> bool {
        self.root_dir().is_none()
    }

    /// For visible worktrees, returns the path with the worktree name as the first component.
    /// Otherwise, returns an absolute path.
    fn full_path(&self, worktree_relative_path: &RelPath) -> PathBuf {
        if self.is_visible() {
            self.root_name().join(worktree_relative_path).display().to_owned().into()
        } else {
            let full_path = self.abs_path();
            let mut full_path_string = if let Ok(stripped) = full_path.strip_prefix(home_dir()) {
                format!("~/{}", stripped.to_string_lossy())
            } else {
                full_path.to_string_lossy().into_owned()
            };

            if worktree_relative_path.components().next().is_some() {
                full_path_string.push('/');
                full_path_string.push_str(worktree_relative_path.display());
            }

            full_path_string.into()
        }
    }

    pub const fn fs(&self) -> &Arc<Fs> {
        &self.fs
    }

    pub const fn fs_is_case_sensitive(&self) -> bool {
        self.fs_case_sensitive
    }

    fn restart_background_scanners(&mut self, cx: &Context<Worktree>) {
        let (scan_requests_tx, scan_requests_rx) = async_channel::unbounded();
        let (path_prefixes_to_scan_tx, path_prefixes_to_scan_rx) = async_channel::unbounded();
        self.scan_requests_tx = scan_requests_tx;
        self.path_prefixes_to_scan_tx = path_prefixes_to_scan_tx;

        self.start_background_scanner(scan_requests_rx, path_prefixes_to_scan_rx, cx);
        let always_included_entries = self
            .snapshot
            .entries(true, 0)
            .filter(|entry| entry.is_always_included)
            .map(|entry| Arc::clone(&entry.path))
            .collect::<Vec<_>>();
        log::debug!("refreshing entries for the following always included paths: {always_included_entries:?}");

        // Cleans up old always included entries to ensure they get updated properly. Otherwise,
        // nested always included entries may not get updated and will result in out-of-date info.
        drop(self.refresh_entries_for_paths(always_included_entries));
    }

    fn start_background_scanner(
        &mut self,
        scan_requests_rx: async_channel::Receiver<ScanRequest>,
        path_prefixes_to_scan_rx: async_channel::Receiver<PathPrefixScanRequest>,
        cx: &Context<Worktree>,
    ) {
        let snapshot = self.local_snapshot();
        let next_entry_id = Arc::clone(&self.next_entry_id);
        let fs = Arc::clone(&self.fs);
        let scanning_enabled = self.scanning_enabled;
        let track_git_repositories = self.visible;
        let settings = self.settings.clone();
        let (scan_states_tx, mut scan_states_rx) = mpsc::unbounded();
        let background_scanner = cx.background_spawn({
            let abs_path = snapshot.abs_path.as_path().to_path_buf();
            let background = cx.background_executor().clone();
            async move {
                let (events, watcher) = if scanning_enabled {
                    fs.watch(&abs_path, FS_WATCH_LATENCY).await
                } else {
                    (
                        Box::pin(stream::pending()) as Pin<Box<dyn Stream<Item = Vec<PathEvent>> + Send>>,
                        Arc::new(NullWatcher) as Arc<dyn Watcher>,
                    )
                };
                let fs_case_sensitive = fs.is_case_sensitive(&abs_path);

                let is_single_file = snapshot.snapshot.root_dir().is_none();
                let mut scanner = BackgroundScanner {
                    fs,
                    fs_case_sensitive,
                    status_updates_tx: scan_states_tx,
                    executor: background,
                    scan_requests_rx,
                    deferred_rescan: Mutex::new(None),
                    path_prefixes_to_scan_rx,
                    next_entry_id,
                    state: Mutex::new(BackgroundScannerState {
                        prev_snapshot: snapshot.snapshot.clone(),
                        snapshot,
                        symlink_paths_by_target: FxHashMap::default(),
                        scanned_dirs: FxHashSet::default(),
                        watched_dir_abs_paths_by_entry_id: FxHashMap::default(),
                        scanning_enabled,
                        path_prefixes_to_scan: FxHashSet::default(),
                        paths_to_scan: FxHashSet::default(),
                        removed_entries: RemovedEntries::default(),
                        changed_paths: Vec::default(),
                    }),
                    phase: BackgroundScannerPhase::InitialScan,
                    settings,
                    watcher,
                    track_git_repositories,
                    is_single_file,
                };

                scanner.run(events).await;
            }
        });
        let scan_state_updater = cx.spawn(async move |this, cx| {
            while let Some((state, this)) = scan_states_rx.next().await.zip(this.upgrade()) {
                this.update(cx, |this, cx| match state {
                    ScanState::Started => {
                        this.is_scanning.0.send(true).ok();
                    }
                    ScanState::Updated { snapshot, changes, barrier, scanning } => {
                        this.is_scanning.0.send(scanning).ok();
                        this.set_snapshot(snapshot, changes, cx);
                        drop(barrier);
                    }
                    ScanState::RootUpdated { new_path } => {
                        this.update_abs_path_and_refresh(new_path, cx);
                    }
                    ScanState::RootDeleted => {
                        log::info!("worktree root {} no longer exists, closing worktree", this.abs_path().display());
                        cx.emit(Event::Deleted);
                    }
                });
            }
        });
        self.background_scanner_tasks = vec![background_scanner, scan_state_updater];
        self.is_scanning.0.send(true).ok();
    }

    fn set_snapshot(
        &mut self,
        mut new_snapshot: LocalSnapshot,
        entry_changes: UpdatedEntriesSet,
        cx: &mut Context<Worktree>,
    ) {
        let repo_changes = self.changed_repos(&self.snapshot, &new_snapshot);

        if let Some((common_dir, is_linked_worktree)) =
            new_snapshot.local_repo_for_work_directory_path(RelPath::empty()).map(|repo| {
                (
                    SanitizedPath::from_arc(Arc::clone(&repo.common_dir_abs_path)),
                    repo.repository_dir_abs_path != repo.common_dir_abs_path,
                )
            })
        {
            new_snapshot.root_repo_common_dir = Some(common_dir);
            new_snapshot.root_repo_is_linked_worktree = is_linked_worktree;
        } else {
            new_snapshot.root_repo_common_dir = None;
            new_snapshot.root_repo_is_linked_worktree = false;
        }

        self.snapshot = new_snapshot;

        if !entry_changes.is_empty() {
            cx.emit(Event::UpdatedEntries(entry_changes));
        }
        if !repo_changes.is_empty() {
            cx.emit(Event::UpdatedGitRepositories(repo_changes));
        }

        while let Some((scan_id, _)) = self.snapshot_subscriptions.front() {
            if self.snapshot.completed_scan_id >= *scan_id {
                let (_, tx) = self.snapshot_subscriptions.pop_front().expect("front was just checked");
                tx.send(()).ok();
            } else {
                break;
            }
        }
    }

    fn changed_repos(&self, old_snapshot: &LocalSnapshot, new_snapshot: &LocalSnapshot) -> UpdatedGitRepositoriesSet {
        fn clone<T: Clone, U: Clone>(value: &(&T, &U)) -> (T, U) {
            (value.0.clone(), value.1.clone())
        }

        let mut changes = Vec::new();
        let mut old_repos = old_snapshot.git_repositories.iter().peekable();
        let new_repos = new_snapshot.git_repositories.clone();
        let mut new_repos = new_repos.iter().peekable();

        loop {
            match (new_repos.peek().map(clone), old_repos.peek().map(clone)) {
                (Some((new_entry_id, new_repo)), Some((old_entry_id, old_repo))) => {
                    match Ord::cmp(&new_entry_id, &old_entry_id) {
                        Ordering::Less => {
                            changes.push(UpdatedGitRepository {
                                work_directory_id: new_entry_id,
                                old_work_directory_abs_path: None,
                                new_work_directory_abs_path: Some(Arc::clone(&new_repo.work_directory_abs_path)),
                                dot_git_abs_path: Some(Arc::clone(&new_repo.dot_git_abs_path)),
                                repository_dir_abs_path: Some(Arc::clone(&new_repo.repository_dir_abs_path)),
                                common_dir_abs_path: Some(new_repo.common_dir_abs_path),
                            });
                            new_repos.next();
                        }
                        Ordering::Equal => {
                            if new_repo.git_dir_scan_id != old_repo.git_dir_scan_id
                                || new_repo.work_directory_abs_path != old_repo.work_directory_abs_path
                            {
                                changes.push(UpdatedGitRepository {
                                    work_directory_id: new_entry_id,
                                    old_work_directory_abs_path: Some(old_repo.work_directory_abs_path),
                                    new_work_directory_abs_path: Some(Arc::clone(&new_repo.work_directory_abs_path)),
                                    dot_git_abs_path: Some(Arc::clone(&new_repo.dot_git_abs_path)),
                                    repository_dir_abs_path: Some(Arc::clone(&new_repo.repository_dir_abs_path)),
                                    common_dir_abs_path: Some(new_repo.common_dir_abs_path),
                                });
                            }
                            new_repos.next();
                            old_repos.next();
                        }
                        Ordering::Greater => {
                            changes.push(UpdatedGitRepository {
                                work_directory_id: old_entry_id,
                                old_work_directory_abs_path: Some(old_repo.work_directory_abs_path),
                                new_work_directory_abs_path: None,
                                dot_git_abs_path: None,
                                repository_dir_abs_path: None,
                                common_dir_abs_path: None,
                            });
                            old_repos.next();
                        }
                    }
                }
                (Some((entry_id, repo)), None) => {
                    changes.push(UpdatedGitRepository {
                        work_directory_id: entry_id,
                        old_work_directory_abs_path: None,
                        new_work_directory_abs_path: Some(Arc::clone(&repo.work_directory_abs_path)),
                        dot_git_abs_path: Some(Arc::clone(&repo.dot_git_abs_path)),
                        repository_dir_abs_path: Some(Arc::clone(&repo.repository_dir_abs_path)),
                        common_dir_abs_path: Some(repo.common_dir_abs_path),
                    });
                    new_repos.next();
                }
                (None, Some((entry_id, repo))) => {
                    changes.push(UpdatedGitRepository {
                        work_directory_id: entry_id,
                        old_work_directory_abs_path: Some(Arc::clone(&repo.work_directory_abs_path)),
                        new_work_directory_abs_path: None,
                        dot_git_abs_path: Some(Arc::clone(&repo.dot_git_abs_path)),
                        repository_dir_abs_path: Some(Arc::clone(&repo.repository_dir_abs_path)),
                        common_dir_abs_path: Some(repo.common_dir_abs_path),
                    });
                    old_repos.next();
                }
                (None, None) => break,
            }
        }

        changes.into()
    }

    pub fn scan_complete(&self) -> impl Future<Output = ()> + use<> {
        let mut is_scanning_rx = self.is_scanning.1.clone();
        async move {
            while *watch::Receiver::borrow(&mut is_scanning_rx) {
                if is_scanning_rx.changed().await.is_err() {
                    break;
                }
            }
        }
    }

    pub fn wait_for_snapshot(&mut self, scan_id: usize) -> impl Future<Output = Result<(), Exception>> + use<> {
        let (tx, rx) = oneshot::channel();
        if self.snapshot.completed_scan_id >= scan_id {
            tx.send(()).ok();
        } else {
            match self.snapshot_subscriptions.binary_search_by_key(&scan_id, |probe| probe.0) {
                Ok(ix) | Err(ix) => self.snapshot_subscriptions.insert(ix, (scan_id, tx)),
            }
        }

        async move {
            rx.await?;
            Ok(())
        }
    }

    fn local_snapshot(&self) -> LocalSnapshot {
        self.snapshot.clone()
    }

    pub fn settings(&self) -> WorktreeSettings {
        self.settings.clone()
    }

    pub fn load_binary_file(
        &self,
        path: &RelPath,
        cx: &Context<Worktree>,
    ) -> Task<Result<LoadedBinaryFile, Exception>> {
        let path = Arc::from(path);
        let abs_path = self.absolutize(&path);
        let fs = Arc::clone(&self.fs);
        let entry = self.refresh_entry(Arc::clone(&path), None, cx);

        let worktree = cx.weak_entity();
        cx.background_spawn(async move {
            let content = fs.load_bytes(&abs_path).await?;

            let worktree = worktree.upgrade().ok_or_else(|| exception!("worktree was dropped"))?;
            let file = if let Some(entry) = entry.await? {
                File::for_entry(&entry, worktree)
            } else {
                let metadata = fs
                    .metadata(&abs_path)
                    .await
                    .map_err(|error| {
                        exception!(format!("Loading metadata for excluded file {abs_path:?}"), source = error)
                    })?
                    .ok_or_else(|| exception!(format!("Excluded file {abs_path:?} got removed during loading")))?;
                Arc::new(File {
                    entry_id: None,
                    worktree,
                    path,
                    disk_state: DiskState::Present { mtime: metadata.mtime, size: metadata.len },
                })
            };

            Ok(LoadedBinaryFile { file, content })
        })
    }

    pub fn load_file(&self, path: &RelPath, cx: &Context<Worktree>) -> Task<Result<LoadedFile, Exception>> {
        let path = Arc::from(path);
        let abs_path = self.absolutize(&path);
        let fs = Arc::clone(&self.fs);
        let entry = self.refresh_entry(Arc::clone(&path), None, cx);

        let this = cx.weak_entity();
        cx.background_spawn(async move {
            // Workaround for #27283: per-file memory use explodes (64GB+ for a 10GB file), so refuse huge files
            // rather than freeze the system.
            const FILE_SIZE_MAX: u64 = 6 * 1024 * 1024 * 1024; // 6GB
            let metadata = fs.metadata(&abs_path).await?;
            if let Some(metadata) = metadata.as_ref()
                && metadata.len >= FILE_SIZE_MAX
            {
                return Err(exception!("File is too large to load", code = error_code::FILE_TOO_LARGE));
            }
            let (text, line_ending) = decode_file_text_to_rope(fs.as_ref(), &abs_path).await?;
            let is_writable = metadata.is_some_and(|metadata| metadata.is_writable);

            let worktree = this.upgrade().ok_or_else(|| exception!("worktree was dropped"))?;
            let file = if let Some(entry) = entry.await? {
                File::for_entry(&entry, worktree)
            } else {
                let metadata = fs
                    .metadata(&abs_path)
                    .await
                    .map_err(|error| {
                        exception!(format!("Loading metadata for excluded file {abs_path:?}"), source = error)
                    })?
                    .ok_or_else(|| exception!(format!("Excluded file {abs_path:?} got removed during loading")))?;
                Arc::new(File {
                    entry_id: None,
                    worktree,
                    path,
                    disk_state: DiskState::Present { mtime: metadata.mtime, size: metadata.len },
                })
            };

            Ok(LoadedFile { file, text, line_ending, is_writable })
        })
    }

    /// Find the lowest path in the worktree's datastructures that is an ancestor.
    fn lowest_ancestor(&self, path: &RelPath) -> Arc<RelPath> {
        let mut lowest_ancestor = None;
        for path in path.ancestors() {
            if self.entry_for_path(path).is_some() {
                lowest_ancestor = Some(path.into());
                break;
            }
        }

        lowest_ancestor.unwrap_or_else(RelPath::empty_arc)
    }

    pub fn create_entry(
        &self,
        path: Arc<RelPath>,
        is_dir: bool,
        content: Option<Vec<u8>>,
        cx: &Context<Worktree>,
    ) -> Task<Result<CreatedEntry, Exception>> {
        let abs_path = self.absolutize(&path);
        let path_excluded = self.settings.is_path_excluded(&path);
        let fs = Arc::clone(&self.fs);
        let task_abs_path = abs_path.clone();
        let write = cx.background_spawn(async move {
            if is_dir {
                fs.create_dir(&task_abs_path)
                    .await
                    .map_err(|error| exception!(format!("creating directory {task_abs_path:?}"), source = error))
            } else {
                fs.write(&task_abs_path, content.as_deref().unwrap_or(&[]))
                    .await
                    .map_err(|error| exception!(format!("creating file {task_abs_path:?}"), source = error))
            }
        });

        let lowest_ancestor = self.lowest_ancestor(&path);
        cx.spawn(async move |this, cx| {
            write.await?;
            if path_excluded {
                return Ok(CreatedEntry::Excluded { abs_path });
            }

            let (result, refreshes) = this.update(cx, |this, cx| {
                let mut refreshes = Vec::new();
                let refresh_paths = path.strip_prefix(&lowest_ancestor).expect("path is under its lowest ancestor");
                for refresh_path in refresh_paths.ancestors() {
                    if refresh_path == RelPath::empty() {
                        continue;
                    }
                    let refresh_full_path = lowest_ancestor.join(refresh_path);

                    refreshes.push(this.refresh_entry(refresh_full_path.into(), None, cx));
                }
                (this.refresh_entry(path, None, cx), refreshes)
            })?;
            for refresh in refreshes {
                if let Err(error) = refresh.await {
                    log::error!("{error:#}");
                }
            }

            Ok(result.await?.map_or_else(|| CreatedEntry::Excluded { abs_path }, CreatedEntry::Included))
        })
    }

    pub fn write_file(
        &self,
        path: Arc<RelPath>,
        text: Rope,
        line_ending: LineEnding,
        cx: &Context<Worktree>,
    ) -> Task<Result<Arc<File>, Exception>> {
        let fs = Arc::clone(&self.fs);
        let abs_path = self.absolutize(&path);

        let write = cx.background_spawn({
            let fs = Arc::clone(&fs);
            let abs_path = abs_path.clone();
            async move { fs.save(&abs_path, &text, line_ending).await }
        });

        cx.spawn(async move |this, cx| {
            write.await?;
            let entry = this.update(cx, |this, cx| this.refresh_entry(Arc::clone(&path), None, cx))?.await?;
            let worktree = this.upgrade().ok_or_else(|| exception!("worktree dropped"))?;
            if let Some(entry) = entry {
                Ok(File::for_entry(&entry, worktree))
            } else {
                let metadata = fs
                    .metadata(&abs_path)
                    .await
                    .map_err(|error| {
                        exception!(
                            format!("Fetching metadata after saving the excluded buffer {abs_path:?}"),
                            source = error
                        )
                    })?
                    .ok_or_else(|| exception!(format!("Excluded buffer {path:?} got removed during saving")))?;
                Ok(Arc::new(File {
                    worktree,
                    path,
                    disk_state: DiskState::Present { mtime: metadata.mtime, size: metadata.len },
                    entry_id: None,
                }))
            }
        })
    }

    fn trash_entry_inner(&self, entry: Entry, cx: &Context<Worktree>) -> Task<Result<TrashId, Exception>> {
        let abs_path = self.absolutize(&entry.path);
        let fs = Arc::clone(&self.fs);

        cx.spawn(async move |this, cx| {
            let trash_id = if entry.is_file() {
                fs.trash(&abs_path, RemoveOptions::default()).await?
            } else {
                fs.trash(&abs_path, RemoveOptions { recursive: true, ignore_if_not_exists: false }).await?
            };

            this.update(cx, |this, _| this.refresh_entries_for_paths(vec![entry.path]))?.await.ok();

            Ok(trash_id)
        })
    }

    fn delete_entry_inner(&self, entry: Entry, cx: &Context<Worktree>) -> Task<Result<(), Exception>> {
        let abs_path = self.absolutize(&entry.path);
        let fs = Arc::clone(&self.fs);

        cx.spawn(async move |this, cx| {
            if entry.is_file() {
                fs.remove_file(&abs_path, RemoveOptions::default()).await?;
            } else {
                fs.remove_dir(&abs_path, RemoveOptions { recursive: true, ignore_if_not_exists: false }).await?;
            }

            this.update(cx, |this, _| this.refresh_entries_for_paths(vec![entry.path]))?.await.ok();

            Ok(())
        })
    }

    pub fn restore_entry(
        &mut self,
        trash_id: TrashId,
        cx: &mut Context<'_, Worktree>,
    ) -> Task<Result<Entry, Exception>> {
        let fs = Arc::clone(&self.fs);
        let worktree_abs_path = self.abs_path();

        cx.spawn(async move |this, cx| {
            let path_buf = fs.restore(trash_id).await?;
            let path = path_buf
                .strip_prefix(worktree_abs_path)
                .map_err(|error| exception!("Could not strip prefix", source = error))?;
            let path = Arc::from(RelPath::new(path)?.as_ref());

            let entry = this
                .update(cx, |this, cx| this.refresh_entry(path, None, cx))?
                .await?
                .ok_or_else(|| exception!("Entry not found after restore"))?;

            Ok(entry)
        })
    }

    pub fn copy_external_entries(
        &self,
        target_directory: &RelPath,
        paths: Vec<Arc<Path>>,
        cx: &Context<Worktree>,
    ) -> Task<Result<Vec<ProjectEntryId>, Exception>> {
        let target_directory = self.absolutize(target_directory);
        let worktree_path = self.abs_path();
        let fs = Arc::clone(&self.fs);
        let paths = paths
            .into_iter()
            .filter_map(|source| {
                let file_name = source.file_name()?;
                let target = target_directory.join(file_name);

                // Do not allow copying the same file to itself.
                if source.as_ref() == target.as_path() { None } else { Some((source, target)) }
            })
            .collect::<Vec<_>>();

        let paths_to_refresh = paths
            .iter()
            .filter_map(|(_, target)| {
                RelPath::new(target.strip_prefix(&worktree_path).ok()?).ok().map(|path| path.into_arc())
            })
            .collect::<Vec<_>>();

        cx.spawn(async move |this, cx| {
            let copy_result = cx
                .background_spawn(async move {
                    for (source, target) in paths {
                        copy_recursive(
                            fs.as_ref(),
                            &source,
                            &target,
                            fs::CopyOptions { overwrite: true, ..Default::default() },
                        )
                        .await
                        .map_err(|error| {
                            exception!(format!("Failed to copy file from {source:?} to {target:?}"), source = error)
                        })?;
                    }
                    Ok::<_, Exception>(())
                })
                .await;
            if let Err(error) = copy_result {
                log::error!("{error:#}");
            }
            let refresh =
                cx.read_entity(&this.upgrade().ok_or_else(|| exception!("Dropped worktree"))?, |this, _| {
                    Ok::<oneshot::Receiver<()>, Exception>(this.refresh_entries_for_paths(paths_to_refresh.clone()))
                })?;

            let refresh_result = cx
                .background_spawn(async move {
                    refresh.await.ok();
                    Ok::<_, Exception>(())
                })
                .await;
            if let Err(error) = refresh_result {
                log::error!("{error:#}");
            }

            let this = this.upgrade().ok_or_else(|| exception!("Dropped worktree"))?;
            Ok(cx.read_entity(&this, |this, _| {
                paths_to_refresh.iter().filter_map(|path| Some(this.entry_for_path(path)?.id)).collect()
            }))
        })
    }

    pub fn expand_entry(
        &self,
        entry_id: ProjectEntryId,
        cx: &Context<Worktree>,
    ) -> Option<Task<Result<(), Exception>>> {
        let path = Arc::clone(&self.entry_for_id(entry_id)?.path);
        let refresh = self.refresh_entries_for_paths(vec![path]);
        Some(cx.background_spawn(async move {
            refresh.await.ok();
            Ok(())
        }))
    }

    pub fn expand_all_for_entry(
        &self,
        entry_id: ProjectEntryId,
        cx: &Context<Worktree>,
    ) -> Option<Task<Result<(), Exception>>> {
        let path = Arc::clone(&self.entry_for_id(entry_id).expect("entry id is in the snapshot").path);
        let rx = self.add_path_prefix_to_scan(path);
        Some(cx.background_spawn(async move {
            rx.await.ok();
            Ok(())
        }))
    }

    pub fn refresh_entries_for_paths(&self, paths: Vec<Arc<RelPath>>) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.scan_requests_tx.try_send(ScanRequest { relative_paths: paths, rescan: false, done: smallvec![tx] }).ok();
        rx
    }

    /// Rescans the whole worktree and reloads git state, for changes the file
    /// watcher never reports (e.g. made by the host side of a VM mount).
    pub fn rescan(&self) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.scan_requests_tx
            .try_send(ScanRequest { relative_paths: Vec::new(), rescan: true, done: smallvec![tx] })
            .ok();
        rx
    }

    pub fn add_path_prefix_to_scan(&self, path_prefix: Arc<RelPath>) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        self.path_prefixes_to_scan_tx.try_send(PathPrefixScanRequest { path: path_prefix, done: smallvec![tx] }).ok();
        rx
    }

    pub fn refresh_entry(
        &self,
        path: Arc<RelPath>,
        old_path: Option<&Arc<RelPath>>,
        cx: &Context<Worktree>,
    ) -> Task<Result<Option<Entry>, Exception>> {
        if self.settings.is_path_excluded(&path) {
            return Task::ready(Ok(None));
        }
        let paths = if let Some(old_path) = old_path {
            vec![Arc::clone(old_path), Arc::clone(&path)]
        } else {
            vec![Arc::clone(&path)]
        };
        let t0 = Instant::now();
        let refresh = self.refresh_entries_for_paths(paths);
        // todo(lw): Hot foreground spawn
        cx.spawn(async move |this, cx| {
            refresh.await.ok();
            log::trace!("refreshed entry {path:?} in {:?}", t0.elapsed());
            let new_entry = this.read_with(cx, |this, _| {
                this.entry_for_path(&path)
                    .cloned()
                    .ok_or_else(|| exception!(format!("Could not find entry in worktree for {path:?} after refresh")))
            })??;
            Ok(Some(new_entry))
        })
    }

    pub fn update_abs_path_and_refresh(&mut self, new_path: Arc<SanitizedPath>, cx: &Context<Worktree>) {
        self.snapshot.git_repositories = TreeMap::default();
        self.snapshot.ignores_by_parent_abs_path = FxHashMap::default();
        let root_name = new_path.as_path().file_name().and_then(|f| f.to_str()).map_or_else(RelPath::empty_arc, |f| {
            RelPath::from_unix_str(f).expect("file name is a valid relative path").into()
        });
        self.snapshot.update_abs_path(new_path, root_name);
        self.restart_background_scanners(cx);
    }
}

impl Snapshot {
    fn new(id: WorktreeId, root_name: Arc<RelPath>, abs_path: Arc<Path>) -> Self {
        Snapshot {
            id,
            abs_path: SanitizedPath::from_arc(abs_path),
            root_char_bag: root_name.as_unix_str().chars().map(|c| c.to_ascii_lowercase()).collect(),
            root_name,
            entries_by_path: SumTree::default(),
            entries_by_id: SumTree::default(),
            root_repo_common_dir: None,
            root_repo_is_linked_worktree: false,
            scan_id: 1,
            completed_scan_id: 0,
        }
    }

    pub const fn id(&self) -> WorktreeId {
        self.id
    }

    pub const fn abs_path(&self) -> &Arc<Path> {
        SanitizedPath::cast_arc_ref(&self.abs_path)
    }

    pub fn root_repo_common_dir(&self) -> Option<&Arc<Path>> {
        self.root_repo_common_dir.as_ref().map(SanitizedPath::cast_arc_ref)
    }

    fn work_directory_abs_path(&self, work_directory: &WorkDirectory) -> PathBuf {
        match work_directory {
            WorkDirectory::InProject { relative_path } => self.absolutize(relative_path),
            WorkDirectory::AboveProject { absolute_path, .. } => absolute_path.as_ref().to_owned(),
        }
    }

    pub fn absolutize(&self, path: &RelPath) -> PathBuf {
        if path.file_name().is_some() {
            let mut abs_path = self.abs_path.to_string();
            for component in path.components() {
                if !abs_path.ends_with('/') {
                    abs_path.push('/');
                }
                abs_path.push_str(component);
            }
            PathBuf::from(abs_path)
        } else {
            self.abs_path.as_path().to_path_buf()
        }
    }

    pub fn contains_entry(&self, entry_id: ProjectEntryId) -> bool {
        self.entries_by_id.get(&entry_id, ()).is_some()
    }

    fn update_abs_path(&mut self, abs_path: Arc<SanitizedPath>, root_name: Arc<RelPath>) {
        self.abs_path = abs_path;
        if root_name != self.root_name {
            self.root_char_bag = root_name.as_unix_str().chars().map(|c| c.to_ascii_lowercase()).collect();
            self.root_name = root_name;
        }
    }

    pub fn entry_count(&self) -> usize {
        self.entries_by_path.summary().count
    }

    pub fn visible_entry_count(&self) -> usize {
        self.entries_by_path.summary().non_ignored_count
    }

    pub fn dir_count(&self) -> usize {
        let summary = self.entries_by_path.summary();
        summary.count - summary.file_count
    }

    pub fn visible_dir_count(&self) -> usize {
        let summary = self.entries_by_path.summary();
        summary.non_ignored_count - summary.non_ignored_file_count
    }

    pub fn file_count(&self) -> usize {
        self.entries_by_path.summary().file_count
    }

    pub fn visible_file_count(&self) -> usize {
        self.entries_by_path.summary().non_ignored_file_count
    }

    pub fn deferred_scan_dir_count(&self) -> usize {
        self.entries_by_path.summary().deferred_scan_dir_count
    }

    fn traverse_from_offset(
        &self,
        include_files: bool,
        include_dirs: bool,
        include_ignored: bool,
        start_offset: usize,
    ) -> Traversal<'_> {
        let mut cursor = self.entries_by_path.cursor(());
        cursor.seek(
            &TraversalTarget::Count { count: start_offset, include_files, include_dirs, include_ignored },
            Bias::Right,
        );
        Traversal { snapshot: self, cursor, include_files, include_dirs, include_ignored }
    }

    pub fn traverse_from_path(
        &self,
        include_files: bool,
        include_dirs: bool,
        include_ignored: bool,
        path: &RelPath,
    ) -> Traversal<'_> {
        Traversal::new(self, include_files, include_dirs, include_ignored, path)
    }

    pub fn files(&self, include_ignored: bool, start: usize) -> Traversal<'_> {
        self.traverse_from_offset(true, false, include_ignored, start)
    }

    pub fn directories(&self, include_ignored: bool, start: usize) -> Traversal<'_> {
        self.traverse_from_offset(false, true, include_ignored, start)
    }

    pub fn entries(&self, include_ignored: bool, start: usize) -> Traversal<'_> {
        self.traverse_from_offset(true, true, include_ignored, start)
    }

    pub fn child_entries<'a>(&'a self, parent_path: &'a RelPath) -> ChildEntriesIter<'a> {
        let options = ChildEntriesOptions { include_files: true, include_dirs: true, include_ignored: true };
        self.child_entries_with_options(parent_path, options)
    }

    fn child_entries_with_options<'a>(
        &'a self,
        parent_path: &'a RelPath,
        options: ChildEntriesOptions,
    ) -> ChildEntriesIter<'a> {
        let mut cursor = self.entries_by_path.cursor(());
        cursor.seek(&TraversalTarget::path(parent_path), Bias::Right);
        let traversal = Traversal {
            snapshot: self,
            cursor,
            include_files: options.include_files,
            include_dirs: options.include_dirs,
            include_ignored: options.include_ignored,
        };
        ChildEntriesIter { parent_path, traversal }
    }

    pub fn root_entry(&self) -> Option<&Entry> {
        self.entries_by_path.first()
    }

    /// Returns `None` for a single file worktree, or `Some(self.abs_path())` if
    /// it is a directory.
    pub fn root_dir(&self) -> Option<Arc<Path>> {
        self.root_entry().filter(|entry| entry.is_dir()).map(|_| Arc::clone(self.abs_path()))
    }

    pub fn root_name(&self) -> &RelPath {
        &self.root_name
    }

    pub fn root_name_str(&self) -> &str {
        self.root_name.as_unix_str()
    }

    pub fn entry_for_path(&self, path: &RelPath) -> Option<&Entry> {
        let entry = self.traverse_from_path(true, true, true, path).entry();
        entry.filter(|&entry| entry.path.as_ref() == path)
    }

    /// Ignored dirs aren't scanned until expanded, so an unscanned path uses its nearest scanned ancestor.
    pub fn is_path_ignored(&self, path: &RelPath) -> bool {
        path.ancestors().find_map(|ancestor| self.entry_for_path(ancestor)).is_some_and(|entry| entry.is_ignored)
    }

    pub fn entry_for_id(&self, id: ProjectEntryId) -> Option<&Entry> {
        let entry = self.entries_by_id.get(&id, ())?;
        self.entry_for_path(&entry.path)
    }
}

impl LocalSnapshot {
    /// Maps an absolute path inside a scanned external (symlinked) directory,
    /// given by its canonical form, to its path within this worktree.
    pub fn relative_path_for_external_abs_path(&self, abs_path: &Path) -> Option<RelPathBuf> {
        let mut query = abs_path;
        loop {
            let (canonical, relative) = self
                .external_canonical_to_relative
                .range::<Path, _>((Bound::Unbounded, Bound::Included(query)))
                .next_back()?;
            if let Ok(suffix) = abs_path.strip_prefix(canonical) {
                let suffix = RelPath::new(suffix).ok()?;
                return Some(relative.join(&suffix));
            }
            // Keys nest, so the nearest smaller key can be under a sibling; none lies between it and `query`,
            // so retry from their common ancestor.
            query = query.ancestors().find(|ancestor| canonical.starts_with(ancestor))?;
        }
    }

    fn local_repo_for_work_directory_path(&self, path: &RelPath) -> Option<&LocalRepositoryEntry> {
        self.git_repositories
            .iter()
            .map(|(_, entry)| entry)
            .find(|entry| entry.work_directory.path_key() == PathKey(path.into()))
    }

    /// `gitignore` is the entry's own contents when it is a `.gitignore` (`load_entry_gitignore`).
    fn insert_entry(&mut self, mut entry: Entry, gitignore: Option<Gitignore>) -> Entry {
        log::trace!("insert entry {:?}", entry.path);
        if let Some(ignore) = gitignore {
            let abs_path = self.absolutize(&entry.path);
            self.ignores_by_parent_abs_path
                .insert(abs_path.parent().expect("gitignore path has a parent").into(), (Arc::new(ignore), true));
        }

        if entry.kind == EntryKind::PendingDir
            && let Some(existing_entry) = self.entries_by_path.get(&PathKey(Arc::clone(&entry.path)), ())
        {
            entry.kind = existing_entry.kind;
        }

        let scan_id = self.scan_id;
        let removed = self.entries_by_path.insert_or_replace(entry.clone(), ());
        if let Some(removed) = removed
            && removed.id != entry.id
        {
            self.entries_by_id.remove(&removed.id, ());
        }
        self.entries_by_id.insert_or_replace(PathEntry { id: entry.id, path: Arc::clone(&entry.path), scan_id }, ());

        entry
    }

    fn ancestor_inodes_for_path(&self, path: &RelPath) -> TreeSet<u64> {
        let mut inodes = TreeSet::default();
        for ancestor in path.ancestors().skip(1) {
            if let Some(entry) = self.entry_for_path(ancestor) {
                inodes.insert(entry.inode);
            }
        }
        inodes
    }

    fn ignore_stack_for_abs_path(&self, abs_path: &Path, is_dir: bool, repos: &AncestorRepos) -> IgnoreStack {
        let mut new_ignores = Vec::new();
        let mut repo_excludes = Vec::new();
        let repo_root = repos.repo_root.clone();
        for (index, ancestor) in abs_path.ancestors().take(repos.ancestor_count).enumerate() {
            if index > 0 {
                if let Some((ignore, _)) = self.ignores_by_parent_abs_path.get(ancestor) {
                    new_ignores.push((ancestor, Some(Arc::clone(ignore))));
                } else {
                    new_ignores.push((ancestor, None));
                }
            }

            // Nested repositories are still governed by outer repositories' `info/exclude`, so collect them all.
            if let Some((repo_exclude, _)) = self.repo_exclude_by_work_dir_abs_path.get(ancestor) {
                repo_excludes.push(Arc::clone(repo_exclude));
            }
        }

        let mut ignore_stack = if let Some(global_gitignore) = self.global_gitignore.clone() {
            IgnoreStack::global(global_gitignore)
        } else {
            IgnoreStack::none()
        };

        for repo_exclude in repo_excludes.into_iter().rev() {
            ignore_stack = ignore_stack.append(IgnoreKind::RepoExclude, repo_exclude);
        }
        ignore_stack.global_ignore_root = Some(repo_root.clone().unwrap_or_else(|| Arc::clone(self.abs_path())));
        ignore_stack.repo_root = repo_root;
        let mut ancestor_ignore_stack = ignore_stack.clone();
        for (parent_abs_path, ignore) in new_ignores.into_iter().rev() {
            if ancestor_ignore_stack.is_abs_path_ignored(parent_abs_path, true) {
                ignore_stack = IgnoreStack::all();
                break;
            } else if let Some(ignore) = ignore {
                let kind = IgnoreKind::Gitignore(parent_abs_path.into());
                ancestor_ignore_stack = ancestor_ignore_stack.append(kind, Arc::clone(&ignore));
                ignore_stack = ignore_stack.append(IgnoreKind::Gitignore(parent_abs_path.into()), ignore);
            }
        }

        if ignore_stack.is_abs_path_ignored(abs_path, is_dir) {
            ignore_stack = IgnoreStack::all();
        }

        ignore_stack
    }
}

impl BackgroundScannerState {
    /// `ignore_stack` is the one for `abs_path` as a directory.
    fn enqueue_scan_dir(
        &self,
        abs_path: Arc<Path>,
        entry: &Entry,
        ignore_stack: IgnoreStack,
        scan_job_tx: &Sender<ScanJob>,
    ) {
        let path = Arc::clone(&entry.path);
        let mut ancestor_inodes = self.snapshot.ancestor_inodes_for_path(&path);

        if !ancestor_inodes.contains(&entry.inode) {
            ancestor_inodes.insert(entry.inode);
            scan_job_tx
                .try_send(ScanJob {
                    abs_path,
                    path,
                    ignore_stack,
                    scan_queue: scan_job_tx.clone(),
                    ancestor_inodes,
                    is_external: entry.is_external,
                })
                .expect("scan queue is open");
        }
    }

    fn reuse_entry_id(&mut self, entry: &mut Entry) {
        let Some(mtime) = entry.mtime else {
            return;
        };
        if let Some(entry_id) = self.reused_entry_id(&entry.path, entry.inode, mtime) {
            entry.id = entry_id;
        }
    }

    fn entry_id_for(&mut self, next_entry_id: &AtomicUsize, path: &RelPath, metadata: &fs::Metadata) -> ProjectEntryId {
        self.reused_entry_id(path, metadata.inode, metadata.mtime).unwrap_or_else(|| ProjectEntryId::new(next_entry_id))
    }

    fn reused_entry_id(&mut self, path: &RelPath, inode: u64, mtime: MTime) -> Option<ProjectEntryId> {
        if let Some(removed_entry) = self.removed_entries.take_by_path(path, inode) {
            return Some(removed_entry.id);
        }

        let existing_entry = self.snapshot.entry_for_path(path);

        // An excluded symlink can share this inode without representing a rename.
        if let Some(entry) = existing_entry
            && entry.inode == inode
        {
            return Some(entry.id);
        }

        // A removed inode may be reused by the OS for another file, so reuse the id only on equal mtime
        // (likely a rename) or equal path (likely an update).
        if let Some(removed_entry) = self.removed_entries.take_by_inode(inode) {
            (removed_entry.mtime == Some(mtime) || *removed_entry.path == *path).then_some(removed_entry.id)
        } else {
            Some(existing_entry?.id)
        }
    }

    fn populate_dir(
        &mut self,
        parent_path: &Arc<RelPath>,
        entries: impl IntoIterator<Item = Entry>,
        ignore: Option<Arc<Gitignore>>,
    ) {
        let mut parent_entry =
            if let Some(parent_entry) = self.snapshot.entries_by_path.get(&PathKey(Arc::clone(parent_path)), ()) {
                parent_entry.clone()
            } else {
                log::warn!("populating a directory {parent_path:?} that has been removed");
                return;
            };

        match parent_entry.kind {
            EntryKind::PendingDir | EntryKind::UnloadedDir => parent_entry.kind = EntryKind::Dir,
            EntryKind::Dir => {}
            EntryKind::File => return,
        }

        if let Some(ignore) = ignore {
            let abs_parent_path = self.snapshot.abs_path.as_path().join(parent_path.as_std_path()).into();
            self.snapshot.ignores_by_parent_abs_path.insert(abs_parent_path, (ignore, false));
        }

        let parent_entry_id = parent_entry.id;
        self.scanned_dirs.insert(parent_entry_id);
        let mut entries_by_path_edits = vec![Edit::Insert(parent_entry)];
        let mut entries_by_id_edits = Vec::new();

        for entry in entries {
            entries_by_id_edits.push(Edit::Insert(PathEntry {
                id: entry.id,
                path: Arc::clone(&entry.path),
                scan_id: self.snapshot.scan_id,
            }));
            entries_by_path_edits.push(Edit::Insert(entry));
        }

        self.snapshot.entries_by_path.edit(entries_by_path_edits, ());
        self.snapshot.entries_by_id.edit(entries_by_id_edits, ());

        if let Err(ix) = self.changed_paths.binary_search(parent_path) {
            self.changed_paths.insert(ix, Arc::clone(parent_path));
        }
    }

    fn remove_path_from_snapshot_and_unwatch(
        &mut self,
        path: &RelPath,
        watcher: &dyn Watcher,
        preserve_repository_watches: bool,
    ) {
        // Preserved watches mean a re-scan or depth-deferral unload with live repositories; pruning would
        // drop and re-create them with fresh `RepositoryId`s.
        let prune_repositories = !preserve_repository_watches;
        let removed_descendant_abs_paths = self.remove_path_from_snapshot(path, prune_repositories);
        self.unwatch_path(watcher, path, removed_descendant_abs_paths, preserve_repository_watches);
    }

    fn unwatch_path(
        &mut self,
        watcher: &dyn Watcher,
        path: &RelPath,
        removed_descendant_abs_paths: Vec<PathBuf>,
        preserve_repository_watches: bool,
    ) {
        let mut repository_watches_to_preserve = FxHashSet::<Arc<Path>>::default();
        if preserve_repository_watches {
            for repository in self.snapshot.git_repositories.values() {
                repository_watches_to_preserve.insert(Arc::clone(&repository.common_dir_abs_path));
                repository_watches_to_preserve.insert(Arc::clone(&repository.repository_dir_abs_path));
            }
        }

        for removed_dir_abs_path in removed_descendant_abs_paths {
            if repository_watches_to_preserve.contains(removed_dir_abs_path.as_path()) {
                continue;
            }
            if let Err(error) = watcher.remove(&removed_dir_abs_path) {
                log::error!("{error:#}");
            }
        }

        self.snapshot.external_canonical_to_relative.retain(|canonical, relative| {
            if relative.starts_with(path) {
                if !repository_watches_to_preserve.contains(canonical.as_ref())
                    && let Err(error) = watcher.remove(canonical.as_ref())
                {
                    log::error!("{error:#}");
                }
                false
            } else {
                true
            }
        });
    }

    fn remove_path_from_snapshot(&mut self, path: &RelPath, prune_repositories: bool) -> Vec<PathBuf> {
        log::trace!("background scanner removing path {path:?}");
        let mut new_entries;
        let removed_entries;
        {
            let mut cursor = self.snapshot.entries_by_path.cursor::<TraversalProgress>(());
            new_entries = cursor.slice(&TraversalTarget::path(path), Bias::Left);
            removed_entries = cursor.slice(&TraversalTarget::successor(path), Bias::Left);
            new_entries.append(cursor.suffix(), ());
        }
        self.snapshot.entries_by_path = new_entries;

        let mut removed_ids = Vec::with_capacity(removed_entries.summary().count);
        let mut removed_dir_abs_paths = Vec::new();
        for entry in removed_entries.cursor::<()>(()) {
            if entry.is_dir() {
                let watch_path = self
                    .watched_dir_abs_paths_by_entry_id
                    .remove(&entry.id)
                    .map_or_else(|| self.snapshot.absolutize(&entry.path), |path| path.as_ref().to_path_buf());
                removed_dir_abs_paths.push(watch_path);
            }

            self.removed_entries.insert(entry);

            if entry.path.file_name() == Some(GITIGNORE) {
                let abs_parent_path =
                    self.snapshot.absolutize(entry.path.parent().expect("gitignore entry has a parent"));
                if let Some((_, needs_update)) =
                    self.snapshot.ignores_by_parent_abs_path.get_mut(abs_parent_path.as_path())
                {
                    *needs_update = true;
                }
            }

            removed_ids.push(entry.id);
        }
        removed_ids.sort_unstable();
        removed_ids.dedup();

        self.snapshot.entries_by_id.edit(removed_ids.iter().map(|&id| Edit::Remove(id)).collect(), ());

        // Recursive refreshes re-scan immediately, so pruning here would make repositories flap with fresh
        // `RepositoryId`s; stale ones are reaped against the filesystem in `update_git_repositories`.
        if prune_repositories {
            self.snapshot.git_repositories.retain(|id, _| removed_ids.binary_search(id).is_err());
        }

        removed_dir_abs_paths
    }

    fn insert_git_repository(&mut self, repository: DiscoveredRepository) -> Result<(), Exception> {
        let DiscoveredRepository { work_directory, dot_git_abs_path, repository_dir_abs_path, common_dir_abs_path } =
            repository;
        let work_dir_entry = self.snapshot.entry_for_path(&work_directory.path_key().0).ok_or_else(|| {
            exception!(format!("working directory `{}` not indexed", work_directory.path_key().0.display()))
        })?;
        let work_directory_abs_path = self.snapshot.work_directory_abs_path(&work_directory);
        let work_directory_id = work_dir_entry.id;

        // Keep the existing `git_dir_scan_id` on re-insertion: resetting would lose a bump from this cycle,
        // and bumping would force spurious reloads; only `update_git_repositories` claims git changed.
        let git_dir_scan_id = self
            .snapshot
            .git_repositories
            .get(&work_directory_id)
            .map_or(0, |existing_repository| existing_repository.git_dir_scan_id);

        let local_repository = LocalRepositoryEntry {
            work_directory_id,
            work_directory,
            work_directory_abs_path: work_directory_abs_path.as_path().into(),
            git_dir_scan_id,
            dot_git_abs_path,
            common_dir_abs_path,
            repository_dir_abs_path,
        };

        self.snapshot.git_repositories.insert(work_directory_id, local_repository);

        log::trace!("inserting new local git repository");
        Ok(())
    }
}

/// Which ancestors of a path hold a `.git`, read from disk so that building
/// its ignore stack under the state lock needs no I/O.
struct AncestorRepos {
    /// The nearest repository root at or above the path.
    repo_root: Option<Arc<Path>>,
    /// How many ancestors, the path itself first, the ignore stack is built from.
    ancestor_count: usize,
}

async fn find_ancestor_repos(abs_path: &Path, worktree_abs_path: &Path, fs: &Fs) -> AncestorRepos {
    let mut repo_root = None;
    let mut ancestor_count = 0;
    for ancestor in abs_path.ancestors() {
        ancestor_count += 1;
        let is_repo_root = fs.metadata(&ancestor.join(DOT_GIT)).await.is_ok_and(|metadata| metadata.is_some());
        if is_repo_root {
            if repo_root.is_none() {
                repo_root = Some(Arc::from(ancestor));
            }

            // Stop at the repository containing the worktree root, but not at
            // ones nested below it, where its rules still apply.
            if worktree_abs_path.starts_with(ancestor) {
                break;
            }
        }
    }
    AncestorRepos { repo_root, ancestor_count }
}

/// Reads the entry at `path` as a gitignore when it is a `.gitignore` file, for `LocalSnapshot::insert_entry`.
async fn load_entry_gitignore(path: &RelPath, is_file: bool, abs_path: &Path, fs: &Fs) -> Option<Gitignore> {
    if !is_file || path.file_name() != Some(GITIGNORE) {
        return None;
    }
    match build_gitignore(abs_path, fs).await {
        Ok(ignore) => Some(ignore),
        Err(error) => {
            log::error!("error loading .gitignore file {path:?} - {error:?}");
            None
        }
    }
}

/// A repository's git directories, read from disk and watched before the state lock is taken to insert it.
struct DiscoveredRepository {
    work_directory: WorkDirectory,
    dot_git_abs_path: Arc<Path>,
    repository_dir_abs_path: Arc<Path>,
    common_dir_abs_path: Arc<Path>,
}

/// The work directory of the repository whose `.git` is at `dot_git_path`, unless it is one we don't track.
fn work_directory_for_dot_git(dot_git_path: &RelPath) -> Option<Arc<RelPath>> {
    let Some(parent_dir) = dot_git_path.parent() else {
        // `dot_git_path.parent().is_none()` means `.git` directory is the opened worktree itself,
        // no files inside that directory are tracked by git, so no need to build the repo around it
        log::debug!(
            "not building git repository for the worktree itself, `.git` path in the worktree: {dot_git_path:?}"
        );
        return None;
    };
    // Guard against repositories inside the repository metadata
    if parent_dir.components().any(|component| component == DOT_GIT) {
        log::debug!(
            "not building git repository for nested `.git` directory, `.git` path in the worktree: {dot_git_path:?}"
        );
        return None;
    }
    Some(parent_dir.into())
}

async fn discover_repository(
    work_directory: WorkDirectory,
    dot_git_abs_path: Arc<Path>,
    fs: &Fs,
    watcher: &dyn Watcher,
) -> DiscoveredRepository {
    let (repository_dir_abs_path, common_dir_abs_path) = discover_git_paths(&dot_git_abs_path, fs).await;
    if let Err(error) = watcher
        .add(&common_dir_abs_path)
        .map_err(|error| exception!("failed to add common directory to watcher", source = error))
    {
        log::error!("{error:#}");
    }
    if let Err(error) = watcher
        .add(&repository_dir_abs_path)
        .map_err(|error| exception!("failed to add repository directory to watcher", source = error))
    {
        log::error!("{error:#}");
    }

    watch_git_dir_subdirectories(&common_dir_abs_path, fs, watcher).await;
    if repository_dir_abs_path != common_dir_abs_path {
        watch_git_dir_subdirectories(&repository_dir_abs_path, fs, watcher).await;
    }

    DiscoveredRepository { work_directory, dot_git_abs_path, repository_dir_abs_path, common_dir_abs_path }
}

/// Non-recursive watchers (Linux, FreeBSD) miss loose ref updates, so watch each `refs` dir and
/// `reftable`; recursive platforms dedupe these against the existing registration.
async fn watch_git_dir_subdirectories(git_dir_abs_path: &Path, fs: &Fs, watcher: &dyn Watcher) {
    let reftable_dir_abs_path = git_dir_abs_path.join(REFTABLE_DIR);
    if fs.is_dir(&reftable_dir_abs_path).await
        && let Err(error) = watcher
            .add(&reftable_dir_abs_path)
            .map_err(|error| exception!("failed to add reftable directory to watcher", source = error))
    {
        log::error!("{error:#}");
    }

    watch_dir_tree(git_dir_abs_path.join(REFS_DIR), fs, watcher).await;
}

/// Watches each dir before enumerating it, so a concurrently created child is either listed or reported.
async fn watch_dir_tree(root_abs_path: PathBuf, fs: &Fs, watcher: &dyn Watcher) {
    let mut dirs_to_watch = vec![root_abs_path];
    while let Some(dir_abs_path) = dirs_to_watch.pop() {
        if !fs.is_dir(&dir_abs_path).await {
            continue;
        }
        if let Err(error) = watcher
            .add(&dir_abs_path)
            .map_err(|error| exception!(format!("failed to watch directory {dir_abs_path:?}"), source = error))
        {
            log::error!("{error:#}");
        }
        let mut children = match fs.read_dir(&dir_abs_path).await {
            Ok(children) => children,
            Err(error) => {
                log::error!("{error:#}");
                continue;
            }
        };
        while let Some(child_abs_path) = children.next().await {
            let child_abs_path = match child_abs_path {
                Ok(child_abs_path) => child_abs_path,
                Err(error) => {
                    log::error!("{error:#}");
                    continue;
                }
            };
            if fs.is_dir(&child_abs_path).await {
                dirs_to_watch.push(child_abs_path);
            }
        }
    }
}

async fn is_dot_git(path: &Path, fs: &Fs) -> bool {
    if let Some(file_name) = path.file_name()
        && file_name == DOT_GIT
    {
        return true;
    }

    // Bare repo: `HEAD` and `config` must be files, since source dirs may have such names (`head` on
    // case-insensitive FS); `HEAD` may be a dangling symlink to a packed ref, which still counts.
    fs.is_file(&path.join("config")).await && is_file_or_symlink(&path.join("HEAD"), fs).await
}

/// Whether the path is a file or a symlink, without resolving the link.
async fn is_file_or_symlink(path: &Path, fs: &Fs) -> bool {
    fs.is_file(path).await || fs.read_link(path).await.is_ok()
}

async fn build_gitignore(abs_path: &Path, fs: &Fs) -> Result<Gitignore, Exception> {
    let parent = abs_path.parent().unwrap_or_else(|| Path::new("/"));
    build_gitignore_with_root(abs_path, parent, fs).await
}

async fn build_gitignore_with_root(abs_path: &Path, root: &Path, fs: &Fs) -> Result<Gitignore, Exception> {
    let contents = fs.load_regular_file(abs_path).await.map_err(|error| {
        exception!(format!("failed to load gitignore file at {}", abs_path.display()), source = error)
    })?;
    Gitignore::new(root, &contents).map_err(|error| {
        exception!(format!("failed to parse gitignore file at {}", abs_path.display()), source = error)
    })
}

impl Deref for Worktree {
    type Target = LocalSnapshot;

    fn deref(&self) -> &Self::Target {
        &self.snapshot
    }
}

impl fmt::Debug for Worktree {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.snapshot.fmt(f)
    }
}

impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct EntriesById<'a>(&'a SumTree<PathEntry>);
        struct EntriesByPath<'a>(&'a SumTree<Entry>);

        impl fmt::Debug for EntriesByPath<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_map().entries(self.0.iter().map(|entry| (&entry.path, entry.id))).finish()
            }
        }

        impl fmt::Debug for EntriesById<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_list().entries(self.0.iter()).finish()
            }
        }

        f.debug_struct("Snapshot")
            .field("id", &self.id)
            .field("root_name", &self.root_name)
            .field("entries_by_path", &EntriesByPath(&self.entries_by_path))
            .field("entries_by_id", &EntriesById(&self.entries_by_id))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub worktree: Entity<Worktree>,
    pub path: Arc<RelPath>,
    pub disk_state: DiskState,
    pub entry_id: Option<ProjectEntryId>,
}

impl language::File for File {
    fn as_local(&self) -> Option<&dyn language::LocalFile> {
        Some(self)
    }

    fn disk_state(&self) -> DiskState {
        self.disk_state
    }

    fn path(&self) -> &Arc<RelPath> {
        &self.path
    }

    fn full_path(&self, cx: &App) -> PathBuf {
        self.worktree.read(cx).full_path(&self.path)
    }

    fn file_system_abs_path(&self, cx: &App) -> Option<PathBuf> {
        Some(self.worktree.read(cx).absolutize(&self.path))
    }

    /// Returns the last component of this handle's absolute path. If this handle refers to the root
    /// of its worktree, then this method will return the name of the worktree itself.
    fn file_name<'a>(&'a self, cx: &'a App) -> &'a str {
        self.path.file_name().unwrap_or_else(|| self.worktree.read(cx).root_name_str())
    }

    fn worktree_id(&self, cx: &App) -> WorktreeId {
        self.worktree.read(cx).id()
    }

    fn is_in_visible_worktree(&self, cx: &App) -> bool {
        self.worktree.read(cx).is_visible()
    }
}

impl language::LocalFile for File {
    fn abs_path(&self, cx: &App) -> PathBuf {
        self.worktree.read(cx).absolutize(&self.path)
    }

    fn load_bytes(&self, cx: &App) -> Task<Result<Vec<u8>, Exception>> {
        let worktree = self.worktree.read(cx);
        let abs_path = worktree.absolutize(&self.path);
        let fs = Arc::clone(&worktree.fs);
        cx.background_spawn(async move { fs.load_bytes(&abs_path).await })
    }
}

impl File {
    fn for_entry(entry: &Entry, worktree: Entity<Worktree>) -> Arc<Self> {
        Arc::new(Self {
            worktree,
            path: Arc::clone(&entry.path),
            disk_state: if let Some(mtime) = entry.mtime {
                DiskState::Present { mtime, size: entry.size }
            } else {
                DiskState::New
            },
            entry_id: Some(entry.id),
        })
    }

    pub fn from_dyn(file: Option<&Arc<dyn language::File>>) -> Option<&Self> {
        let f = file?;
        let f: &dyn language::File = f.borrow();
        let f: &dyn Any = f;
        f.downcast_ref()
    }

    pub fn worktree_id(&self, cx: &App) -> WorktreeId {
        self.worktree.read(cx).id()
    }

    pub const fn project_entry_id(&self) -> Option<ProjectEntryId> {
        match self.disk_state {
            DiskState::Deleted => None,
            DiskState::New | DiskState::Present { .. } | DiskState::Historic { .. } => self.entry_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: ProjectEntryId,
    pub kind: EntryKind,
    pub path: Arc<RelPath>,
    pub inode: u64,
    pub mtime: Option<MTime>,

    pub canonical_path: Option<Arc<Path>>,
    /// Ignored entries are scanned only once expanded, and excluded from searches.
    pub is_ignored: bool,

    /// Hidden entries are scanned only once expanded.
    pub is_hidden: bool,

    /// Included in searches even if gitignored; overridden by file_scan_exclusions.
    pub is_always_included: bool,

    /// Reachable only via a symlink out of the worktree; scanned only once the symlinked dir is expanded.
    pub is_external: bool,

    /// The entry's size on disk, in bytes.
    pub size: u64,
    pub char_bag: CharBag,
    pub is_fifo: bool,
    pub is_writable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    UnloadedDir,
    PendingDir,
    Dir,
    File,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathChange {
    /// A filesystem entry was was created.
    Added,
    /// A filesystem entry was removed.
    Removed,
    /// A filesystem entry was updated.
    Updated,
    /// Unknown whether it existed before, since the path wasn't loaded before the event.
    AddedOrUpdated,
    /// A filesystem entry was found during the initial scan of the worktree.
    Loaded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatedGitRepository {
    /// Not unique for repos above the worktree root (it's the root's id); lets GitStore detect a
    /// renamed working directory.
    work_directory_id: ProjectEntryId,
    pub old_work_directory_abs_path: Option<Arc<Path>>,
    pub new_work_directory_abs_path: Option<Arc<Path>>,
    /// For a normal git repository checkout, the absolute path to the .git directory.
    /// For a worktree, the absolute path to the worktree's subdirectory inside the .git directory.
    pub dot_git_abs_path: Option<Arc<Path>>,
    pub repository_dir_abs_path: Option<Arc<Path>>,
    pub common_dir_abs_path: Option<Arc<Path>>,
}

pub type UpdatedEntriesSet = Arc<[(Arc<RelPath>, ProjectEntryId, PathChange)]>;
pub type UpdatedGitRepositoriesSet = Arc<[UpdatedGitRepository]>;

#[derive(Clone, Debug)]
pub struct PathProgress<'a> {
    max_path: &'a RelPath,
}

#[derive(Clone, Debug)]
pub struct PathSummary<S> {
    pub max_path: Arc<RelPath>,
    pub item_summary: S,
}

impl<S: Summary> Summary for PathSummary<S> {
    type Context<'a> = S::Context<'a>;

    fn zero(cx: Self::Context<'_>) -> Self {
        Self { max_path: RelPath::empty_arc(), item_summary: S::zero(cx) }
    }

    fn add_summary(&mut self, rhs: &Self, cx: Self::Context<'_>) {
        self.max_path = Arc::clone(&rhs.max_path);
        self.item_summary.add_summary(&rhs.item_summary, cx);
    }
}

impl<'a, S: Summary> sum_tree::Dimension<'a, PathSummary<S>> for PathProgress<'a> {
    fn zero(_: <PathSummary<S> as Summary>::Context<'_>) -> Self {
        Self { max_path: RelPath::empty() }
    }

    fn add_summary(&mut self, summary: &'a PathSummary<S>, _: <PathSummary<S> as Summary>::Context<'_>) {
        self.max_path = summary.max_path.as_ref();
    }
}

impl<'a> sum_tree::Dimension<'a, PathSummary<GitSummary>> for GitSummary {
    fn zero(_cx: ()) -> Self {
        GitSummary::default()
    }

    fn add_summary(&mut self, summary: &'a PathSummary<GitSummary>, (): ()) {
        *self += summary.item_summary;
    }
}

impl<'a> SeekTarget<'a, PathSummary<GitSummary>, Dimensions<TraversalProgress<'a>, GitSummary>> for PathTarget<'_> {
    fn cmp(&self, cursor_location: &Dimensions<TraversalProgress<'a>, GitSummary>, (): ()) -> Ordering {
        self.cmp_path(cursor_location.0.max_path)
    }
}

impl<'a, S: Summary> sum_tree::Dimension<'a, PathSummary<S>> for PathKey {
    fn zero(_: S::Context<'_>) -> Self {
        PathKey::default()
    }

    fn add_summary(&mut self, summary: &'a PathSummary<S>, _: S::Context<'_>) {
        self.0 = Arc::clone(&summary.max_path);
    }
}

impl<'a, S: Summary> sum_tree::Dimension<'a, PathSummary<S>> for TraversalProgress<'a> {
    fn zero(_cx: S::Context<'_>) -> Self {
        TraversalProgress::default()
    }

    fn add_summary(&mut self, summary: &'a PathSummary<S>, _: S::Context<'_>) {
        self.max_path = summary.max_path.as_ref();
    }
}

impl Entry {
    fn new(
        path: Arc<RelPath>,
        metadata: &fs::Metadata,
        id: ProjectEntryId,
        root_char_bag: CharBag,
        canonical_path: Option<Arc<Path>>,
    ) -> Self {
        let char_bag = char_bag_for_path(root_char_bag, &path);
        Self {
            id,
            kind: if metadata.is_dir { EntryKind::PendingDir } else { EntryKind::File },
            path,
            inode: metadata.inode,
            mtime: Some(metadata.mtime),
            size: metadata.len,
            canonical_path,
            is_ignored: false,
            is_hidden: false,
            is_always_included: false,
            is_external: false,
            char_bag,
            is_fifo: metadata.is_fifo,
            is_writable: metadata.is_writable,
        }
    }

    pub const fn is_dir(&self) -> bool {
        self.kind.is_dir()
    }

    pub const fn is_file(&self) -> bool {
        self.kind.is_file()
    }
}

impl EntryKind {
    pub const fn is_dir(&self) -> bool {
        matches!(self, EntryKind::Dir | EntryKind::PendingDir | EntryKind::UnloadedDir)
    }

    pub const fn is_unloaded(&self) -> bool {
        matches!(self, EntryKind::UnloadedDir)
    }

    pub const fn is_file(&self) -> bool {
        matches!(self, EntryKind::File)
    }
}

impl sum_tree::Item for Entry {
    type Summary = EntrySummary;

    fn summary(&self, _cx: ()) -> Self::Summary {
        let non_ignored_count = if self.is_ignored && !self.is_always_included { 0 } else { 1 };

        let (file_count, non_ignored_file_count) = if self.is_file() { (1, non_ignored_count) } else { (0, 0) };

        EntrySummary {
            max_path: Arc::clone(&self.path),
            count: 1,
            non_ignored_count,
            file_count,
            non_ignored_file_count,
            deferred_scan_dir_count: usize::from(
                self.kind == EntryKind::UnloadedDir && !self.is_ignored && !self.is_external && !self.path.is_empty(),
            ),
        }
    }
}

impl KeyedItem for Entry {
    type Key = PathKey;

    fn key(&self) -> Self::Key {
        PathKey(Arc::clone(&self.path))
    }
}

#[derive(Clone, Debug)]
pub struct EntrySummary {
    max_path: Arc<RelPath>,
    count: usize,
    non_ignored_count: usize,
    file_count: usize,
    non_ignored_file_count: usize,
    deferred_scan_dir_count: usize,
}

impl Default for EntrySummary {
    fn default() -> Self {
        Self {
            max_path: Arc::from(RelPath::empty()),
            count: 0,
            non_ignored_count: 0,
            file_count: 0,
            non_ignored_file_count: 0,
            deferred_scan_dir_count: 0,
        }
    }
}

impl sum_tree::ContextLessSummary for EntrySummary {
    fn zero() -> Self {
        EntrySummary::default()
    }

    fn add_summary(&mut self, rhs: &Self) {
        self.max_path = Arc::clone(&rhs.max_path);
        self.count += rhs.count;
        self.non_ignored_count += rhs.non_ignored_count;
        self.file_count += rhs.file_count;
        self.non_ignored_file_count += rhs.non_ignored_file_count;
        self.deferred_scan_dir_count += rhs.deferred_scan_dir_count;
    }
}

#[derive(Clone, Debug)]
struct PathEntry {
    id: ProjectEntryId,
    path: Arc<RelPath>,
    scan_id: usize,
}

impl sum_tree::Item for PathEntry {
    type Summary = PathEntrySummary;

    fn summary(&self, _cx: ()) -> Self::Summary {
        PathEntrySummary { max_id: self.id }
    }
}

impl KeyedItem for PathEntry {
    type Key = ProjectEntryId;

    fn key(&self) -> Self::Key {
        self.id
    }
}

#[derive(Clone, Debug, Default)]
struct PathEntrySummary {
    max_id: ProjectEntryId,
}

impl sum_tree::ContextLessSummary for PathEntrySummary {
    fn zero() -> Self {
        PathEntrySummary::default()
    }

    fn add_summary(&mut self, summary: &Self) {
        self.max_id = summary.max_id;
    }
}

impl<'a> sum_tree::Dimension<'a, PathEntrySummary> for ProjectEntryId {
    fn zero(_cx: ()) -> Self {
        ProjectEntryId::default()
    }

    fn add_summary(&mut self, summary: &'a PathEntrySummary, (): ()) {
        *self = summary.max_id;
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PathKey(pub Arc<RelPath>);

impl Default for PathKey {
    fn default() -> Self {
        Self(RelPath::empty_arc())
    }
}

impl<'a> sum_tree::Dimension<'a, EntrySummary> for PathKey {
    fn zero(_cx: ()) -> Self {
        PathKey::default()
    }

    fn add_summary(&mut self, summary: &'a EntrySummary, (): ()) {
        self.0 = Arc::clone(&summary.max_path);
    }
}

struct BackgroundScanner {
    state: Mutex<BackgroundScannerState>,
    fs: Arc<Fs>,
    fs_case_sensitive: bool,
    status_updates_tx: UnboundedSender<ScanState>,
    executor: BackgroundExecutor,
    scan_requests_rx: async_channel::Receiver<ScanRequest>,
    /// A full rescan requested while a scan was running, kept for the main loop.
    deferred_rescan: Mutex<Option<ScanRequest>>,
    path_prefixes_to_scan_rx: async_channel::Receiver<PathPrefixScanRequest>,
    next_entry_id: Arc<AtomicUsize>,
    phase: BackgroundScannerPhase,
    watcher: Arc<dyn Watcher>,
    settings: WorktreeSettings,
    track_git_repositories: bool,
    /// Whether this is a single-file worktree (root is a file, not a directory).
    /// Used to determine if we should give up after repeated canonicalization failures.
    is_single_file: bool,
}

#[derive(Copy, Clone, PartialEq)]
enum BackgroundScannerPhase {
    InitialScan,
    EventsReceivedDuringInitialScan,
    Events,
}

impl BackgroundScanner {
    async fn run(&mut self, mut fs_events_rx: Pin<Box<dyn Send + Stream<Item = Vec<PathEvent>>>>) {
        let root_abs_path;
        let scanning_enabled;
        {
            let state = self.state.lock();
            root_abs_path = Arc::clone(&state.snapshot.abs_path);
            scanning_enabled = state.scanning_enabled;
        }

        // Without a repository in the root, look for one and for gitignores in ancestor dirs.
        let repo = if scanning_enabled && self.track_git_repositories {
            let (ignores, exclude, repo) = discover_ancestor_git_repo(Arc::clone(&self.fs), &root_abs_path).await;
            let mut state = self.state.lock();
            state.snapshot.ignores_by_parent_abs_path.extend(ignores);
            if let Some(exclude) = exclude {
                let work_directory_abs_path: Arc<Path> = repo.as_ref().map_or_else(
                    || root_abs_path.as_path().into(),
                    |(_, work_directory)| state.snapshot.work_directory_abs_path(work_directory).into(),
                );
                state.snapshot.repo_exclude_by_work_dir_abs_path.insert(work_directory_abs_path, (exclude, false));
            }

            repo
        } else {
            None
        };

        let containing_git_repository = if let Some((ancestor_dot_git, work_directory)) = repo
            && scanning_enabled
            && self.track_git_repositories
        {
            let repository = discover_repository(
                work_directory,
                ancestor_dot_git.clone().into(),
                self.fs.as_ref(),
                self.watcher.as_ref(),
            )
            .await;
            let result = self.state.lock().insert_git_repository(repository);
            match result {
                Ok(()) => Some(ancestor_dot_git),
                Err(error) => {
                    log::error!("{error:#}");
                    None
                }
            }
        } else {
            None
        };

        log::trace!("containing git repository: {containing_git_repository:?}");

        let global_gitignore_path = app_paths::global_gitignore_path();
        let mut global_gitignore_events = if scanning_enabled && self.track_git_repositories {
            let is_file = self.fs.is_file(global_gitignore_path).await;
            let global_gitignore = if is_file {
                build_gitignore(global_gitignore_path, self.fs.as_ref()).await.ok().map(Arc::new)
            } else {
                None
            };
            self.state.lock().snapshot.global_gitignore = global_gitignore;
            if is_file {
                self.fs.watch(global_gitignore_path, FS_WATCH_LATENCY).await.0
            } else {
                Box::pin(stream::pending())
            }
        } else {
            self.state.lock().snapshot.global_gitignore = None;
            Box::pin(stream::pending())
        };

        let (scan_job_tx, scan_job_rx) = async_channel::unbounded();
        let root_entry = {
            let mut state = self.state.lock();
            state.snapshot.scan_id += 1;
            state.snapshot.root_entry().cloned()
        };
        if let Some(mut root_entry) = root_entry {
            let ignore_stack = self.ignore_stack_for_abs_path(root_abs_path.as_path(), true).await;
            let mut state = self.state.lock();
            if ignore_stack.is_abs_path_ignored(root_abs_path.as_path(), true) {
                root_entry.is_ignored = true;
                let mut root_entry = root_entry.clone();
                state.reuse_entry_id(&mut root_entry);
                state.snapshot.insert_entry(root_entry, None);
            }
            if root_entry.is_dir() && state.scanning_enabled {
                state.enqueue_scan_dir(root_abs_path.as_path().into(), &root_entry, ignore_stack, &scan_job_tx);
            }
        }

        // Perform an initial scan of the directory.
        drop(scan_job_tx);
        self.scan_dirs(true, scan_job_rx).await;
        {
            let mut state = self.state.lock();
            state.snapshot.completed_scan_id = state.snapshot.scan_id;
            if state.scanning_enabled {
                let deferred_scan_dir_count = state.snapshot.deferred_scan_dir_count();
                if deferred_scan_dir_count > 0
                    && let Some(file_scan_depth) = self.settings.file_scan_depth
                {
                    log::info!(
                        "deferred indexing of {deferred_scan_dir_count} directories in {:?} that are outside of git repositories and deeper than file_scan_depth={file_scan_depth}",
                        root_abs_path.as_path(),
                    );
                }
            }
        }

        self.send_status_update(false, SmallVec::new(), &[]);

        // Events during the initial scan get less precise updates, as there was no previous state.
        self.phase = BackgroundScannerPhase::EventsReceivedDuringInitialScan;
        if let Poll::Ready(Some(mut paths)) = futures::poll!(fs_events_rx.next()) {
            while let Poll::Ready(Some(more_paths)) = futures::poll!(fs_events_rx.next()) {
                paths.extend(more_paths);
            }
            self.process_events(paths.into_iter().filter(|event| event.kind.is_some()).collect()).await;
        }
        if let Some(abs_path) = containing_git_repository {
            self.process_events(vec![PathEvent { path: abs_path, kind: Some(PathEventKind::Changed) }]).await;
        }

        // Continue processing events until the worktree is dropped.
        self.phase = BackgroundScannerPhase::Events;

        let root_path_check_timer = self.executor.timer(ROOT_PATH_CHECK_INTERVAL).fuse();
        futures::pin_mut!(root_path_check_timer);
        let mut root_path_missing = false;

        loop {
            select_biased! {
                // Process any path refresh requests from the worktree. Prioritize
                // these before handling changes reported by the filesystem.
                request = self.next_scan_request().fuse() => {
                    let Ok(request) = request else { break };
                    if request.rescan {
                        self.rescan_all().await;
                    }
                    if !self.process_scan_request(request, false).await {
                        return;
                    }
                }

                path_prefix_request = self.path_prefixes_to_scan_rx.recv().fuse() => {
                    let Ok(request) = path_prefix_request else { break };

                    if self.state.lock().path_prefixes_to_scan.contains(&request.path) {
                        self.send_status_update(false, request.done, &[]);
                        continue;
                    }

                    log::trace!("adding path prefix {:?}", request.path);

                    let did_scan = self.forcibly_load_paths(slice::from_ref(&request.path)).await;
                    if did_scan {
                        let abs_path =
                        {
                            let mut state = self.state.lock();
                            state.path_prefixes_to_scan.insert(Arc::clone(&request.path));
                            state.snapshot.absolutize(&request.path)
                        };

                        let abs_path = match self.fs.canonicalize(&abs_path).await {
                            Ok(abs_path) => Some(abs_path),
                            Err(error) => {
                                log::error!("{error:#}");
                                None
                            }
                        };
                        if let Some(abs_path) = abs_path {
                            self.process_events(vec![PathEvent {
                                path: abs_path,
                                kind: Some(PathEventKind::Changed),
                            }])
                            .await;
                        }
                    }
                    self.send_status_update(false, request.done, &[]);
                }

                paths = fs_events_rx.next().fuse() => {
                    let Some(mut paths) = paths else { break };
                    while let Poll::Ready(Some(more_paths)) = futures::poll!(fs_events_rx.next()) {
                        paths.extend(more_paths);
                    }
                    self.process_events(paths.into_iter().filter(|event| event.kind.is_some()).collect()).await;
                }

                _ = global_gitignore_events.next().fuse() => {
                    self.update_global_gitignore(global_gitignore_path).await;
                }

                () = root_path_check_timer => {
                    let root_path = Arc::clone(&self.state.lock().snapshot.abs_path);
                    match self.fs.canonicalize(root_path.as_path()).await {
                        Ok(_) => root_path_missing = false,
                        Err(error) => {
                            if !root_path_missing {
                                root_path_missing = true;
                                self.report_root_moved_or_deleted(&root_path, &error);
                            }
                        }
                    }
                    root_path_check_timer.set(self.executor.timer(ROOT_PATH_CHECK_INTERVAL).fuse());
                }
            }
        }
    }

    /// Handles a rescan of the root (and of each repository's git directories,
    /// which may live outside it) as if the watcher had lost sync.
    async fn rescan_all(&self) {
        let (root, git_dirs) = {
            let state = self.state.lock();
            let git_dirs = state.snapshot.git_repositories.values().map(|repo| repo.dot_git_abs_path.to_path_buf());
            (Arc::clone(&state.snapshot.abs_path), git_dirs.collect::<Vec<_>>())
        };
        let root = self.fs.canonicalize(root.as_path()).await.unwrap_or_else(|_| root.as_path().to_path_buf());
        let events = iter::once(root)
            .chain(git_dirs)
            .map(|path| PathEvent { path, kind: Some(PathEventKind::Rescan) })
            .collect::<Vec<_>>();
        log::info!("rescanning worktree on request: {events:?}");
        self.process_events(events).await;
    }

    async fn process_scan_request(&self, mut request: ScanRequest, scanning: bool) -> bool {
        log::debug!("rescanning paths {:?}", request.relative_paths);

        {
            let state = self.state.lock();
            let mut missing_ancestors = Vec::new();
            for path in &request.relative_paths {
                let mut candidates = Vec::new();
                let mut covered_by_existing_ancestor = false;
                for ancestor in path.ancestors().skip(1) {
                    if let Some(entry) = state.snapshot.entry_for_path(ancestor) {
                        covered_by_existing_ancestor =
                            entry.kind == EntryKind::UnloadedDir || entry.kind == EntryKind::File;
                        break;
                    }
                    candidates.push(ancestor.into_arc());
                }
                if !covered_by_existing_ancestor {
                    missing_ancestors.extend(candidates);
                }
            }
            request.relative_paths.extend(missing_ancestors);
        }
        request.relative_paths.sort_unstable();
        request.relative_paths.dedup();
        self.forcibly_load_paths(&request.relative_paths).await;

        let root_path = Arc::clone(&self.state.lock().snapshot.abs_path);
        let root_canonical_path = self.fs.canonicalize(root_path.as_path()).await;
        let root_canonical_path = match &root_canonical_path {
            Ok(path) => SanitizedPath::new(path),
            Err(err) => {
                log::error!("failed to canonicalize root path {root_path:?}: {err:#}");
                return true;
            }
        };
        let abs_paths = request
            .relative_paths
            .iter()
            .map(|path| {
                if path.file_name().is_some() {
                    root_canonical_path.as_path().join(path.as_std_path())
                } else {
                    root_canonical_path.as_path().to_path_buf()
                }
            })
            .collect::<Vec<_>>();

        {
            let mut state = self.state.lock();
            let is_idle = state.snapshot.completed_scan_id == state.snapshot.scan_id;
            state.snapshot.scan_id += 1;
            if is_idle {
                state.snapshot.completed_scan_id = state.snapshot.scan_id;
            }
        }

        self.reload_entries_for_paths(&root_path, root_canonical_path, &request.relative_paths, abs_paths, None).await;

        self.send_status_update(scanning, request.done, &[])
    }

    fn normalized_events_for_worktree(
        state: &BackgroundScannerState,
        root_canonical_path: &SanitizedPath,
        mut events: Vec<PathEvent>,
    ) -> Vec<PathEvent> {
        if state.symlink_paths_by_target.is_empty() {
            return events;
        }
        let mut mapped_events = Vec::new();

        events.retain(|event| {
            let abs_path = SanitizedPath::new(&event.path);

            #[allow(clippy::type_complexity)]
            let mut best_match: Option<(&Arc<Path>, &SmallVec<[Arc<RelPath>; 1]>)> = None;
            let mut best_depth = 0;
            for (target_root, symlink_paths) in &state.symlink_paths_by_target {
                if abs_path.as_path().starts_with(target_root.as_ref()) {
                    let depth = target_root.as_ref().components().count();
                    if depth > best_depth {
                        best_depth = depth;
                        best_match = Some((target_root, symlink_paths));
                    }
                }
            }

            let Some((target_root, symlink_paths)) = best_match else {
                return true;
            };

            let Ok(suffix) = abs_path.as_path().strip_prefix(target_root.as_ref()) else {
                return true;
            };

            // If the symlink's real target is outside this worktree, the original path
            // isn't visible to the worktree. Keep only the remapped symlink events.
            let keep_original = target_root.starts_with(root_canonical_path.as_path());

            for symlink_path in symlink_paths {
                let mapped_path = if suffix.as_os_str().is_empty() {
                    root_canonical_path.as_path().join(symlink_path.as_std_path())
                } else {
                    root_canonical_path.as_path().join(symlink_path.as_std_path()).join(suffix)
                };
                if mapped_path != event.path {
                    mapped_events.push(PathEvent { path: mapped_path, kind: event.kind });
                }
            }
            keep_original
        });
        events.extend(mapped_events);
        events
    }

    /// Uses the open root handle to find where it moved (or, for single files, reports the deletion).
    fn report_root_moved_or_deleted(&self, root_path: &Arc<SanitizedPath>, canonicalize_error: &Exception) {
        let root_file_handle = self.state.lock().snapshot.root_file_handle.clone();
        let new_path = root_file_handle
            .and_then(|handle| match fs::file_current_path(&handle) {
                Ok(new_path) => Some(new_path),
                Err(e) => {
                    log::error!("Failed to refresh worktree root path: {e:#}");
                    None
                }
            })
            .map(|path| SanitizedPath::new_arc(&path))
            .filter(|new_path| new_path != root_path);

        if let Some(new_path) = new_path {
            log::info!("root renamed from {:?} to {:?}", root_path.as_path(), new_path.as_path());
            self.status_updates_tx.unbounded_send(ScanState::RootUpdated { new_path }).ok();
        } else {
            log::error!("root path could not be canonicalized: {canonicalize_error:#}");

            // For single-file worktrees, if we can't canonicalize and the file handle
            // fallback also failed, the file is gone - close the worktree
            if self.is_single_file {
                log::info!("single-file worktree root {:?} no longer exists, marking as deleted", root_path.as_path());
                self.status_updates_tx.unbounded_send(ScanState::RootDeleted).ok();
            }
        }
    }

    async fn process_events(&self, mut events: Vec<PathEvent>) {
        fn skip_ix(ranges: &mut SmallVec<[Range<usize>; 4]>, ix: usize) {
            if let Some(last_range) = ranges.last_mut()
                && last_range.end == ix
            {
                last_range.end += 1;
            } else {
                ranges.push(ix..ix + 1);
            }
        }

        let root_path = Arc::clone(&self.state.lock().snapshot.abs_path);
        let root_canonical_path = match self.fs.canonicalize(root_path.as_path()).await {
            Ok(path) => path,
            Err(error) => {
                self.report_root_moved_or_deleted(&root_path, &error);
                return;
            }
        };
        let root_canonical_path = SanitizedPath::new(&root_canonical_path);

        {
            let state = self.state.lock();
            events = Self::normalized_events_for_worktree(&state, root_canonical_path, events);
        }

        log::debug!("raw events for process_events: {events:?}");

        // Changes under `.git` tell which repositories to reload; skip ones that don't affect git data we use.
        let skipped_file_names_in_dot_git = [COMMIT_MESSAGE, FETCH_HEAD, ORIG_HEAD, BISECT_LOG, GC_PID];
        let skipped_dirs_in_dot_git =
            [FSMONITOR_DAEMON, LFS_DIR, OBJECTS_DIR, HOOKS_DIR, REBASE_MERGE_DIR, REBASE_APPLY_DIR, SEQUENCER_DIR];

        let mut dot_git_abs_paths = Vec::new();
        let mut work_dirs_needing_exclude_update = Vec::new();

        {
            let git_repositories = self.state.lock().snapshot.git_repositories.clone();

            let mut ranges_to_drop = SmallVec::<[Range<usize>; 4]>::new();
            // Windows reports a bare `.git` change alongside any file event inside it; acting on it after a filtered
            // `index.lock` would loop rescans, so defer it unless nothing else explains it (macOS coalescing).
            let mut bare_dot_git_abs_paths = Vec::new();
            let mut dot_git_dirs_with_ignored_events = Vec::new();

            for (ix, event) in events.iter().enumerate() {
                let abs_path = SanitizedPath::new(&event.path);

                let mut dot_git_paths = None;

                if self.track_git_repositories {
                    for ancestor in abs_path.as_path().ancestors() {
                        if is_dot_git(ancestor, self.fs.as_ref()).await {
                            let path_in_git_dir =
                                abs_path.as_path().strip_prefix(ancestor).expect("stripping off the ancestor");
                            dot_git_paths = Some((ancestor.to_owned(), path_in_git_dir.to_owned()));
                            break;
                        }
                    }
                }

                if let Some((dot_git_abs_path, path_in_git_dir)) = dot_git_paths {
                    let is_ignored = skipped_file_names_in_dot_git.iter().any(|skipped| {
                        path_in_git_dir.file_name().is_some_and(|file_name| file_name == OsStr::new(skipped))
                    }) || (path_in_git_dir.starts_with(LOGS_DIR)
                        && path_in_git_dir != Path::new(LOGS_REF_STASH))
                        || (path_in_git_dir.starts_with(INFO_DIR) && path_in_git_dir != Path::new(REPO_EXCLUDE))
                        || skipped_dirs_in_dot_git.iter().any(|skipped_git_subdir| {
                            path_in_git_dir.starts_with(skipped_git_subdir) && !is_rebase_state_dir(&path_in_git_dir)
                        })
                        || path_in_git_dir.extension().is_some_and(|ext| ext == "lock")
                        || (path_in_git_dir.components().count() == 1
                            && path_in_git_dir.extension().is_some_and(|ext| ext == "new" || ext == "tmp"));
                    let is_dot_git = path_in_git_dir == Path::new("")
                        && matches!(event.kind, Some(PathEventKind::Changed))
                        && self.fs.is_dir(&dot_git_abs_path).await;
                    if is_ignored {
                        log::debug!(
                            "ignoring event {abs_path:?} as it's in the .git directory among skipped files or directories"
                        );
                        if !dot_git_dirs_with_ignored_events.contains(&dot_git_abs_path) {
                            dot_git_dirs_with_ignored_events.push(dot_git_abs_path);
                        }
                        skip_ix(&mut ranges_to_drop, ix);
                        continue;
                    }

                    if is_dot_git {
                        log::debug!("ignoring event {abs_path:?} for .git directory itself (kind: {:?})", event.kind);
                        if !bare_dot_git_abs_paths.contains(&dot_git_abs_path) {
                            bare_dot_git_abs_paths.push(dot_git_abs_path);
                        }
                        skip_ix(&mut ranges_to_drop, ix);
                        continue;
                    }

                    if !dot_git_abs_paths.contains(&dot_git_abs_path) {
                        log::debug!("detected update within git repo at {dot_git_abs_path:?}: {abs_path:?}");
                        dot_git_abs_paths.push(dot_git_abs_path);
                    }

                    // Non-recursive watchers need watches on new `refs` dirs (new remote, slashed branch); walk the
                    // subtree since nested dirs may predate this watch.
                    if matches!(event.kind, Some(PathEventKind::Created))
                        && path_in_git_dir.components().any(|component| component.as_os_str() == OsStr::new(REFS_DIR))
                    {
                        watch_dir_tree(abs_path.as_path().to_path_buf(), self.fs.as_ref(), self.watcher.as_ref()).await;
                    }
                }

                // A rescan means dropped events, possibly inside `.git`, so reload every repository whose git dir is
                // under it.
                if self.track_git_repositories && matches!(event.kind, Some(PathEventKind::Rescan)) {
                    for repository in git_repositories.values() {
                        let affected_by_rescan = [
                            &repository.dot_git_abs_path,
                            &repository.common_dir_abs_path,
                            &repository.repository_dir_abs_path,
                        ]
                        .iter()
                        .any(|git_dir_abs_path| git_dir_abs_path.starts_with(abs_path.as_path()));
                        let dot_git_abs_path = repository.dot_git_abs_path.to_path_buf();
                        if affected_by_rescan && !dot_git_abs_paths.contains(&dot_git_abs_path) {
                            log::debug!("reloading git repo at {dot_git_abs_path:?} due to rescan of {abs_path:?}");
                            dot_git_abs_paths.push(dot_git_abs_path);
                        }
                    }
                }

                if self.track_git_repositories
                    && abs_path.as_path().ends_with(Path::new(DOT_GIT).join(REPO_EXCLUDE))
                    && let Some(repository) = git_repositories
                        .values()
                        .find(|repo| repo.common_dir_abs_path.join(REPO_EXCLUDE) == abs_path.as_path())
                {
                    work_dirs_needing_exclude_update.push(Arc::clone(&repository.work_directory_abs_path));
                }
            }

            for dot_git_abs_path in bare_dot_git_abs_paths {
                if dot_git_dirs_with_ignored_events.contains(&dot_git_abs_path) {
                    log::debug!(
                        "not reloading git repo at {dot_git_abs_path:?}: the bare .git event is explained by filtered events in the same batch"
                    );
                } else if !dot_git_abs_paths.contains(&dot_git_abs_path) {
                    log::debug!("detected update within git repo at {dot_git_abs_path:?}: bare .git directory event");
                    dot_git_abs_paths.push(dot_git_abs_path);
                }
            }

            for range_to_drop in ranges_to_drop.into_iter().rev() {
                events.drain(range_to_drop);
            }
        }

        events.sort_unstable_by(|left, right| left.path.cmp(&right.path));
        events.dedup_by(|left, right| {
            if left.path == right.path || left.path.starts_with(&right.path) {
                if matches!(left.kind, Some(PathEventKind::Rescan)) {
                    right.kind = left.kind;
                }
                true
            } else {
                false
            }
        });

        let mut relative_paths = Vec::with_capacity(events.len());

        {
            let snapshot = &self.state.lock().snapshot;

            let mut ranges_to_drop = SmallVec::<[Range<usize>; 4]>::new();

            for (ix, event) in events.iter().enumerate() {
                let abs_path = SanitizedPath::new(&event.path);
                // TODO: case-sensitive strip drops events with differing case on case-insensitive volumes; fold once
                // `Fs` exposes per-volume case sensitivity.
                let relative_path = if let Ok(path) = abs_path.strip_prefix(root_canonical_path)
                    && let Ok(path) = RelPath::new(path)
                {
                    path
                } else if let Ok(path) = abs_path.strip_prefix(&root_path)
                    && let Ok(path) = RelPath::new(path)
                {
                    path
                } else if let Some(path) = snapshot.relative_path_for_external_abs_path(abs_path.as_path()) {
                    Cow::Owned(path)
                } else {
                    skip_ix(&mut ranges_to_drop, ix);
                    continue;
                };

                if self.track_git_repositories && abs_path.file_name() == Some(OsStr::new(GITIGNORE)) {
                    for (_, repo) in
                        snapshot.git_repositories.iter().filter(|(_, repo)| repo.directory_contains(&relative_path))
                    {
                        if !dot_git_abs_paths
                            .iter()
                            .any(|dot_git_abs_path| dot_git_abs_path == repo.common_dir_abs_path.as_ref())
                        {
                            dot_git_abs_paths.push(repo.common_dir_abs_path.to_path_buf());
                        }
                    }
                }

                let parent_dir_is_loaded = relative_path.parent().is_none_or(|parent| {
                    snapshot.entry_for_path(parent).is_some_and(|entry| entry.kind == EntryKind::Dir)
                });
                if !parent_dir_is_loaded {
                    log::debug!("filtering event {relative_path:?} within unloaded directory");
                    skip_ix(&mut ranges_to_drop, ix);
                    continue;
                }

                if self.settings.is_path_excluded(&relative_path) {
                    skip_ix(&mut ranges_to_drop, ix);
                    continue;
                }

                relative_paths.push(EventRoot {
                    path: relative_path.into_arc(),
                    was_rescanned: matches!(event.kind, Some(PathEventKind::Rescan)),
                });
            }

            for range_to_drop in ranges_to_drop.into_iter().rev() {
                events.drain(range_to_drop);
            }
        }

        if relative_paths.is_empty() && dot_git_abs_paths.is_empty() {
            return;
        }

        if !work_dirs_needing_exclude_update.is_empty() {
            let mut state = self.state.lock();
            for work_dir_abs_path in work_dirs_needing_exclude_update {
                if let Some((_, needs_update)) =
                    state.snapshot.repo_exclude_by_work_dir_abs_path.get_mut(&work_dir_abs_path)
                {
                    *needs_update = true;
                }
            }
        }

        self.state.lock().snapshot.scan_id += 1;

        let (scan_job_tx, scan_job_rx) = async_channel::unbounded();
        if !relative_paths.is_empty() {
            log::debug!(
                "will update project paths {:?}",
                relative_paths.iter().map(|event_root| &event_root.path).collect::<Vec<_>>()
            );
        }
        self.reload_entries_for_paths(
            &root_path,
            root_canonical_path,
            &relative_paths.iter().map(|event_root| Arc::clone(&event_root.path)).collect::<Vec<_>>(),
            events.into_iter().map(|event| event.path).collect::<Vec<_>>(),
            Some(scan_job_tx.clone()),
        )
        .await;

        let affected_repo_roots = if dot_git_abs_paths.is_empty() {
            Vec::new()
        } else {
            self.update_git_repositories(dot_git_abs_paths).await
        };

        {
            let mut ignores_to_update = self.ignores_needing_update().await;
            ignores_to_update.extend(affected_repo_roots);
            let ignores_to_update = self.order_ignores(ignores_to_update).await;
            let snapshot = self.state.lock().snapshot.clone();
            self.update_ignore_statuses_for_paths(scan_job_tx, snapshot, ignores_to_update).await;
            self.scan_dirs(false, scan_job_rx).await;
        }

        {
            let mut state = self.state.lock();
            state.snapshot.completed_scan_id = state.snapshot.scan_id;
            let dropped_entries = state.removed_entries.rotate().collect::<Vec<_>>();
            for entry in dropped_entries {
                state.scanned_dirs.remove(&entry.id);
            }
        }
        self.send_status_update(false, SmallVec::new(), &relative_paths);
    }

    async fn update_global_gitignore(&self, abs_path: &Path) {
        let ignore = match build_gitignore(abs_path, self.fs.as_ref()).await {
            Ok(ignore) => Some(Arc::new(ignore)),
            Err(error) => {
                log::error!("{error:#}");
                None
            }
        };
        let abs_path = {
            let mut state = self.state.lock();
            state.snapshot.global_gitignore = ignore;
            Arc::clone(state.snapshot.abs_path())
        };
        let ignore_stack = self.ignore_stack_for_abs_path(&abs_path, true).await;
        let prev_snapshot = self.state.lock().snapshot.clone();
        let (scan_job_tx, scan_job_rx) = async_channel::unbounded();
        self.update_ignore_statuses_for_paths(scan_job_tx, prev_snapshot, vec![(abs_path, ignore_stack)]).await;
        self.scan_dirs(false, scan_job_rx).await;
        self.send_status_update(false, SmallVec::new(), &[]);
    }

    async fn forcibly_load_paths(&self, paths: &[Arc<RelPath>]) -> bool {
        let (scan_job_tx, scan_job_rx) = async_channel::unbounded();
        let unloaded_dirs = {
            let state = self.state.lock();
            let root_path = Arc::clone(&state.snapshot.abs_path);
            paths
                .iter()
                .filter_map(|path| {
                    let entry = path.ancestors().find_map(|ancestor| {
                        state.snapshot.entry_for_path(ancestor).filter(|entry| entry.kind == EntryKind::UnloadedDir)
                    })?;
                    let abs_path: Arc<Path> = match &entry.canonical_path {
                        Some(canonical_path) if entry.is_external => Arc::clone(canonical_path),
                        _ => root_path.join(entry.path.as_std_path()).into(),
                    };
                    Some((Arc::clone(path), abs_path, entry.clone()))
                })
                .collect::<Vec<_>>()
        };
        for (path, abs_path, entry) in unloaded_dirs {
            let ignore_stack = self.ignore_stack_for_abs_path(&abs_path, true).await;
            let mut state = self.state.lock();
            state.enqueue_scan_dir(abs_path, &entry, ignore_stack, &scan_job_tx);
            state.paths_to_scan.insert(path);
        }
        drop(scan_job_tx);
        while let Ok(job) = scan_job_rx.recv().await {
            if let Err(error) = self.scan_dir(&job).await {
                log::error!("{error:#}");
            }
        }

        !mem::take(&mut self.state.lock().paths_to_scan).is_empty()
    }

    async fn scan_dirs(&self, enable_progress_updates: bool, scan_jobs_rx: async_channel::Receiver<ScanJob>) {
        if self.status_updates_tx.unbounded_send(ScanState::Started).is_err() {
            return;
        }

        let progress_update_count = AtomicUsize::new(0);
        let workers = self.executor.scoped_priority(Priority::Low, |scope| {
            for _ in 0..self.executor.num_cpus() {
                scope.spawn(async {
                    let mut last_progress_update_count = 0;
                    let progress_update_timer = self.progress_timer(enable_progress_updates).fuse();
                    futures::pin_mut!(progress_update_timer);

                    loop {
                        select_biased! {
                            // The atomic counter makes only one worker send each interval's progress update.
                            () = progress_update_timer => {
                                match progress_update_count.compare_exchange(
                                    last_progress_update_count,
                                    last_progress_update_count + 1,
                                    SeqCst,
                                    SeqCst
                                ) {
                                    Ok(_) => {
                                        last_progress_update_count += 1;
                                        self.send_status_update(true, SmallVec::new(), &[]);
                                    }
                                    Err(count) => {
                                        last_progress_update_count = count;
                                    }
                                }
                                progress_update_timer.set(self.progress_timer(enable_progress_updates).fuse());
                            }

                            // Recursively load directories from the file system.
                            job = scan_jobs_rx.recv().fuse() => {
                                let Ok(job) = job else { break };
                                if let Err(err) = self.scan_dir(&job).await
                                    && job.path.is_empty() {
                                        log::error!("error scanning directory {:?}: {}", job.abs_path, err);
                                    }
                            }
                        }
                    }
                });
            }
        });
        self.serve_scan_requests_during(workers).await;
    }

    /// Runs `workers` while this task alone serves path refresh requests, so user operations
    /// stay ahead of a long scan without racing each other. Returns once the workers finish.
    async fn serve_scan_requests_during(&self, workers: impl Future<Output = ()>) {
        let (workers_done_tx, workers_done_rx) = oneshot::channel::<()>();
        let serve_requests = async {
            let mut workers_done = workers_done_rx.fuse();
            loop {
                select_biased! {
                    request = self.scan_requests_rx.recv().fuse() => {
                        let Ok(request) = request else { break };
                        let request = self.merge_queued_scan_requests(request);
                        if request.rescan {
                            self.defer_rescan(request);
                        } else if !self.process_scan_request(request, true).await {
                            break;
                        }
                    }
                    _ = workers_done => break,
                }
            }
        };
        let run_workers = async {
            workers.await;
            drop(workers_done_tx);
        };
        futures::join!(run_workers, serve_requests);
    }

    /// A rescan walks the tree itself, so one requested mid-scan waits for the main loop.
    fn defer_rescan(&self, request: ScanRequest) {
        let mut deferred = self.deferred_rescan.lock();
        match deferred.as_mut() {
            Some(deferred) => deferred.merge(request),
            None => *deferred = Some(request),
        }
    }

    fn send_status_update(
        &self,
        scanning: bool,
        barrier: SmallVec<[oneshot::Sender<()>; 1]>,
        event_roots: &[EventRoot],
    ) -> bool {
        let mut state = self.state.lock();
        if state.changed_paths.is_empty() && event_roots.is_empty() && scanning {
            return true;
        }

        let merged_event_roots = merge_event_roots(&state.changed_paths, event_roots);

        let new_snapshot = state.snapshot.clone();
        let old_snapshot = mem::replace(&mut state.prev_snapshot, new_snapshot.snapshot.clone());
        let changes = build_diff(self.phase, &old_snapshot, &new_snapshot, &merged_event_roots);
        state.changed_paths.clear();

        self.status_updates_tx
            .unbounded_send(ScanState::Updated { snapshot: new_snapshot, changes, scanning, barrier })
            .is_ok()
    }

    async fn scan_dir(&self, job: &ScanJob) -> Result<(), Exception> {
        if self.settings.is_path_excluded(&job.path) {
            log::error!("skipping excluded directory {:?}", job.path);
            return Ok(());
        }
        log::trace!("scanning directory {:?}", job.path);
        let root_abs_path;
        let root_char_bag;
        {
            let snapshot = &self.state.lock().snapshot;
            root_abs_path = Arc::clone(snapshot.abs_path());
            root_char_bag = snapshot.root_char_bag;
        }

        let parent_is_hidden = self.settings.is_path_hidden(&job.path);
        let mut ignore_stack = job.ignore_stack.clone();
        let mut new_ignore = None;
        let mut root_canonical_path = None;
        let mut new_entries: Vec<Entry> = Vec::new();
        let mut new_jobs: Vec<Option<ScanJob>> = Vec::new();

        // Watch before reading so later children still produce events; externals watch the canonical path,
        // stored in both lookup maps so unwatching agrees with what was registered.
        let watched_abs_path: Option<Arc<Path>> = if job.is_external {
            self.fs.canonicalize(job.abs_path.as_ref()).await.ok().map(|canonical| {
                let canonical: Arc<Path> = canonical.into();
                if let Err(error) = self.watcher.add(&canonical) {
                    log::error!("{error:#}");
                }
                canonical
            })
        } else {
            if let Err(error) = self.watcher.add(job.abs_path.as_ref()) {
                log::error!("{error:#}");
            }
            Some(Arc::clone(&job.abs_path))
        };

        if let Some(watched_abs_path) = watched_abs_path {
            // Deletion cleanup needs the canonical path even if enumeration fails.
            let mut state = self.state.lock();
            if job.is_external {
                state
                    .snapshot
                    .external_canonical_to_relative
                    .insert(Arc::clone(&watched_abs_path), Arc::clone(&job.path));
            }
            if let Some(entry_id) = state.snapshot.entry_for_path(&job.path).map(|entry| entry.id) {
                state.watched_dir_abs_paths_by_entry_id.insert(entry_id, watched_abs_path);
            }
        }

        let mut child_paths = self
            .fs
            .read_dir(&job.abs_path)
            .await?
            .filter_map(|entry| async {
                match entry {
                    Ok(entry) => Some(entry),
                    Err(error) => {
                        log::error!("error processing entry {error:?}");
                        None
                    }
                }
            })
            .collect::<Vec<_>>()
            .await;

        // Siblings sorted by name are in `RelPath` order, which leaves little
        // sorting for `populate_dir` to do while it holds the lock.
        child_paths.sort_unstable_by(|a, b| a.file_name().cmp(&b.file_name()));
        // Ensure that .git and .gitignore are processed first.
        swap_to_front(&mut child_paths, GITIGNORE);
        swap_to_front(&mut child_paths, DOT_GIT);

        if let Some(path) = child_paths.first()
            && path.ends_with(DOT_GIT)
        {
            ignore_stack.repo_root = Some(Arc::clone(&job.abs_path));
            ignore_stack.global_ignore_root = Some(Arc::clone(&job.abs_path));
        }

        // Reserve contiguous ids up front so concurrent workers don't interleave them, letting
        // `populate_dir` insert into `entries_by_id` in one place.
        let first_child_id = self.next_entry_id.fetch_add(child_paths.len(), SeqCst);
        for (child_index, child_abs_path) in child_paths.into_iter().enumerate() {
            let child_abs_path: Arc<Path> = child_abs_path.into();
            let child_name = child_abs_path.file_name().expect("child path has a file name");
            let Some(child_path) =
                child_name.to_str().and_then(|name| Some(job.path.join(RelPath::from_unix_str(name).ok()?)))
            else {
                continue;
            };
            let child_path: Arc<RelPath> = child_path.into();

            if self.track_git_repositories {
                if child_name == DOT_GIT {
                    self.insert_git_repository(&child_path).await;
                } else if child_name == GITIGNORE {
                    match build_gitignore(&child_abs_path, self.fs.as_ref()).await {
                        Ok(ignore) => {
                            let ignore = Arc::new(ignore);
                            ignore_stack = ignore_stack
                                .append(IgnoreKind::Gitignore(Arc::clone(&job.abs_path)), Arc::clone(&ignore));
                            new_ignore = Some(ignore);
                        }
                        Err(error) => {
                            log::error!("error loading .gitignore file {child_name:?} - {error:?}");
                        }
                    }
                }
            }

            // `job.path` was checked above, so only the child can match.
            if self.settings.file_scan_exclusions.is_match(&child_path) {
                log::debug!("skipping excluded child entry {child_path:?}");

                self.state.lock().remove_path_from_snapshot_and_unwatch(&child_path, self.watcher.as_ref(), true);
                continue;
            }

            let child_metadata = match self.fs.metadata(&child_abs_path).await {
                Ok(Some(metadata)) => metadata,
                Ok(None) => continue,
                Err(err) => {
                    log::error!("error processing {:?}: {err:#}", child_abs_path.display());
                    continue;
                }
            };

            let mut child_entry = Entry::new(
                Arc::clone(&child_path),
                &child_metadata,
                ProjectEntryId::from_usize(first_child_id + child_index),
                root_char_bag,
                None,
            );

            if job.is_external {
                child_entry.is_external = true;
            } else if child_metadata.is_symlink {
                let canonical_path = match self.fs.canonicalize(&child_abs_path).await {
                    Ok(path) => path,
                    Err(err) => {
                        log::error!("error reading target of symlink {child_abs_path:?}: {err:#}");
                        continue;
                    }
                };

                // lazily canonicalize the root path in order to determine if
                // symlinks point outside of the worktree.
                let root_canonical_path = match &root_canonical_path {
                    Some(path) => path,
                    None => match self.fs.canonicalize(&root_abs_path).await {
                        Ok(path) => root_canonical_path.insert(path),
                        Err(err) => {
                            log::error!("error canonicalizing root {root_abs_path:?}: {err:?}");
                            continue;
                        }
                    },
                };

                if !canonical_path.starts_with(root_canonical_path) {
                    child_entry.is_external = true;
                }

                if child_metadata.is_dir {
                    let mut state = self.state.lock();
                    let paths = state.symlink_paths_by_target.entry(Arc::from(canonical_path.clone())).or_default();
                    if !paths.iter().any(|path| path == &child_path) {
                        paths.push(Arc::clone(&child_path));
                    }
                }

                child_entry.canonical_path = Some(canonical_path.into());
            }

            if child_entry.is_dir() {
                child_entry.is_ignored = ignore_stack.is_abs_path_ignored(&child_abs_path, true);
                child_entry.is_always_included = self.settings.is_path_always_included(&child_path, true);

                // Avoid recursing until crash in the case of a recursive symlink
                if job.ancestor_inodes.contains(&child_entry.inode) {
                    new_jobs.push(None);
                } else {
                    let mut ancestor_inodes = job.ancestor_inodes.clone();
                    ancestor_inodes.insert(child_entry.inode);

                    new_jobs.push(Some(ScanJob {
                        abs_path: Arc::clone(&child_abs_path),
                        path: child_path,
                        is_external: child_entry.is_external,
                        ignore_stack: if child_entry.is_ignored { IgnoreStack::all() } else { ignore_stack.clone() },
                        ancestor_inodes,
                        scan_queue: job.scan_queue.clone(),
                    }));
                }
            } else {
                child_entry.is_ignored = ignore_stack.is_abs_path_ignored(&child_abs_path, false);
                child_entry.is_always_included = self.settings.is_path_always_included(&child_path, false);
            }

            if parent_is_hidden || self.settings.hidden_files.is_match(&child_entry.path) {
                log::debug!("detected hidden file: {:?}", child_entry.path);
                child_entry.is_hidden = true;
            }

            new_entries.push(child_entry);
        }

        let mut state = self.state.lock();
        // Ids are only reused from removed entries and from children loaded
        // earlier. The initial scan has neither, so it skips the lookups.
        let may_reuse_entry_ids =
            !state.removed_entries.is_empty() || state.snapshot.child_entries(&job.path).next().is_some();
        // Identify any subdirectories that should not be scanned.
        let mut job_ix = 0;
        for entry in &mut new_entries {
            if may_reuse_entry_ids {
                state.reuse_entry_id(entry);
            }
            if entry.is_dir() {
                if !self.should_scan_directory(&state, entry, ignore_stack.repo_root.is_some()) {
                    log::debug!("defer scanning directory {:?}", entry.path);
                    entry.kind = EntryKind::UnloadedDir;
                    new_jobs[job_ix] = None;
                    if !entry.is_ignored
                        && !entry.is_external
                        && state.snapshot.child_entries(&entry.path).next().is_some()
                    {
                        state.remove_path_from_snapshot_and_unwatch(&entry.path, self.watcher.as_ref(), true);
                    }
                }
                job_ix += 1;
            }
        }

        state.populate_dir(&job.path, new_entries, new_ignore);

        for new_job in new_jobs.into_iter().flatten() {
            job.scan_queue.try_send(new_job).expect("channel is unbounded");
        }

        Ok(())
    }

    /// All list arguments should be sorted before calling this function.
    async fn reload_entries_for_paths(
        &self,
        root_abs_path: &SanitizedPath,
        root_canonical_path: &SanitizedPath,
        relative_paths: &[Arc<RelPath>],
        abs_paths: Vec<PathBuf>,
        scan_queue_tx: Option<Sender<ScanJob>>,
    ) {
        // grab metadata for all requested paths
        let metadata = future::join_all(abs_paths.iter().map(|abs_path| async move {
            let metadata = self.fs.metadata(abs_path).await?;
            if let Some(metadata) = metadata {
                let canonical_path = self.fs.canonicalize(abs_path).await?;

                // On case-insensitive FS, a non-symlink whose path differs from its canonical path may be a case-only
                // rename, so drop the old path's metadata to treat it as removed.
                if !self.fs_case_sensitive && !metadata.is_symlink {
                    let canonical_file_name = canonical_path.file_name();
                    let file_name = abs_path.file_name();
                    if canonical_file_name != file_name {
                        return Ok(None);
                    }
                }

                Ok::<_, Exception>(Some((metadata, SanitizedPath::new_arc(&canonical_path))))
            } else {
                Ok(None)
            }
        }))
        .await;

        let mut new_ancestor_repo = if self.track_git_repositories && relative_paths.iter().any(|path| path.is_empty())
        {
            let (ignores, exclude, repo) = discover_ancestor_git_repo(Arc::clone(&self.fs), root_abs_path).await;
            let repository = match repo {
                Some((ancestor_dot_git, work_directory)) => Some(
                    discover_repository(
                        work_directory,
                        ancestor_dot_git.into(),
                        self.fs.as_ref(),
                        self.watcher.as_ref(),
                    )
                    .await,
                ),
                None => None,
            };
            Some((ignores, exclude, repository))
        } else {
            None
        };

        // Everything else each existing path needs from disk, read here so the
        // snapshot is updated in one step under the lock.
        let mut disk_state = Vec::with_capacity(relative_paths.len());
        for (path, metadata) in relative_paths.iter().zip(metadata.iter()) {
            let Ok(Some((metadata, _))) = metadata else {
                disk_state.push(None);
                continue;
            };
            let abs_path = root_abs_path.join(path.as_std_path());
            let repos = find_ancestor_repos(&abs_path, root_abs_path.as_path(), self.fs.as_ref()).await;
            let gitignore = load_entry_gitignore(path, !metadata.is_dir, &abs_path, self.fs.as_ref()).await;
            let repository =
                if path.file_name() == Some(DOT_GIT) { self.discover_repository_at(path).await } else { None };
            disk_state.push(Some((repos, gitignore, repository)));
        }

        let mut state = self.state.lock();
        let doing_recursive_update = scan_queue_tx.is_some();

        // Remove before adding so renames are detected regardless of path order.
        let mut paths_to_process = Vec::with_capacity(relative_paths.len());
        for ((path, metadata), disk_state) in relative_paths.iter().zip(metadata.iter()).zip(disk_state) {
            let path_was_removed = matches!(metadata, Ok(None));
            let removed_descendant_paths = if path_was_removed || doing_recursive_update {
                state.remove_path_from_snapshot(path, path_was_removed)
            } else {
                Vec::new()
            };
            paths_to_process.push((path, metadata, disk_state, removed_descendant_paths));
        }

        for (path, metadata, disk_state, removed_descendant_abs_paths) in paths_to_process {
            let abs_path: Arc<Path> = root_abs_path.join(path.as_std_path()).into();
            match metadata {
                Ok(Some((metadata, canonical_path))) => {
                    let (repos, gitignore, repository) = disk_state.expect("read for every existing path");
                    let ignore_stack = state.snapshot.ignore_stack_for_abs_path(&abs_path, metadata.is_dir, &repos);
                    let is_external = !canonical_path.starts_with(root_canonical_path);
                    let entry_id = state.entry_id_for(self.next_entry_id.as_ref(), path, metadata);
                    let mut fs_entry = Entry::new(
                        Arc::clone(path),
                        metadata,
                        entry_id,
                        state.snapshot.root_char_bag,
                        metadata.is_symlink.then(|| canonical_path.as_path().to_path_buf().into()),
                    );

                    let is_dir = fs_entry.is_dir();
                    fs_entry.is_ignored = ignore_stack.is_abs_path_ignored(&abs_path, is_dir);
                    fs_entry.is_external = is_external;
                    fs_entry.is_always_included = self.settings.is_path_always_included(path, is_dir);
                    fs_entry.is_hidden = self.settings.is_path_hidden(path);

                    if let (Some(scan_queue_tx), true) = (&scan_queue_tx, is_dir) {
                        if self.should_scan_directory(&state, &fs_entry, ignore_stack.repo_root.is_some())
                            || (self.track_git_repositories
                                && fs_entry.path.is_empty()
                                && abs_path.file_name() == Some(OsStr::new(DOT_GIT)))
                        {
                            state.enqueue_scan_dir(abs_path, &fs_entry, ignore_stack, scan_queue_tx);
                        } else {
                            fs_entry.kind = EntryKind::UnloadedDir;
                        }
                    }

                    state.snapshot.insert_entry(fs_entry, gitignore);
                    if let Some(repository) = repository
                        && let Err(error) = state.insert_git_repository(repository)
                    {
                        log::error!("{error:#}");
                    }

                    if path.is_empty()
                        && let Some((ignores, exclude, repository)) = new_ancestor_repo.take()
                    {
                        log::trace!("updating ancestor git repository");
                        state.snapshot.ignores_by_parent_abs_path.extend(ignores);
                        let Some(repository) = repository else {
                            continue;
                        };
                        if let Some(exclude) = exclude {
                            let work_directory_abs_path =
                                state.snapshot.work_directory_abs_path(&repository.work_directory);

                            state
                                .snapshot
                                .repo_exclude_by_work_dir_abs_path
                                .insert(work_directory_abs_path.into(), (exclude, false));
                        }
                        if let Err(error) = state.insert_git_repository(repository) {
                            log::error!("{error:#}");
                        }
                    }
                }
                Ok(None) => {
                    self.remove_repo_path(path, &mut state.snapshot);
                    state.unwatch_path(self.watcher.as_ref(), path, removed_descendant_abs_paths, false);
                }
                Err(err) => {
                    log::error!("error reading file {abs_path:?} on event: {err:#}");
                    state.unwatch_path(self.watcher.as_ref(), path, removed_descendant_abs_paths, false);
                }
            }
        }

        util::extend_sorted(&mut state.changed_paths, relative_paths.iter().cloned(), usize::MAX, Ord::cmp);
    }

    fn remove_repo_path(&self, path: &RelPath, snapshot: &mut LocalSnapshot) {
        if !path.components().any(|component| component == DOT_GIT)
            && let Some(local_repo) = snapshot.local_repo_for_work_directory_path(path)
        {
            let id = local_repo.work_directory_id;
            log::debug!("remove repo path: {path:?}");
            snapshot.git_repositories.remove(&id);
        }
    }

    async fn update_ignore_statuses_for_paths(
        &self,
        scan_job_tx: Sender<ScanJob>,
        prev_snapshot: LocalSnapshot,
        ignores_to_update: Vec<(Arc<Path>, IgnoreStack)>,
    ) {
        let (ignore_queue_tx, ignore_queue_rx) = async_channel::unbounded();
        {
            for (parent_abs_path, ignore_stack) in ignores_to_update {
                ignore_queue_tx
                    .send_blocking(UpdateIgnoreStatusJob {
                        abs_path: parent_abs_path,
                        ignore_stack,
                        ignore_queue: ignore_queue_tx.clone(),
                        scan_queue: scan_job_tx.clone(),
                    })
                    .expect("ignore queue is open");
            }
        }
        drop(ignore_queue_tx);

        let workers = self.executor.scoped(|scope| {
            for _ in 0..self.executor.num_cpus() {
                scope.spawn(async {
                    // Recursively process directories whose ignores have changed.
                    while let Ok(job) = ignore_queue_rx.recv().await {
                        self.update_ignore_status(job, &prev_snapshot).await;
                    }
                });
            }
        });
        self.serve_scan_requests_during(workers).await;
    }

    async fn ignores_needing_update(&self) -> Vec<Arc<Path>> {
        let mut ignores_to_update = Vec::new();
        let mut excludes_to_load: Vec<(Arc<Path>, PathBuf)> = Vec::new();

        // First pass: collect updates and drop stale entries without awaiting.
        {
            let snapshot = &mut self.state.lock().snapshot;
            let abs_path = Arc::clone(&snapshot.abs_path);
            let mut repo_exclude_keys_to_remove: Vec<Arc<Path>> = Vec::new();

            for (work_dir_abs_path, (_, needs_update)) in &mut snapshot.repo_exclude_by_work_dir_abs_path {
                let repository = snapshot
                    .git_repositories
                    .iter()
                    .find(|(_, repo)| &repo.work_directory_abs_path == work_dir_abs_path);

                if *needs_update {
                    *needs_update = false;
                    if work_dir_abs_path.starts_with(abs_path.as_path()) {
                        ignores_to_update.push(Arc::clone(work_dir_abs_path));
                    } else {
                        ignores_to_update.push(abs_path.as_path().into());
                    }

                    if let Some((_, repository)) = repository {
                        let exclude_abs_path = repository.common_dir_abs_path.join(REPO_EXCLUDE);
                        excludes_to_load.push((Arc::clone(work_dir_abs_path), exclude_abs_path));
                    }
                }

                if repository.is_none() {
                    repo_exclude_keys_to_remove.push(Arc::clone(work_dir_abs_path));
                }
            }

            for key in repo_exclude_keys_to_remove {
                snapshot.repo_exclude_by_work_dir_abs_path.remove(&key);
            }

            snapshot.ignores_by_parent_abs_path.retain(|parent_abs_path, (_, needs_update)| {
                if let Ok(parent_path) = parent_abs_path.strip_prefix(abs_path.as_path())
                    && let Some(parent_path) = match RelPath::new(parent_path) {
                        Ok(parent_path) => Some(parent_path),
                        Err(error) => {
                            log::error!("{error:#}");
                            None
                        }
                    }
                {
                    if *needs_update {
                        *needs_update = false;
                        if snapshot.snapshot.entry_for_path(&parent_path).is_some() {
                            ignores_to_update.push(Arc::clone(parent_abs_path));
                        }
                    }

                    let ignore_path = parent_path
                        .join(RelPath::from_unix_str(GITIGNORE).expect(".gitignore is a valid relative path"));
                    if snapshot.snapshot.entry_for_path(&ignore_path).is_none() {
                        return false;
                    }
                }
                true
            });
        }

        // Load gitignores asynchronously (outside the lock)
        let mut loaded_excludes: Vec<(Arc<Path>, Arc<Gitignore>)> = Vec::new();
        for (work_dir_abs_path, exclude_abs_path) in excludes_to_load {
            if let Ok(current_exclude) =
                build_gitignore_with_root(&exclude_abs_path, &work_dir_abs_path, self.fs.as_ref()).await
            {
                loaded_excludes.push((work_dir_abs_path, Arc::new(current_exclude)));
            }
        }

        // Second pass: apply updates.
        if !loaded_excludes.is_empty() {
            let snapshot = &mut self.state.lock().snapshot;

            for (work_dir_abs_path, exclude) in loaded_excludes {
                if let Some((existing_exclude, _)) =
                    snapshot.repo_exclude_by_work_dir_abs_path.get_mut(&work_dir_abs_path)
                {
                    *existing_exclude = exclude;
                }
            }
        }

        ignores_to_update
    }

    async fn order_ignores(&self, mut ignores: Vec<Arc<Path>>) -> Vec<(Arc<Path>, IgnoreStack)> {
        let fs = Arc::clone(&self.fs);
        let snapshot = self.state.lock().snapshot.clone();
        ignores.sort_unstable();
        let mut ignores_to_update = ignores.into_iter().peekable();

        let mut result = vec![];
        while let Some(parent_abs_path) = ignores_to_update.next() {
            while ignores_to_update.peek().is_some_and(|p| p.starts_with(&parent_abs_path)) {
                ignores_to_update.next().expect("item was just peeked");
            }
            let repos = find_ancestor_repos(&parent_abs_path, snapshot.abs_path.as_path(), fs.as_ref()).await;
            let ignore_stack = snapshot.ignore_stack_for_abs_path(&parent_abs_path, true, &repos);
            result.push((parent_abs_path, ignore_stack));
        }

        result
    }

    async fn update_ignore_status(&self, job: UpdateIgnoreStatusJob, snapshot: &LocalSnapshot) {
        log::trace!("update ignore status {:?}", job.abs_path);

        let mut ignore_stack = job.ignore_stack;
        if let Some((ignore, _)) = snapshot.ignores_by_parent_abs_path.get(&job.abs_path) {
            ignore_stack = ignore_stack.append(IgnoreKind::Gitignore(Arc::clone(&job.abs_path)), Arc::clone(ignore));
        }

        let mut ignore_changes = Vec::new();
        let path = match job.abs_path.strip_prefix(snapshot.abs_path.as_path()).map_err(|error| {
            exception!(
                format!(
                    "Failed to strip prefix '{}' from path '{}'",
                    snapshot.abs_path.as_path().display(),
                    job.abs_path.display()
                ),
                source = error
            )
        }) {
            Ok(path) => path,
            Err(error) => {
                log::error!("{error:#}");
                return;
            }
        };

        let path = match RelPath::new(path) {
            Ok(path) => path,
            Err(error) => {
                log::error!("{error:#}");
                return;
            }
        };

        if let Ok(Some(_)) = self.fs.metadata(&job.abs_path.join(DOT_GIT)).await {
            ignore_stack.repo_root = Some(Arc::clone(&job.abs_path));
            ignore_stack.global_ignore_root = Some(Arc::clone(&job.abs_path));
        }

        for mut entry in snapshot.child_entries(&path).cloned() {
            let was_ignored = entry.is_ignored;
            let abs_path: Arc<Path> = snapshot.absolutize(&entry.path).into();
            entry.is_ignored = ignore_stack.is_abs_path_ignored(&abs_path, entry.is_dir());

            if entry.is_dir() {
                let needs_scan = {
                    let state = self.state.lock();
                    let Some(current_entry) = state
                        .snapshot
                        .entry_for_id(entry.id)
                        .filter(|current| current.path == entry.path && current.is_dir())
                    else {
                        continue;
                    };
                    let is_ignored = entry.is_ignored;
                    entry = current_entry.clone();
                    if state
                        .snapshot
                        .entries_by_id
                        .get(&entry.id, ())
                        .is_some_and(|path_entry| path_entry.scan_id <= snapshot.scan_id)
                    {
                        entry.is_ignored = is_ignored;
                    }

                    // Scan unloaded dirs that became scannable: no longer ignored, or inside a repo exempt from the
                    // depth limit.
                    !entry.is_ignored
                        && entry.kind.is_unloaded()
                        && (was_ignored || ignore_stack.repo_root.is_some())
                        && self.should_scan_directory(&state, &entry, ignore_stack.repo_root.is_some())
                };
                if needs_scan {
                    let scan_ignore_stack = self.ignore_stack_for_abs_path(&abs_path, true).await;
                    self.state.lock().enqueue_scan_dir(
                        Arc::clone(&abs_path),
                        &entry,
                        scan_ignore_stack,
                        &job.scan_queue,
                    );
                }
                let child_ignore_stack = if entry.is_ignored { IgnoreStack::all() } else { ignore_stack.clone() };

                job.ignore_queue
                    .send(UpdateIgnoreStatusJob {
                        abs_path: Arc::clone(&abs_path),
                        ignore_stack: child_ignore_stack,
                        ignore_queue: job.ignore_queue.clone(),
                        scan_queue: job.scan_queue.clone(),
                    })
                    .await
                    .expect("ignore queue is open");
            }

            if entry.is_ignored != was_ignored {
                ignore_changes.push((entry.id, entry.path, entry.is_ignored));
            }
        }

        let state = &mut self.state.lock();
        let mut entries_by_id_edits = Vec::new();
        let mut entries_by_path_edits = Vec::new();
        for (entry_id, path, is_ignored) in ignore_changes {
            let Some(path_entry) = state.snapshot.entries_by_id.get(&entry_id, ()) else {
                continue;
            };
            if path_entry.path != path || path_entry.scan_id > snapshot.scan_id {
                continue;
            }
            let Some(entry) = state.snapshot.entry_for_path(&path) else {
                continue;
            };
            if entry.id != entry_id || entry.is_ignored == is_ignored {
                continue;
            }
            let mut path_entry = path_entry.clone();
            let mut entry = entry.clone();
            path_entry.scan_id = state.snapshot.scan_id;
            entry.is_ignored = is_ignored;
            if let Err(index) = state.changed_paths.binary_search(&path) {
                state.changed_paths.insert(index, path);
            }
            entries_by_id_edits.push(Edit::Insert(path_entry));
            entries_by_path_edits.push(Edit::Insert(entry));
        }

        state.snapshot.entries_by_path.edit(entries_by_path_edits, ());
        state.snapshot.entries_by_id.edit(entries_by_id_edits, ());
    }

    async fn update_git_repositories(&self, dot_git_paths: Vec<PathBuf>) -> Vec<Arc<Path>> {
        log::trace!("reloading repositories: {dot_git_paths:?}");
        let mut affected_repo_roots = Vec::new();
        for dot_git_dir in dot_git_paths {
            let new_dot_git_path = {
                let mut state = self.state.lock();
                let scan_id = state.snapshot.scan_id;
                // A linked worktree's commondir is the main `.git`, so a ref update there refreshes every repository
                // using it.
                let existing_work_directory_ids = state
                    .snapshot
                    .git_repositories
                    .iter()
                    .filter_map(|(&work_directory_id, repo)| {
                        let dot_git_dir = SanitizedPath::new(&dot_git_dir);
                        (SanitizedPath::new(repo.common_dir_abs_path.as_ref()) == dot_git_dir
                            || SanitizedPath::new(repo.repository_dir_abs_path.as_ref()) == dot_git_dir
                            || SanitizedPath::new(repo.dot_git_abs_path.as_ref()) == dot_git_dir)
                            .then_some(work_directory_id)
                    })
                    .collect::<Vec<_>>();

                if !existing_work_directory_ids.is_empty() {
                    for work_directory_id in existing_work_directory_ids {
                        state.snapshot.git_repositories.update(&work_directory_id, |entry| {
                            entry.git_dir_scan_id = scan_id;
                        });
                    }
                    continue;
                }
                let Ok(relative) = dot_git_dir.strip_prefix(state.snapshot.abs_path()) else {
                    // `.git` outside the root isn't ours: gitfiles of linked worktrees and submodules, or a late
                    // commondir rescan after the repository was unregistered.
                    continue;
                };
                RelPath::new(relative).expect("repo path is relative").into_arc()
            };
            affected_repo_roots.push(dot_git_dir.parent().expect(".git dir has a parent").into());
            self.insert_git_repository(&new_dot_git_path).await;
        }

        // Remove any git repositories whose .git entry no longer exists.
        let dot_git_abs_paths_to_check = {
            let state = self.state.lock();
            let snapshot = &state.snapshot;
            snapshot
                .git_repositories
                .iter()
                .filter(|&(&work_directory_id, _)| {
                    !snapshot.entry_for_id(work_directory_id).is_some_and(|entry| {
                        snapshot
                            .entry_for_path(
                                &entry
                                    .path
                                    .join(RelPath::from_unix_str(DOT_GIT).expect(".git is a valid relative path")),
                            )
                            .is_some()
                    })
                })
                .map(|(&work_directory_id, entry)| (work_directory_id, Arc::clone(&entry.dot_git_abs_path)))
                .collect::<Vec<_>>()
        };

        // Drop only on confirmed absence (`Ok(None)`); transient errors under churn would make the repository
        // flap and GitStore re-create it with fresh `RepositoryId`s.
        let mut ids_to_remove = FxHashSet::default();
        for (work_directory_id, dot_git_abs_path) in dot_git_abs_paths_to_check {
            if matches!(self.fs.metadata(&dot_git_abs_path).await, Ok(None)) {
                ids_to_remove.insert(work_directory_id);
            }
        }

        if !ids_to_remove.is_empty() {
            let mut state = self.state.lock();
            let snapshot = &mut state.snapshot;
            snapshot.git_repositories.retain(|work_directory_id, entry| {
                let remove = ids_to_remove.contains(work_directory_id);
                if remove {
                    affected_repo_roots.push(entry.dot_git_abs_path.parent().expect(".git dir has a parent").into());
                    snapshot.repo_exclude_by_work_dir_abs_path.remove(&entry.work_directory_abs_path);
                }
                !remove
            });
        }

        affected_repo_roots
    }

    /// The ignore stack for `abs_path` in the current snapshot; the disk reads happen before the lock is taken.
    async fn ignore_stack_for_abs_path(&self, abs_path: &Path, is_dir: bool) -> IgnoreStack {
        let root_abs_path = Arc::clone(&self.state.lock().snapshot.abs_path);
        let repos = find_ancestor_repos(abs_path, root_abs_path.as_path(), self.fs.as_ref()).await;
        self.state.lock().snapshot.ignore_stack_for_abs_path(abs_path, is_dir, &repos)
    }

    /// Reads the repository whose `.git` is at `dot_git_path`, unless that `.git` is one we don't track.
    async fn discover_repository_at(&self, dot_git_path: &RelPath) -> Option<DiscoveredRepository> {
        let relative_path = work_directory_for_dot_git(dot_git_path)?;
        let dot_git_abs_path: Arc<Path> = self.state.lock().snapshot.absolutize(dot_git_path).into();
        let work_directory = WorkDirectory::InProject { relative_path };
        Some(discover_repository(work_directory, dot_git_abs_path, self.fs.as_ref(), self.watcher.as_ref()).await)
    }

    async fn insert_git_repository(&self, dot_git_path: &RelPath) {
        let Some(repository) = self.discover_repository_at(dot_git_path).await else {
            return;
        };
        let result = self.state.lock().insert_git_repository(repository);
        if let Err(error) = result {
            log::error!("{error:#}");
        }
    }

    async fn progress_timer(&self, running: bool) {
        if !running {
            return future::pending().await;
        }

        self.executor.timer(FS_WATCH_LATENCY).await;
    }

    fn should_scan_directory(&self, state: &BackgroundScannerState, entry: &Entry, in_repo: bool) -> bool {
        let beyond_scan_depth = !in_repo && is_beyond_scan_depth(self.settings.file_scan_depth, &entry.path);
        let scannable = state.scanning_enabled
            && !entry.is_external
            && (!(entry.is_ignored || beyond_scan_depth) || entry.is_always_included);

        scannable
            || entry.path.file_name() == Some(DOT_GIT)
            || state.scanned_dirs.contains(&entry.id) // If we've ever scanned it, keep scanning
            || state
                .paths_to_scan
                .iter()
                .any(|p| p.starts_with(&entry.path))
            || state
                .path_prefixes_to_scan
                .iter()
                .any(|p| entry.path.starts_with(p))
    }

    /// The main loop's next request: a rescan deferred by a scan goes first.
    async fn next_scan_request(&self) -> Result<ScanRequest, Exception> {
        let deferred = self.deferred_rescan.lock().take();
        let request = match deferred {
            Some(request) => request,
            None => self.scan_requests_rx.recv().await?,
        };
        Ok(self.merge_queued_scan_requests(request))
    }

    fn merge_queued_scan_requests(&self, mut request: ScanRequest) -> ScanRequest {
        while let Ok(next_request) = self.scan_requests_rx.try_recv() {
            request.merge(next_request);
        }
        request
    }
}

async fn discover_ancestor_git_repo(
    fs: Arc<Fs>,
    root_abs_path: &SanitizedPath,
) -> (FxHashMap<Arc<Path>, (Arc<Gitignore>, bool)>, Option<Arc<Gitignore>>, Option<(PathBuf, WorkDirectory)>) {
    let mut exclude = None;
    let mut ignores = FxHashMap::default();
    for (index, ancestor) in root_abs_path.as_path().ancestors().enumerate() {
        if index != 0 {
            if ancestor == home_dir() {
                // Unless $HOME is itself the worktree root, don't consider it as a
                // containing git repository---expensive and likely unwanted.
                break;
            } else if let Ok(ignore) = build_gitignore(&ancestor.join(GITIGNORE), fs.as_ref()).await {
                ignores.insert(ancestor.into(), (ignore.into(), false));
            }
        }

        let ancestor_dot_git = ancestor.join(DOT_GIT);
        log::trace!("considering ancestor: {ancestor_dot_git:?}");
        // Check whether the directory or file called `.git` exists (in the
        // case of worktrees it's a file.)
        if fs.metadata(&ancestor_dot_git).await.is_ok_and(|metadata| metadata.is_some()) {
            let dot_git_abs_path = if index != 0 {
                // We canonicalize, since the FS events use the canonicalized path.
                match fs.canonicalize(&ancestor_dot_git).await {
                    Ok(path) => path,
                    Err(error) => {
                        log::error!("{error:#}");
                        continue;
                    }
                }
            } else {
                ancestor_dot_git.clone()
            };
            let dot_git_abs_path: Arc<Path> = dot_git_abs_path.as_path().into();
            let (_, common_dir_abs_path) = discover_git_paths(&dot_git_abs_path, fs.as_ref()).await;

            let repo_exclude_abs_path = common_dir_abs_path.join(REPO_EXCLUDE);
            if let Ok(repo_exclude) = build_gitignore_with_root(&repo_exclude_abs_path, ancestor, fs.as_ref()).await {
                exclude = Some(Arc::new(repo_exclude));
            }

            if index != 0 {
                let location_in_repo = root_abs_path
                    .as_path()
                    .strip_prefix(ancestor)
                    .expect("ancestor is a prefix of the root path")
                    .into();
                log::info!("inserting parent git repo for this worktree: {location_in_repo:?}");
                // We associate the external git repo with our root folder and
                // also mark where in the git repo the root folder is located.
                return (
                    ignores,
                    exclude,
                    Some((
                        dot_git_abs_path.as_ref().into(),
                        WorkDirectory::AboveProject { absolute_path: ancestor.into(), location_in_repo },
                    )),
                );
            }

            break;
        }
    }

    (ignores, exclude, None)
}

fn merge_event_roots(changed_paths: &[Arc<RelPath>], event_roots: &[EventRoot]) -> Vec<EventRoot> {
    let mut merged_event_roots = Vec::with_capacity(changed_paths.len() + event_roots.len());
    let mut changed_paths = changed_paths.iter().peekable();
    let mut event_roots = event_roots.iter().peekable();
    while let (Some(path), Some(event_root)) = (changed_paths.peek(), event_roots.peek()) {
        match path.cmp(&&event_root.path) {
            Ordering::Less => {
                merged_event_roots.push(EventRoot {
                    path: Arc::clone(changed_paths.next().expect("peeked changed path")),
                    was_rescanned: false,
                });
            }
            Ordering::Equal => {
                merged_event_roots.push((*event_roots.next().expect("peeked event root")).clone());
                changed_paths.next();
            }
            Ordering::Greater => {
                merged_event_roots.push((*event_roots.next().expect("peeked event root")).clone());
            }
        }
    }
    merged_event_roots.extend(changed_paths.map(|path| EventRoot { path: Arc::clone(path), was_rescanned: false }));
    merged_event_roots.extend(event_roots.cloned());
    merged_event_roots
}

fn build_diff(
    phase: BackgroundScannerPhase,
    old_snapshot: &Snapshot,
    new_snapshot: &Snapshot,
    event_roots: &[EventRoot],
) -> UpdatedEntriesSet {
    use BackgroundScannerPhase::EventsReceivedDuringInitialScan;
    use BackgroundScannerPhase::InitialScan;
    use PathChange::Added;
    use PathChange::AddedOrUpdated;
    use PathChange::Loaded;
    use PathChange::Removed;
    use PathChange::Updated;

    // Identify which paths have changed. Use the known set of changed
    // parent paths to optimize the search.
    let mut changes = Vec::new();

    let mut old_paths = old_snapshot.entries_by_path.cursor::<PathKey>(());
    let mut new_paths = new_snapshot.entries_by_path.cursor::<PathKey>(());
    let mut last_newly_loaded_dir_path: Option<&Arc<RelPath>> = None;
    old_paths.next();
    new_paths.next();
    for event_root in event_roots {
        let path = PathKey(Arc::clone(&event_root.path));
        if old_paths.item().is_some_and(|e| e.path < path.0) {
            old_paths.seek_forward(&path, Bias::Left);
        }
        if new_paths.item().is_some_and(|e| e.path < path.0) {
            new_paths.seek_forward(&path, Bias::Left);
        }
        loop {
            let (old_entry, new_entry) = match (old_paths.item(), new_paths.item()) {
                (Some(old_entry), Some(new_entry)) => (old_entry, new_entry),
                (Some(old_entry), None) => {
                    changes.push((Arc::clone(&old_entry.path), old_entry.id, Removed));
                    old_paths.next();
                    continue;
                }
                (None, Some(new_entry)) => {
                    let is_newly_loaded = phase == InitialScan
                        || last_newly_loaded_dir_path.as_ref().is_some_and(|dir| new_entry.path.starts_with(dir));
                    changes.push((
                        Arc::clone(&new_entry.path),
                        new_entry.id,
                        if is_newly_loaded { Loaded } else { Added },
                    ));
                    new_paths.next();
                    continue;
                }
                (None, None) => break,
            };
            if old_entry.path > path.0
                && new_entry.path > path.0
                && !old_entry.path.starts_with(&path.0)
                && !new_entry.path.starts_with(&path.0)
            {
                break;
            }

            match Ord::cmp(&old_entry.path, &new_entry.path) {
                Ordering::Less => {
                    changes.push((Arc::clone(&old_entry.path), old_entry.id, Removed));
                    old_paths.next();
                }
                Ordering::Equal => {
                    if phase == EventsReceivedDuringInitialScan && old_entry.id != new_entry.id {
                        changes.push((Arc::clone(&old_entry.path), old_entry.id, Removed));
                    }
                    if phase == EventsReceivedDuringInitialScan {
                        // Before full initialization, we can't tell added from updated.
                        changes.push((Arc::clone(&new_entry.path), new_entry.id, AddedOrUpdated));
                    } else if old_entry.id != new_entry.id {
                        changes.push((Arc::clone(&old_entry.path), old_entry.id, Removed));
                        changes.push((Arc::clone(&new_entry.path), new_entry.id, Added));
                    } else if old_entry != new_entry && old_entry.kind.is_unloaded() {
                        last_newly_loaded_dir_path = Some(&new_entry.path);
                        changes.push((Arc::clone(&new_entry.path), new_entry.id, Loaded));
                    } else if old_entry != new_entry || event_root.was_rescanned {
                        changes.push((Arc::clone(&new_entry.path), new_entry.id, Updated));
                    }
                    old_paths.next();
                    new_paths.next();
                }
                Ordering::Greater => {
                    let is_newly_loaded = phase == InitialScan
                        || last_newly_loaded_dir_path.as_ref().is_some_and(|dir| new_entry.path.starts_with(dir));
                    changes.push((
                        Arc::clone(&new_entry.path),
                        new_entry.id,
                        if is_newly_loaded { Loaded } else { Added },
                    ));
                    new_paths.next();
                }
            }
        }
    }

    changes.into()
}

fn is_beyond_scan_depth(file_scan_depth: Option<u32>, path: &RelPath) -> bool {
    file_scan_depth.is_some_and(|depth| path.components().count() >= depth as usize)
}

fn swap_to_front(child_paths: &mut Vec<PathBuf>, file: &str) {
    let position = child_paths.iter().position(|path| path.file_name().expect("child path has a file name") == file);
    if let Some(position) = position {
        let temp = child_paths.remove(position);
        child_paths.insert(0, temp);
    }
}

fn char_bag_for_path(root_char_bag: CharBag, path: &RelPath) -> CharBag {
    let mut result = root_char_bag;
    result.extend(path.as_unix_str().chars().map(|c| c.to_ascii_lowercase()));
    result
}

#[derive(Debug)]
struct ScanJob {
    abs_path: Arc<Path>,
    path: Arc<RelPath>,
    ignore_stack: IgnoreStack,
    scan_queue: Sender<ScanJob>,
    ancestor_inodes: TreeSet<u64>,
    is_external: bool,
}

struct UpdateIgnoreStatusJob {
    abs_path: Arc<Path>,
    ignore_stack: IgnoreStack,
    ignore_queue: Sender<UpdateIgnoreStatusJob>,
    scan_queue: Sender<ScanJob>,
}

#[derive(Clone, Debug)]
struct TraversalProgress<'a> {
    max_path: &'a RelPath,
    count: usize,
    non_ignored_count: usize,
    file_count: usize,
    non_ignored_file_count: usize,
}

impl TraversalProgress<'_> {
    const fn count(&self, include_files: bool, include_dirs: bool, include_ignored: bool) -> usize {
        match (include_files, include_dirs, include_ignored) {
            (true, true, true) => self.count,
            (true, true, false) => self.non_ignored_count,
            (true, false, true) => self.file_count,
            (true, false, false) => self.non_ignored_file_count,
            (false, true, true) => self.count - self.file_count,
            (false, true, false) => self.non_ignored_count - self.non_ignored_file_count,
            (false, false, _) => 0,
        }
    }
}

impl<'a> sum_tree::Dimension<'a, EntrySummary> for TraversalProgress<'a> {
    fn zero(_cx: ()) -> Self {
        TraversalProgress::default()
    }

    fn add_summary(&mut self, summary: &'a EntrySummary, (): ()) {
        self.max_path = summary.max_path.as_ref();
        self.count += summary.count;
        self.non_ignored_count += summary.non_ignored_count;
        self.file_count += summary.file_count;
        self.non_ignored_file_count += summary.non_ignored_file_count;
    }
}

impl Default for TraversalProgress<'_> {
    fn default() -> Self {
        Self { max_path: RelPath::empty(), count: 0, non_ignored_count: 0, file_count: 0, non_ignored_file_count: 0 }
    }
}

#[derive(Debug)]
pub struct Traversal<'a> {
    snapshot: &'a Snapshot,
    cursor: sum_tree::Cursor<'a, 'static, Entry, TraversalProgress<'a>>,
    include_ignored: bool,
    include_files: bool,
    include_dirs: bool,
}

impl<'a> Traversal<'a> {
    fn new(
        snapshot: &'a Snapshot,
        include_files: bool,
        include_dirs: bool,
        include_ignored: bool,
        start_path: &RelPath,
    ) -> Self {
        let mut cursor = snapshot.entries_by_path.cursor(());
        cursor.seek(&TraversalTarget::path(start_path), Bias::Left);
        let mut traversal = Self { snapshot, cursor, include_ignored, include_files, include_dirs };
        if traversal.end_offset() == traversal.start_offset() {
            traversal.next();
        }
        traversal
    }

    fn advance(&mut self) -> bool {
        self.advance_by(1)
    }

    pub fn advance_by(&mut self, count: usize) -> bool {
        self.cursor.seek_forward(
            &TraversalTarget::Count {
                count: self.end_offset() + count,
                include_dirs: self.include_dirs,
                include_files: self.include_files,
                include_ignored: self.include_ignored,
            },
            Bias::Left,
        )
    }

    pub fn advance_to_sibling(&mut self) -> bool {
        while let Some(entry) = self.cursor.item() {
            self.cursor.seek_forward(&TraversalTarget::successor(&entry.path), Bias::Left);
            if let Some(entry) = self.cursor.item()
                && (self.include_files || !entry.is_file())
                && (self.include_dirs || !entry.is_dir())
                && (self.include_ignored || !entry.is_ignored || entry.is_always_included)
            {
                return true;
            }
        }
        false
    }

    pub fn entry(&self) -> Option<&'a Entry> {
        self.cursor.item()
    }

    pub const fn snapshot(&self) -> &'a Snapshot {
        self.snapshot
    }

    const fn start_offset(&self) -> usize {
        self.cursor.start().count(self.include_files, self.include_dirs, self.include_ignored)
    }

    fn end_offset(&self) -> usize {
        self.cursor.end().count(self.include_files, self.include_dirs, self.include_ignored)
    }
}

impl<'a> Iterator for Traversal<'a> {
    type Item = &'a Entry;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(item) = self.entry() {
            self.advance();
            Some(item)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum PathTarget<'a> {
    Path(&'a RelPath),
    Successor(&'a RelPath),
}

impl PathTarget<'_> {
    fn cmp_path(&self, other: &RelPath) -> Ordering {
        match self {
            PathTarget::Path(path) => path.cmp(&other),
            PathTarget::Successor(path) => {
                if other.starts_with(path) {
                    Ordering::Greater
                } else {
                    Ordering::Equal
                }
            }
        }
    }
}

impl<'a, S: Summary> SeekTarget<'a, PathSummary<S>, PathProgress<'a>> for PathTarget<'_> {
    fn cmp(&self, cursor_location: &PathProgress<'a>, _: S::Context<'_>) -> Ordering {
        self.cmp_path(cursor_location.max_path)
    }
}

impl<'a, S: Summary> SeekTarget<'a, PathSummary<S>, TraversalProgress<'a>> for PathTarget<'_> {
    fn cmp(&self, cursor_location: &TraversalProgress<'a>, _: S::Context<'_>) -> Ordering {
        self.cmp_path(cursor_location.max_path)
    }
}

#[derive(Debug)]
enum TraversalTarget<'a> {
    Path(PathTarget<'a>),
    Count { count: usize, include_files: bool, include_ignored: bool, include_dirs: bool },
}

impl<'a> TraversalTarget<'a> {
    const fn path(path: &'a RelPath) -> Self {
        Self::Path(PathTarget::Path(path))
    }

    const fn successor(path: &'a RelPath) -> Self {
        Self::Path(PathTarget::Successor(path))
    }

    fn cmp_progress(&self, progress: &TraversalProgress) -> Ordering {
        match self {
            TraversalTarget::Path(path) => path.cmp_path(progress.max_path),
            TraversalTarget::Count { count, include_files, include_dirs, include_ignored } => {
                Ord::cmp(count, &progress.count(*include_files, *include_dirs, *include_ignored))
            }
        }
    }
}

impl<'a> SeekTarget<'a, EntrySummary, TraversalProgress<'a>> for TraversalTarget<'_> {
    fn cmp(&self, cursor_location: &TraversalProgress<'a>, (): ()) -> Ordering {
        self.cmp_progress(cursor_location)
    }
}

impl<'a> SeekTarget<'a, PathSummary<sum_tree::NoSummary>, TraversalProgress<'a>> for TraversalTarget<'_> {
    fn cmp(&self, cursor_location: &TraversalProgress<'a>, (): ()) -> Ordering {
        self.cmp_progress(cursor_location)
    }
}

#[derive(Clone, Copy)]
struct ChildEntriesOptions {
    include_files: bool,
    include_dirs: bool,
    include_ignored: bool,
}

pub struct ChildEntriesIter<'a> {
    parent_path: &'a RelPath,
    traversal: Traversal<'a>,
}

impl<'a> Iterator for ChildEntriesIter<'a> {
    type Item = &'a Entry;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(item) = self.traversal.entry()
            && item.path.starts_with(self.parent_path)
        {
            self.traversal.advance_to_sibling();
            return Some(item);
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProjectEntryId(usize);

impl ProjectEntryId {
    pub const MAX: Self = Self(usize::MAX);

    fn new(counter: &AtomicUsize) -> Self {
        Self(counter.fetch_add(1, SeqCst))
    }

    pub const fn from_usize(id: usize) -> Self {
        ProjectEntryId(id)
    }

    pub const fn to_usize(self) -> usize {
        self.0
    }
}

fn parse_gitfile(content: &str) -> Result<&Path, Exception> {
    let path =
        content.strip_prefix("gitdir:").ok_or_else(|| exception!(format!("parsing gitfile content {content:?}")))?;
    Ok(Path::new(path.trim()))
}

fn resolve_gitfile_path(dot_git_abs_path: &Path, gitfile_path: &Path) -> PathBuf {
    if gitfile_path.is_absolute() {
        gitfile_path.into()
    } else {
        dot_git_abs_path.parent().unwrap_or_else(|| Path::new("")).join(gitfile_path)
    }
}

fn resolve_commondir_path(repository_dir_abs_path: &Path, commondir_path: &str) -> PathBuf {
    let commondir_path = Path::new(commondir_path.trim());
    if commondir_path.is_absolute() { commondir_path.into() } else { repository_dir_abs_path.join(commondir_path) }
}

async fn discover_root_repo_metadata(root_abs_path: &Path, fs: &Fs) -> Option<(Arc<Path>, bool)> {
    let root_dot_git = root_abs_path.join(DOT_GIT);
    if !fs.metadata(&root_dot_git).await.is_ok_and(|m| m.is_some()) {
        return None;
    }
    let dot_git_path: Arc<Path> = root_dot_git.into();
    let (repository_dir, common_dir) = discover_git_paths(&dot_git_path, fs).await;
    let is_linked_worktree = repository_dir != common_dir;
    Some((common_dir, is_linked_worktree))
}

async fn discover_git_paths(dot_git_abs_path: &Arc<Path>, fs: &Fs) -> (Arc<Path>, Arc<Path>) {
    let mut repository_dir_abs_path = Arc::clone(dot_git_abs_path);
    let mut common_dir_abs_path = Arc::clone(dot_git_abs_path);

    if let Some(path) =
        fs.load_regular_file(dot_git_abs_path).await.ok().as_ref().and_then(|contents| match parse_gitfile(contents) {
            Ok(path) => Some(path),
            Err(error) => {
                log::error!("{error:#}");
                None
            }
        })
    {
        let path = resolve_gitfile_path(dot_git_abs_path, path);
        let canonical_path = match fs.canonicalize(&path).await {
            Ok(path) => Some(path),
            Err(error) => {
                log::error!("{error:#}");
                None
            }
        };
        if let Some(path) = canonical_path {
            repository_dir_abs_path = Path::new(&path).into();
            common_dir_abs_path = Arc::clone(&repository_dir_abs_path);

            if let Ok(commondir_contents) = fs.load_regular_file(&path.join("commondir")).await {
                match fs.canonicalize(&resolve_commondir_path(&path, &commondir_contents)).await {
                    Ok(commondir_path) => common_dir_abs_path = commondir_path.as_path().into(),
                    Err(error) => log::error!("{error:#}"),
                }
            }
        }
    }
    (repository_dir_abs_path, common_dir_abs_path)
}

struct NullWatcher;

impl Watcher for NullWatcher {
    fn add(&self, _path: &Path) -> Result<(), Exception> {
        Ok(())
    }

    fn remove(&self, _path: &Path) -> Result<(), Exception> {
        Ok(())
    }
}

const STREAM_BLOCK_BYTES: usize = 1024 * 1024;

/// Returns the rope with normalized line endings and the [`LineEnding`] detected before normalizing.
async fn decode_file_text_to_rope(fs: &Fs, abs_path: &Path) -> Result<(Rope, LineEnding), Exception> {
    let mut file =
        fs.open_sync(abs_path).map_err(|error| exception!(format!("opening file {abs_path:?}"), source = error))?;

    let (prefix, reached_eof) = read_byte_header(&mut file)
        .map_err(|error| exception!(format!("reading bytes of the file {abs_path:?}"), source = error))?;
    let (bom_encoding, byte_content) = decode_byte_header(&prefix);
    if !(byte_content != ByteContent::Binary) {
        return Err(exception!("Binary files are not supported"));
    }

    if bom_encoding.is_none()
        && byte_content == ByteContent::Unknown
        && let Some(decoded) = stream_utf8_into_rope(&mut file, prefix, reached_eof, abs_path, true).await?
    {
        return Ok(decoded);
    }

    file.rewind()?;
    let encoding = if let Some(encoding) = bom_encoding.or_else(|| byte_content.encoding()) {
        encoding
    } else {
        let encoding = detect_encoding(&mut file).await?;
        file.rewind()?;
        encoding
    };
    let mut reader = DecodingReader::new(&mut file, encoding);
    stream_utf8_into_rope(&mut reader, Vec::new(), false, abs_path, false)
        .await?
        .ok_or_else(|| exception!(format!("decoding the file {abs_path:?}")))
}

/// `None` if the file isn't plain UTF-8, so the caller re-reads it slowly; `prefix` is what encoding
/// detection already consumed.
async fn stream_utf8_into_rope(
    file: &mut (dyn Read + Send),
    prefix: Vec<u8>,
    reached_eof: bool,
    abs_path: &Path,
    reject_escape_sequences: bool,
) -> Result<Option<(Rope, LineEnding)>, Exception> {
    let mut rope = Rope::new();
    let mut line_ending = None;
    let mut scratch = String::new();
    let mut pending = prefix;
    let mut buf = vec![0_u8; STREAM_BLOCK_BYTES];
    let mut eof = reached_eof;

    loop {
        // Fill a whole block before decoding.
        while !eof && pending.len() < STREAM_BLOCK_BYTES {
            let n = file
                .read(&mut buf)
                .map_err(|error| exception!(format!("reading bytes of the file {abs_path:?}"), source = error))?;
            if n == 0 {
                eof = true;
            } else {
                pending.extend_from_slice(&buf[..n]);
            }
        }

        // Decode as much of `pending` as forms complete UTF-8.
        let valid_len = match str::from_utf8(&pending) {
            Ok(_) => pending.len(),
            // A multi-byte character straddling the block boundary; the rest of
            // it arrives with the next block.
            Err(e) if e.error_len().is_none() && !eof => e.valid_up_to(),
            // Genuinely not UTF-8, or truncated at EOF: fall back.
            Err(_) => return Ok(None),
        };

        // Hold back a trailing carriage return until we know what follows it.
        let emit_len = if !eof && valid_len > 0 && pending[valid_len - 1] == b'\r' { valid_len - 1 } else { valid_len };

        let text = str::from_utf8(&pending[..emit_len]).expect("a prefix of validated UTF-8 is itself valid UTF-8");

        // ISO-2022-JP and friends are valid UTF-8 but carry escape sequences, so
        // they need the full-file encoding detector rather than this fast path.
        if reject_escape_sequences && text.contains('\x1b') {
            return Ok(None);
        }

        // `LineEnding::detect` only inspects the first 1000 bytes, so the first
        // block gives the same answer the whole file would.
        if line_ending.is_none() && !text.is_empty() {
            line_ending = Some(LineEnding::detect(text));
        }

        push_normalized(&mut rope, text, &mut scratch);
        pending.drain(..emit_len);

        if eof {
            break;
        }

        yield_now().await;
    }

    // At EOF everything should have been consumed. Anything left over is a
    // truncated multi-byte sequence, which means this is not valid UTF-8.
    if !pending.is_empty() {
        return Ok(None);
    }

    Ok(Some((rope, line_ending.unwrap_or_default())))
}

/// Appends `text` to `rope`, rewriting CRLF and lone CR as LF, matching
/// [`LineEnding::normalize`]. `scratch` is reused across calls.
fn push_normalized(rope: &mut Rope, text: &str, scratch: &mut String) {
    if !text.contains('\r') {
        rope.push(text);
        return;
    }

    scratch.clear();
    scratch.reserve(text.len());
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut ix = 0;
    while ix < bytes.len() {
        if bytes[ix] == b'\r' {
            scratch.push_str(&text[start..ix]);
            scratch.push('\n');
            ix += if bytes.get(ix + 1) == Some(&b'\n') { 2 } else { 1 };
            start = ix;
        } else {
            ix += 1;
        }
    }
    scratch.push_str(&text[start..]);
    rope.push(scratch);
}

/// The rebase state directory itself appearing or disappearing starts or ends
/// a rebase, unlike the bookkeeping written inside it.
fn is_rebase_state_dir(path_in_git_dir: &Path) -> bool {
    path_in_git_dir == Path::new(REBASE_MERGE_DIR) || path_in_git_dir == Path::new(REBASE_APPLY_DIR)
}

#[cfg(test)]
mod tests {
    use std::thread;

    use gpui::PlatformDispatcher;
    use gpui::RunnableVariant;
    use gpui::block_on;

    use super::*;

    #[test]
    fn removed_entries_is_empty_until_both_generations_drain() {
        let entry = Entry {
            id: ProjectEntryId::from_usize(1),
            kind: EntryKind::File,
            path: RelPath::new("a".as_ref()).unwrap().into_owned().into(),
            inode: 7,
            mtime: None,
            size: 0,
            canonical_path: None,
            is_ignored: false,
            is_hidden: false,
            is_always_included: false,
            is_external: false,
            char_bag: CharBag::default(),
            is_fifo: false,
            is_writable: true,
        };
        let mut removed = RemovedEntries::default();
        assert!(removed.is_empty());
        removed.insert(&entry);
        assert!(!removed.is_empty());
        drop(removed.rotate());
        assert!(!removed.is_empty());
        drop(removed.rotate());
        assert!(removed.is_empty());
    }

    #[test]
    fn is_rebase_state_dir_works() {
        assert!(is_rebase_state_dir(Path::new("rebase-merge")));
        assert!(is_rebase_state_dir(Path::new("rebase-apply")));
        assert!(!is_rebase_state_dir(Path::new("rebase-merge/done")));
        assert!(!is_rebase_state_dir(Path::new("objects")));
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

    /// Loads `bytes` as a file, saves the decoded text back and returns what landed on disk.
    fn load_then_save(name: &str, bytes: &[u8]) -> (String, LineEnding, Vec<u8>) {
        let fs = Fs::new(BackgroundExecutor::new(Arc::new(ThreadDispatcher)));
        let path = std::env::temp_dir().join(format!("worktree_decode_{name}_{}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let (rope, line_ending) = block_on(decode_file_text_to_rope(&fs, &path)).unwrap();
        block_on(fs.save(&path, &rope, line_ending)).unwrap();
        let saved = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        (rope.to_string(), line_ending, saved)
    }

    #[test]
    fn decode_file_text_to_rope_keeps_plain_utf8() {
        let (text, line_ending, saved) = load_then_save("utf8", "héllo\nwörld\n".as_bytes());
        assert_eq!(text, "héllo\nwörld\n");
        assert_eq!(line_ending, LineEnding::Unix);
        assert_eq!(saved, "héllo\nwörld\n".as_bytes());
    }

    #[test]
    fn utf8_bom_is_dropped_on_save() {
        let (text, _, saved) = load_then_save("utf8_bom", b"\xEF\xBB\xBFhello\n");
        assert_eq!(text, "hello\n");
        assert_eq!(saved, b"hello\n");
    }

    #[test]
    fn utf16_is_saved_as_utf8() {
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend("héllo\r\nwörld\r\n".encode_utf16().flat_map(u16::to_le_bytes));
        let (text, line_ending, saved) = load_then_save("utf16", &bytes);
        assert_eq!(text, "héllo\nwörld\n");
        assert_eq!(line_ending, LineEnding::Windows);
        assert_eq!(saved, "héllo\r\nwörld\r\n".as_bytes());
    }

    #[test]
    fn decode_file_text_to_rope_rejects_binary() {
        let fs = Fs::new(BackgroundExecutor::new(Arc::new(ThreadDispatcher)));
        let path = std::env::temp_dir().join(format!("worktree_decode_binary_{}", std::process::id()));
        std::fs::write(&path, b"\x89PNG\r\n\x1a\n\0\0\0\0").unwrap();
        let result = block_on(decode_file_text_to_rope(&fs, &path));
        std::fs::remove_file(&path).unwrap();
        result.unwrap_err();
    }

    fn test_fs() -> Arc<Fs> {
        Fs::new(BackgroundExecutor::new(Arc::new(ThreadDispatcher)))
    }

    /// A fresh directory for one test; canonical, as the scanner compares it with event paths.
    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("worktree_{name}_{}", std::process::id()));
        if root.exists() {
            std::fs::remove_dir_all(&root).unwrap();
        }
        std::fs::create_dir_all(&root).unwrap();
        std::fs::canonicalize(&root).unwrap()
    }

    fn write_file(root: &Path, path: &str, contents: &str) {
        let abs_path = root.join(path);
        std::fs::create_dir_all(abs_path.parent().unwrap()).unwrap();
        std::fs::write(abs_path, contents).unwrap();
    }

    fn rel(path: &str) -> Arc<RelPath> {
        RelPath::new(Path::new(path)).unwrap().into_arc()
    }

    fn test_entry(path: &str, kind: EntryKind, id: usize, inode: u64) -> Entry {
        Entry {
            id: ProjectEntryId::from_usize(id),
            kind,
            path: rel(path),
            inode,
            mtime: None,
            size: 0,
            canonical_path: None,
            is_ignored: false,
            is_hidden: false,
            is_always_included: false,
            is_external: false,
            char_bag: CharBag::default(),
            is_fifo: false,
            is_writable: true,
        }
    }

    fn test_state(root: &Path) -> BackgroundScannerState {
        let snapshot = LocalSnapshot {
            snapshot: Snapshot::new(WorktreeId::from_usize(1), RelPath::empty_arc(), root.into()),
            global_gitignore: None,
            repo_exclude_by_work_dir_abs_path: FxHashMap::default(),
            ignores_by_parent_abs_path: FxHashMap::default(),
            git_repositories: TreeMap::default(),
            root_file_handle: None,
            external_canonical_to_relative: BTreeMap::default(),
        };
        BackgroundScannerState {
            prev_snapshot: snapshot.snapshot.clone(),
            snapshot,
            symlink_paths_by_target: FxHashMap::default(),
            scanned_dirs: FxHashSet::default(),
            watched_dir_abs_paths_by_entry_id: FxHashMap::default(),
            path_prefixes_to_scan: FxHashSet::default(),
            paths_to_scan: FxHashSet::default(),
            removed_entries: RemovedEntries::default(),
            changed_paths: Vec::new(),
            scanning_enabled: true,
        }
    }

    /// A scanner over `root` with only the root entry loaded; the channel ends it would stop without are kept open.
    struct TestScanner {
        scanner: BackgroundScanner,
        root: PathBuf,
        _status_updates_rx: mpsc::UnboundedReceiver<ScanState>,
        scan_requests_tx: Sender<ScanRequest>,
        _path_prefixes_to_scan_tx: Sender<PathPrefixScanRequest>,
    }

    impl TestScanner {
        fn new(root: PathBuf) -> Self {
            let executor = BackgroundExecutor::new(Arc::new(ThreadDispatcher));
            let fs = Fs::new(executor.clone());
            let next_entry_id = Arc::new(AtomicUsize::new(1));
            let mut state = test_state(&root);
            let metadata = block_on(fs.metadata(&root)).unwrap().unwrap();
            let root_entry = Entry::new(
                RelPath::empty_arc(),
                &metadata,
                ProjectEntryId::new(&next_entry_id),
                state.snapshot.root_char_bag,
                None,
            );
            state.snapshot.insert_entry(root_entry, None);

            let (status_updates_tx, status_updates_rx) = mpsc::unbounded();
            let (scan_requests_tx, scan_requests_rx) = async_channel::unbounded();
            let (path_prefixes_to_scan_tx, path_prefixes_to_scan_rx) = async_channel::unbounded();
            let scanner = BackgroundScanner {
                state: Mutex::new(state),
                fs,
                fs_case_sensitive: true,
                status_updates_tx,
                executor,
                scan_requests_rx,
                deferred_rescan: Mutex::new(None),
                path_prefixes_to_scan_rx,
                next_entry_id,
                phase: BackgroundScannerPhase::Events,
                watcher: Arc::new(NullWatcher),
                settings: WorktreeSettings::get().clone(),
                track_git_repositories: true,
                is_single_file: false,
            };
            Self {
                scanner,
                root,
                _status_updates_rx: status_updates_rx,
                scan_requests_tx,
                _path_prefixes_to_scan_tx: path_prefixes_to_scan_tx,
            }
        }

        /// Reports a change at `path` (relative to the root) and waits for the scanner to settle.
        fn change(&self, path: &str) {
            let event = PathEvent { path: self.root.join(path), kind: Some(PathEventKind::Changed) };
            block_on(self.scanner.process_events(vec![event]));
        }

        fn entry(&self, path: &str) -> Option<Entry> {
            self.scanner.state.lock().snapshot.entry_for_path(&rel(path)).cloned()
        }

        fn repository_count(&self) -> usize {
            self.scanner.state.lock().snapshot.git_repositories.values().count()
        }
    }

    /// A repository whose `.gitignore` hides `target`.
    fn scanned_repository(name: &str) -> TestScanner {
        let root = temp_root(name);
        write_file(&root, ".git/HEAD", "ref: refs/heads/main\n");
        write_file(&root, ".gitignore", "target\n");
        write_file(&root, "src/main.rs", "fn main() {}\n");
        write_file(&root, "target/out.txt", "built\n");
        let scanner = TestScanner::new(root);
        scanner.change("");
        scanner
    }

    #[test]
    fn find_ancestor_repos_stops_at_the_repository_containing_the_root() {
        let fs = test_fs();
        let root = temp_root("ancestor_repos");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("a/.git")).unwrap();
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        let nested = root.join("a");
        let path = root.join("a/b");

        // The nested repository is the nearest root, but the walk goes on to the one holding the worktree.
        let repos = block_on(find_ancestor_repos(&path, &root, &fs));
        assert_eq!(repos.repo_root.as_deref(), Some(nested.as_path()));
        assert_eq!(repos.ancestor_count, 3);

        let repos = block_on(find_ancestor_repos(&path, &nested, &fs));
        assert_eq!(repos.repo_root.as_deref(), Some(nested.as_path()));
        assert_eq!(repos.ancestor_count, 2);

        std::fs::remove_dir_all(root.join(".git")).unwrap();
        std::fs::remove_dir_all(root.join("a/.git")).unwrap();
        let repos = block_on(find_ancestor_repos(&path, &root, &fs));
        assert_eq!(repos.repo_root, None);
        assert_eq!(repos.ancestor_count, path.ancestors().count());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ignore_stack_for_abs_path_uses_the_ancestors_that_were_read() {
        let fs = test_fs();
        let root = temp_root("ignore_stack");
        write_file(&root, ".gitignore", "*.log\n");
        let ignore = block_on(build_gitignore(&root.join(".gitignore"), &fs)).unwrap();
        let mut state = test_state(&root);
        state.snapshot.ignores_by_parent_abs_path.insert(root.as_path().into(), (Arc::new(ignore), false));
        let file = root.join("a.log");

        let repos = AncestorRepos { repo_root: Some(root.as_path().into()), ancestor_count: 2 };
        let stack = state.snapshot.ignore_stack_for_abs_path(&file, false, &repos);
        assert!(stack.is_abs_path_ignored(&file, false));

        let repos = AncestorRepos { repo_root: Some(root.as_path().into()), ancestor_count: 2 };
        let stack = state.snapshot.ignore_stack_for_abs_path(&root.join("a.txt"), false, &repos);
        assert_eq!(stack.repo_root.as_deref(), Some(root.as_path()));
        assert!(!stack.is_abs_path_ignored(&root.join("a.txt"), false));

        // The parent was not read, so its gitignore is not part of the stack.
        let repos = AncestorRepos { repo_root: None, ancestor_count: 1 };
        let stack = state.snapshot.ignore_stack_for_abs_path(&file, false, &repos);
        assert_eq!(stack.repo_root, None);
        assert!(!stack.is_abs_path_ignored(&file, false));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn load_entry_gitignore_reads_only_gitignore_files() {
        let fs = test_fs();
        let root = temp_root("entry_gitignore");
        write_file(&root, ".gitignore", "*.log\n");
        write_file(&root, "notes", "*.log\n");
        let gitignore = root.join(".gitignore");

        let ignore = block_on(load_entry_gitignore(&rel(".gitignore"), true, &gitignore, &fs)).unwrap();
        assert!(ignore.matched("a.log", false).is_ignore());
        assert!(block_on(load_entry_gitignore(&rel(".gitignore"), false, &gitignore, &fs)).is_none());
        assert!(block_on(load_entry_gitignore(&rel("notes"), true, &root.join("notes"), &fs)).is_none());
        assert!(
            block_on(load_entry_gitignore(&rel("sub/.gitignore"), true, &root.join("sub/.gitignore"), &fs)).is_none()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn insert_entry_records_the_gitignore_it_is_given() {
        let fs = test_fs();
        let root = temp_root("insert_entry");
        write_file(&root, "sub/.gitignore", "*.log\n");
        let ignore = block_on(build_gitignore(&root.join("sub/.gitignore"), &fs)).unwrap();
        let mut state = test_state(&root);

        state.snapshot.insert_entry(test_entry("a", EntryKind::File, 1, 1), None);
        assert!(state.snapshot.ignores_by_parent_abs_path.is_empty());

        state.snapshot.insert_entry(test_entry("sub/.gitignore", EntryKind::File, 2, 2), Some(ignore));
        let (_, needs_update) = &state.snapshot.ignores_by_parent_abs_path[root.join("sub").as_path()];
        assert!(needs_update);
        assert_eq!(state.snapshot.entry_for_path(&rel("sub/.gitignore")).unwrap().id, ProjectEntryId::from_usize(2));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn work_directory_for_dot_git_skips_the_root_and_nested_git_dirs() {
        assert_eq!(work_directory_for_dot_git(&rel(".git")), Some(RelPath::empty_arc()));
        assert_eq!(work_directory_for_dot_git(&rel("a/b/.git")), Some(rel("a/b")));
        assert_eq!(work_directory_for_dot_git(RelPath::empty()), None);
        assert_eq!(work_directory_for_dot_git(&rel(".git/modules/a/.git")), None);
    }

    #[test]
    fn insert_git_repository_needs_an_indexed_work_directory() {
        let fs = test_fs();
        let root = temp_root("insert_repository");
        std::fs::create_dir_all(root.join("a/.git")).unwrap();
        let dot_git: Arc<Path> = root.join("a/.git").into();
        let discover = || {
            let work_directory = WorkDirectory::InProject { relative_path: rel("a") };
            block_on(discover_repository(work_directory, Arc::clone(&dot_git), &fs, &NullWatcher))
        };
        let repository = discover();
        assert_eq!(repository.repository_dir_abs_path, dot_git);
        assert_eq!(repository.common_dir_abs_path, dot_git);

        let mut state = test_state(&root);
        state.insert_git_repository(repository).unwrap_err();
        assert_eq!(state.snapshot.git_repositories.values().count(), 0);

        let work_directory_id = ProjectEntryId::from_usize(3);
        state.snapshot.insert_entry(test_entry("a", EntryKind::Dir, 3, 3), None);
        state.insert_git_repository(discover()).unwrap();
        let repository = state.snapshot.git_repositories.get(&work_directory_id).unwrap();
        assert_eq!(repository.work_directory_abs_path.as_ref(), root.join("a"));
        assert_eq!(repository.git_dir_scan_id, 0);

        // Inserting again keeps the scan id that marks the last git change.
        state.snapshot.git_repositories.update(&work_directory_id, |repository| repository.git_dir_scan_id = 5);
        state.insert_git_repository(discover()).unwrap();
        assert_eq!(state.snapshot.git_repositories.get(&work_directory_id).unwrap().git_dir_scan_id, 5);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn enqueue_scan_dir_skips_a_dir_that_is_its_own_ancestor() {
        let mut state = test_state(Path::new("/root"));
        state.snapshot.insert_entry(test_entry("a", EntryKind::Dir, 1, 10), None);
        let (scan_job_tx, scan_job_rx) = async_channel::unbounded();

        let dir = test_entry("a/b", EntryKind::PendingDir, 2, 11);
        state.enqueue_scan_dir(Path::new("/root/a/b").into(), &dir, IgnoreStack::all(), &scan_job_tx);
        let job = scan_job_rx.try_recv().unwrap();
        assert_eq!(job.path, rel("a/b"));
        assert!(job.ignore_stack.is_abs_path_ignored(Path::new("/root/a/b/c"), false));
        assert!(job.ancestor_inodes.contains(&10) && job.ancestor_inodes.contains(&11));

        // A symlink back to an ancestor has that ancestor's inode.
        let cycle = test_entry("a/loop", EntryKind::PendingDir, 3, 10);
        state.enqueue_scan_dir(Path::new("/root/a/loop").into(), &cycle, IgnoreStack::none(), &scan_job_tx);
        scan_job_rx.try_recv().unwrap_err();
    }

    #[test]
    fn process_events_scans_the_tree_and_applies_gitignore() {
        let scanner = scanned_repository("scan_tree");

        assert!(!scanner.entry("src/main.rs").unwrap().is_ignored);
        assert!(scanner.entry(".gitignore").is_some());
        let target = scanner.entry("target").unwrap();
        assert!(target.is_ignored);
        assert_eq!(target.kind, EntryKind::UnloadedDir);
        assert!(scanner.entry("target/out.txt").is_none());
        // `.git` is excluded from the tree but still registers its repository.
        assert!(scanner.entry(".git").is_none());
        {
            let state = scanner.scanner.state.lock();
            let repository = state.snapshot.git_repositories.values().next().unwrap();
            assert_eq!(repository.work_directory_abs_path.as_ref(), scanner.root);
            assert_eq!(repository.dot_git_abs_path.as_ref(), scanner.root.join(".git"));
        }
        assert_eq!(scanner.repository_count(), 1);

        // A new file shows up through its own event, without rescanning the root.
        write_file(&scanner.root, "src/lib.rs", "");
        scanner.change("src/lib.rs");
        assert!(scanner.entry("src/lib.rs").is_some());
        std::fs::remove_file(scanner.root.join("src/lib.rs")).unwrap();
        scanner.change("src/lib.rs");
        assert!(scanner.entry("src/lib.rs").is_none());
        std::fs::remove_dir_all(&scanner.root).unwrap();
    }

    fn scan_request(paths: &[&str], rescan: bool) -> (ScanRequest, oneshot::Receiver<()>) {
        let (done_tx, done_rx) = oneshot::channel();
        let relative_paths = paths.iter().map(|path| rel(path)).collect();
        (ScanRequest { relative_paths, rescan, done: smallvec![done_tx] }, done_rx)
    }

    #[test]
    fn scan_request_merge_keeps_paths_rescan_and_barriers() {
        let (mut request, _first_done) = scan_request(&["a"], false);
        let (other, _second_done) = scan_request(&["b"], true);
        request.merge(other);
        assert_eq!(request.relative_paths, vec![rel("a"), rel("b")]);
        assert!(request.rescan);
        assert_eq!(request.done.len(), 2);
    }

    #[test]
    fn serve_scan_requests_during_refreshes_paths_and_defers_a_rescan() {
        let scanner = scanned_repository("serve_requests");
        write_file(&scanner.root, "src/lib.rs", "");
        let (refresh, _refresh_done) = scan_request(&["src/lib.rs"], false);
        let (rescan, mut rescan_done) = scan_request(&[], true);

        block_on(scanner.scanner.serve_scan_requests_during(async {
            scanner.scan_requests_tx.send(refresh).await.unwrap();
            // The refresh is served while the workers are still running.
            while scanner.entry("src/lib.rs").is_none() {
                scanner.scanner.executor.timer(Duration::from_millis(1)).await;
            }
            scanner.scan_requests_tx.send(rescan).await.unwrap();
        }));

        assert!(scanner.entry("src/lib.rs").is_some());
        // The rescan was acknowledged by nobody: its barrier is still held for the main loop.
        assert_eq!(rescan_done.try_recv(), Ok(None));
        let request = block_on(scanner.scanner.next_scan_request()).unwrap();
        assert!(request.rescan);
        assert!(scanner.scanner.deferred_rescan.lock().is_none());
        std::fs::remove_dir_all(&scanner.root).unwrap();
    }

    #[test]
    fn defer_rescan_merges_into_the_pending_one() {
        let scanner = TestScanner::new(temp_root("defer_rescan"));
        let (first, _first_done) = scan_request(&["a"], true);
        let (second, _second_done) = scan_request(&["b"], true);
        scanner.scanner.defer_rescan(first);
        scanner.scanner.defer_rescan(second);
        let deferred = scanner.scanner.deferred_rescan.lock().take().unwrap();
        assert_eq!(deferred.relative_paths, vec![rel("a"), rel("b")]);
        assert_eq!(deferred.done.len(), 2);
        std::fs::remove_dir_all(&scanner.root).unwrap();
    }

    #[test]
    fn next_scan_request_merges_everything_queued() {
        let scanner = TestScanner::new(temp_root("next_scan_request"));
        let (first, _first_done) = scan_request(&["a"], false);
        let (second, _second_done) = scan_request(&["b"], true);
        scanner.scan_requests_tx.try_send(first).unwrap();
        scanner.scan_requests_tx.try_send(second).unwrap();
        let request = block_on(scanner.scanner.next_scan_request()).unwrap();
        assert_eq!(request.relative_paths, vec![rel("a"), rel("b")]);
        assert!(request.rescan);
        std::fs::remove_dir_all(&scanner.root).unwrap();
    }

    #[test]
    fn scan_dirs_leaves_a_rescan_request_for_the_main_loop() {
        let scanner = scanned_repository("scan_dirs_rescan");
        let (rescan, mut rescan_done) = scan_request(&[], true);
        scanner.scan_requests_tx.try_send(rescan).unwrap();
        scanner.change("src/main.rs");
        assert!(scanner.scanner.deferred_rescan.lock().is_some());
        assert_eq!(rescan_done.try_recv(), Ok(None));
        assert!(block_on(scanner.scanner.next_scan_request()).unwrap().rescan);
        std::fs::remove_dir_all(&scanner.root).unwrap();
    }

    #[test]
    fn forcibly_load_paths_scans_the_unloaded_ancestor() {
        let scanner = scanned_repository("force_load");

        assert!(block_on(scanner.scanner.forcibly_load_paths(&[rel("target/out.txt")])));
        assert!(scanner.entry("target/out.txt").unwrap().is_ignored);
        assert_eq!(scanner.entry("target").unwrap().kind, EntryKind::Dir);
        // Nothing is left to load.
        assert!(!block_on(scanner.scanner.forcibly_load_paths(&[rel("target/out.txt")])));
        std::fs::remove_dir_all(&scanner.root).unwrap();
    }

    #[test]
    fn gitignore_change_scans_dirs_that_are_no_longer_ignored() {
        let scanner = scanned_repository("unignore");

        write_file(&scanner.root, ".gitignore", "other\n");
        scanner.change(".gitignore");
        assert!(!scanner.entry("target").unwrap().is_ignored);
        assert!(!scanner.entry("target/out.txt").unwrap().is_ignored);

        write_file(&scanner.root, ".gitignore", "target\n");
        scanner.change(".gitignore");
        assert!(scanner.entry("target").unwrap().is_ignored);
        assert!(scanner.entry("target/out.txt").unwrap().is_ignored);
        std::fs::remove_dir_all(&scanner.root).unwrap();
    }

    #[test]
    fn update_git_repositories_drops_a_repository_once_its_dot_git_is_gone() {
        let scanner = scanned_repository("drop_repository");
        let dot_git = scanner.root.join(".git");
        scanner.scanner.state.lock().snapshot.scan_id += 1;

        let affected = block_on(scanner.scanner.update_git_repositories(vec![dot_git.clone()]));
        assert!(affected.is_empty());
        {
            let state = scanner.scanner.state.lock();
            let repository = state.snapshot.git_repositories.values().next().unwrap();
            assert_eq!(repository.git_dir_scan_id, state.snapshot.scan_id);
        }

        std::fs::remove_dir_all(&dot_git).unwrap();
        let affected = block_on(scanner.scanner.update_git_repositories(vec![dot_git]));
        assert_eq!(affected, [Arc::<Path>::from(scanner.root.as_path())]);
        assert_eq!(scanner.repository_count(), 0);

        // A `.git` that appears later is registered again.
        write_file(&scanner.root, ".git/HEAD", "ref: refs/heads/main\n");
        let affected = block_on(scanner.scanner.update_git_repositories(vec![scanner.root.join(".git")]));
        assert_eq!(affected, [Arc::<Path>::from(scanner.root.as_path())]);
        assert_eq!(scanner.repository_count(), 1);
        std::fs::remove_dir_all(&scanner.root).unwrap();
    }
}
