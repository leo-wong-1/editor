use std::fs as std_fs;

use exception::Exception;
use exception::exception;
use futures::future;
use project::git_store;
pub(crate) mod model;
pub(crate) mod path_list;

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use fs::Fs;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Entity;
use gpui::Global;
use gpui::Task;
use parking_lot::Mutex;
use path::rel_path::RelPath;
use project::Project;
use rustc_hash::FxHashSet;
use serde::Deserialize;
use serde::Serialize;
use time::OffsetDateTime;

use self::model::SerializedWorkspace;
use self::model::SessionWorkspace;
use crate::PathList;
use crate::Workspace;

/// Name of the global file, under the data dir, that lists recent projects,
/// marking the ones open when ed last quit.
const PROJECTS_FILE_NAME: &str = "projects.json";
/// Project-level folder holding per-project state.
const WORKSPACE_STATE_DIR: &str = ".ed";
const WORKSPACE_STATE_FILE: &str = "workspace.json";
const MAX_RECENT_PROJECTS: usize = 100;

/// Where a project lives: its root folders, in the order they were opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectLocation {
    pub(crate) paths: Vec<PathBuf>,
}

impl ProjectLocation {
    pub fn new(paths: &PathList) -> ProjectLocation {
        ProjectLocation { paths: paths.ordered_paths().cloned().collect() }
    }

    fn path_list(&self) -> PathList {
        PathList::new(&self.paths)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProject {
    #[serde(flatten)]
    location: ProjectLocation,
    /// Unix time, in seconds, the project was last opened or focused.
    #[serde(default)]
    opened_at: i64,
    /// Whether the project is open in a window. Kept across quitting so the
    /// next launch can reopen it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    open: bool,
}

/// Contents of `projects.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ProjectsFile {
    /// Most recent first.
    #[serde(default)]
    recent: Vec<RecentProject>,
}

impl ProjectsFile {
    /// Parses `projects.json`, treating unreadable contents as an empty file.
    /// Entries of remote projects, written by older versions, are dropped.
    fn parse(text: &str) -> ProjectsFile {
        #[derive(Default, Deserialize)]
        struct Raw {
            #[serde(default)]
            recent: Vec<serde_json::Value>,
        }
        let raw: Raw = serde_json::from_str(text).unwrap_or_default();
        let recent = raw
            .recent
            .into_iter()
            .filter(|project| project.get("remote").is_none_or(serde_json::Value::is_null))
            .filter_map(|project| serde_json::from_value(project).ok())
            .collect();
        ProjectsFile { recent }
    }

    /// Keeps the open flag; returns whether the order changed, i.e. the file needs rewriting.
    fn record_recent(&mut self, location: ProjectLocation, now: i64) -> bool {
        if location.paths.is_empty() {
            return false;
        }
        let existing = self.recent.iter().position(|project| project.location == location);
        if existing == Some(0) {
            self.recent[0].opened_at = now;
            return false;
        }
        let mut project = match existing {
            Some(index) => self.recent.remove(index),
            None => RecentProject { location, opened_at: 0, open: false },
        };
        project.opened_at = now;
        self.recent.insert(0, project);
        self.recent.truncate(MAX_RECENT_PROJECTS);
        true
    }

    /// Drops every recent entry `remove` matches. Returns whether any was dropped.
    fn remove_recent(&mut self, mut remove: impl FnMut(&ProjectLocation) -> bool) -> bool {
        let len = self.recent.len();
        self.recent.retain(|project| !remove(&project.location));
        self.recent.len() != len
    }

    /// Marks exactly the recent entries in `open` as open. Returns whether
    /// any flag changed.
    fn set_open(&mut self, open: &[ProjectLocation]) -> bool {
        let mut changed = false;
        for project in &mut self.recent {
            let is_open = open.contains(&project.location);
            changed |= project.open != is_open;
            project.open = is_open;
        }
        changed
    }

    /// Locations of the projects marked open, most recent first.
    fn open_projects(&self) -> Vec<ProjectLocation> {
        self.recent.iter().filter(|project| project.open).map(|project| project.location.clone()).collect()
    }
}

/// In-memory copy of `projects.json`. The file is cosmetic state, so it is only written when a
/// window closes and on quit, synchronously on the main thread: there is nothing to order.
pub struct ProjectsStore {
    path: PathBuf,
    state: Mutex<ProjectsFile>,
    /// Projects marked open at launch, before restored windows update the flags.
    last_session: Vec<ProjectLocation>,
    /// Whether `state` has changed since it was last written.
    dirty: AtomicBool,
}

struct GlobalProjectsStore(Arc<ProjectsStore>);

impl Global for GlobalProjectsStore {}

impl ProjectsStore {
    fn load(path: PathBuf) -> ProjectsStore {
        let file = std_fs::read_to_string(&path).map_or_default(|text| ProjectsFile::parse(&text));
        ProjectsStore {
            path,
            last_session: file.open_projects(),
            state: Mutex::new(file),
            dirty: AtomicBool::new(false),
        }
    }

    pub fn global(cx: &App) -> Arc<ProjectsStore> {
        Arc::clone(&cx.global::<GlobalProjectsStore>().0)
    }

    pub(crate) fn try_global(cx: &App) -> Option<Arc<ProjectsStore>> {
        cx.try_global::<GlobalProjectsStore>().map(|store| Arc::clone(&store.0))
    }

    pub fn recent(&self) -> Vec<RecentProject> {
        self.state.lock().recent.clone()
    }

    fn last_session(&self) -> Vec<ProjectLocation> {
        self.last_session.clone()
    }

    pub(crate) fn record_recent(&self, location: ProjectLocation) {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        if self.state.lock().record_recent(location, now) {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    fn remove_recent(&self, remove: impl FnMut(&ProjectLocation) -> bool) {
        if self.state.lock().remove_recent(remove) {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    fn set_open(&self, open: &[ProjectLocation]) {
        if self.state.lock().set_open(open) {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    /// Writes the file if anything changed since the last write. Blocks: the file is small.
    fn save(&self) {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let result = (|| {
            let json = serde_json::to_string_pretty(&*self.state.lock())?;
            if let Some(parent) = self.path.parent() {
                std_fs::create_dir_all(parent)?;
            }
            // Renamed into place so a crash mid-write leaves the old file.
            let tmp_path = self.path.with_extension("json.tmp");
            std_fs::write(&tmp_path, json)?;
            std_fs::rename(&tmp_path, &self.path)?;
            Ok::<_, Exception>(())
        })();
        if let Err(error) = result.map_err(|error| exception!(format!("writing {:?}", self.path), source = error)) {
            log::error!("{error:#}");
        }
    }
}

pub(crate) fn init(cx: &mut App) {
    let store = ProjectsStore::load(app_paths::data_dir().join(PROJECTS_FILE_NAME));
    cx.set_global(GlobalProjectsStore(Arc::new(store)));
    track_session(cx);
}

/// Keeps the open flags in `projects.json` matching the open windows. Closing a
/// window clears its project's flag; quitting keeps everything that was open.
fn track_session(cx: &App) {
    cx.observe_new(|_: &mut Workspace, _, cx| {
        sync_open_projects(false, cx);
        cx.on_release(|_, cx| sync_open_projects(true, cx)).detach();
    })
    .detach();

    cx.on_app_quit(|cx| {
        let store = ProjectsStore::global(cx);
        if let Some(open) = open_project_locations(cx) {
            store.set_open(&open);
        }
        store.save();
        future::ready(())
    })
    .detach();
}

/// Updates the open flags on the next tick, once the window opening or closing has settled
/// (callers are mid-update of a workspace). `save` then writes the file, for a closed window.
pub(crate) fn sync_open_projects(save: bool, cx: &App) {
    cx.spawn(async move |cx| {
        cx.update(|cx| {
            let store = ProjectsStore::global(cx);
            if let Some(open) = open_project_locations(cx) {
                store.set_open(&open);
            }
            if save {
                store.save();
            }
        });
    })
    .detach();
}

/// `None` while no workspace window is open, so the last window closing on quit doesn't clear
/// the open flags.
fn open_project_locations(cx: &App) -> Option<Vec<ProjectLocation>> {
    let workspaces = cx
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Workspace>()?.entity(cx).ok())
        .collect::<Vec<_>>();
    if workspaces.is_empty() {
        return None;
    }
    Some(workspaces.iter().filter_map(|workspace| workspace.read(cx).project_location(cx)).collect())
}

/// Projects that were open when ed last quit, in the order to reopen them
/// (most recent last, so it ends up on top).
pub fn last_session_workspaces(cx: &App) -> Vec<SessionWorkspace> {
    let mut session = ProjectsStore::global(cx)
        .last_session()
        .into_iter()
        .map(|location| SessionWorkspace { paths: location.path_list() })
        .collect::<Vec<_>>();
    session.reverse();
    session
}

/// Tabs on these aren't persisted: `.ed` is config, and recording a tab on `workspace.json`
/// would rewrite the file it shows.
pub(crate) fn is_in_workspace_state_dir(path: &RelPath) -> bool {
    path.starts_with(RelPath::from_unix_str(WORKSPACE_STATE_DIR).expect("workspace state dir is a valid relative path"))
}

/// Path of the state file for a project whose first root folder is `root`.
fn workspace_state_path(root: &Path) -> PathBuf {
    root.join(WORKSPACE_STATE_DIR).join(WORKSPACE_STATE_FILE)
}

/// Parses a `workspace.json`, ignoring unreadable contents.
fn parse_workspace_state(text: &str) -> Option<SerializedWorkspace> {
    match serde_json::from_str(text) {
        Ok(state) => Some(state),
        Err(error) => {
            log::error!("{error:#}");
            None
        }
    }
}

pub(crate) async fn load_local_workspace_state(fs: &Fs, root: &Path) -> Option<SerializedWorkspace> {
    let text = fs.load(&workspace_state_path(root)).await.ok()?;
    parse_workspace_state(&text)
}

/// Writes `json` to `.ed/workspace.json` in the project's first root folder.
pub(crate) fn write_workspace_state(
    project: &Entity<Project>,
    root: &Path,
    json: String,
    cx: &App,
) -> Task<Result<(), Exception>> {
    let fs = Arc::clone(project.read(cx).fs());
    let path = workspace_state_path(root);
    cx.background_spawn(async move {
        if let Some(parent) = path.parent() {
            fs.create_dir(parent).await?;
        }
        fs.atomic_write(path, json).await
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentWorkspace {
    pub paths: PathList,
    pub identity_paths: PathList,
    timestamp: OffsetDateTime,
}

async fn all_paths_exist_with_a_directory(paths: &[PathBuf], fs: &Fs) -> bool {
    let mut any_dir = false;
    for path in paths {
        match fs.metadata(path).await.ok().flatten() {
            None => return false,
            Some(meta) => {
                if meta.is_dir {
                    any_dir = true;
                }
            }
        }
    }
    any_dir
}

/// Most recent first; skips local projects whose folders are gone and groups git worktrees
/// under the repository's main worktree.
pub async fn recent_project_workspaces(recent: Vec<RecentProject>, fs: &Fs) -> Vec<RecentWorkspace> {
    let mut result = Vec::new();
    for project in recent {
        let paths = project.location.path_list();
        let timestamp = OffsetDateTime::from_unix_timestamp(project.opened_at).unwrap_or(OffsetDateTime::UNIX_EPOCH);
        if all_paths_exist_with_a_directory(paths.paths(), fs).await {
            let identity_paths = resolve_local_workspace_identity(fs, &paths).await.unwrap_or_else(|| paths.clone());
            result.push(RecentWorkspace { paths, identity_paths, timestamp });
        }
    }
    dedupe_recent_workspaces(result)
}

/// Removes every recent entry grouped with `target`.
pub async fn delete_recent_workspace_group(target: &RecentWorkspace, fs: &Fs, cx: &mut AsyncApp) {
    let store = cx.update(|cx| ProjectsStore::global(cx));
    let mut doomed = Vec::new();
    for workspace in recent_project_workspaces_ungrouped(store.recent(), fs).await {
        if same_group(&workspace, target) {
            doomed.push(ProjectLocation::new(&workspace.paths));
        }
    }
    store.remove_recent(|location| doomed.contains(location));
}

async fn recent_project_workspaces_ungrouped(recent: Vec<RecentProject>, fs: &Fs) -> Vec<RecentWorkspace> {
    let mut result = Vec::new();
    for project in recent {
        let paths = project.location.path_list();
        let identity_paths = resolve_local_workspace_identity(fs, &paths).await.unwrap_or_else(|| paths.clone());
        result.push(RecentWorkspace { paths, identity_paths, timestamp: OffsetDateTime::UNIX_EPOCH });
    }
    result
}

fn same_group(left: &RecentWorkspace, right: &RecentWorkspace) -> bool {
    left.identity_paths == right.identity_paths
}

async fn resolve_local_workspace_identity(fs: &Fs, paths: &PathList) -> Option<PathList> {
    let raw_paths = paths.paths();
    let resolved_paths =
        future::join_all(raw_paths.iter().map(|path| git_store::resolve_git_worktree_to_main_repo(fs, path))).await;

    if resolved_paths.iter().all(Option::is_none) {
        return None;
    }

    let resolved_paths: Vec<PathBuf> = raw_paths
        .iter()
        .zip(resolved_paths.iter())
        .map(|(original, resolved)| resolved.clone().unwrap_or_else(|| original.clone()))
        .collect();
    let resolved_path_refs: Vec<&Path> = resolved_paths.iter().map(PathBuf::as_path).collect();
    Some(PathList::new(&resolved_path_refs))
}

/// Keeps the first, most recent, workspace of each group.
fn dedupe_recent_workspaces(workspaces: impl IntoIterator<Item = RecentWorkspace>) -> Vec<RecentWorkspace> {
    let mut seen = FxHashSet::default();
    workspaces.into_iter().filter(|workspace| seen.insert(workspace.identity_paths.paths().to_vec())).collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use path::rel_path::RelPath;
    use time::OffsetDateTime;

    use super::ProjectLocation;
    use super::ProjectsFile;
    use super::ProjectsStore;
    use super::RecentProject;
    use super::RecentWorkspace;
    use super::dedupe_recent_workspaces;
    use super::is_in_workspace_state_dir;
    use super::workspace_state_path;
    use crate::persistence::path_list::PathList;

    fn local(paths: &[&str]) -> ProjectLocation {
        ProjectLocation { paths: paths.iter().map(PathBuf::from).collect() }
    }

    fn temp_projects_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("workspace_projects_{name}_{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        dir.join("projects.json")
    }

    #[test]
    fn save_writes_only_when_the_store_changed() {
        let path = temp_projects_path("save");
        let store = ProjectsStore::load(path.clone());
        store.save();
        assert!(!path.exists());

        store.record_recent(local(&["/a"]));
        store.record_recent(local(&["/b"]));
        store.set_open(&[local(&["/a"])]);
        store.remove_recent(|location| location == &local(&["/b"]));
        assert!(!path.exists());
        store.save();
        assert!(!path.with_extension("json.tmp").exists());

        let reloaded = ProjectsStore::load(path.clone());
        assert_eq!(reloaded.recent(), store.recent());
        assert_eq!(reloaded.last_session(), [local(&["/a"])]);

        // Unchanged calls leave the file alone.
        std::fs::remove_file(&path).unwrap();
        store.set_open(&[local(&["/a"])]);
        store.remove_recent(|_| false);
        store.save();
        assert!(!path.exists());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn projects_file_parse_ignores_invalid_contents() {
        assert_eq!(ProjectsFile::parse("not json"), ProjectsFile::default());
        assert_eq!(ProjectsFile::parse(r#"{"recent": 3}"#), ProjectsFile::default());
        assert_eq!(ProjectsFile::parse("{}"), ProjectsFile::default());
    }

    #[test]
    fn projects_file_round_trip() {
        let file = ProjectsFile {
            recent: vec![
                RecentProject { location: local(&["/b", "/a"]), opened_at: 7, open: true },
                RecentProject { location: local(&["/srv"]), opened_at: 3, open: false },
            ],
        };
        let json = serde_json::to_string(&file).unwrap();
        assert_eq!(ProjectsFile::parse(&json), file);
    }

    #[test]
    fn record_recent_moves_project_to_front() {
        let mut file = ProjectsFile::default();
        assert!(file.record_recent(local(&["/a"]), 1));
        assert!(file.record_recent(local(&["/b"]), 2));
        // Already first: only the timestamp moves, and nothing needs writing.
        assert!(!file.record_recent(local(&["/b"]), 3));
        assert!(file.record_recent(local(&["/a"]), 4));
        assert!(!file.record_recent(local(&[]), 5));
        assert_eq!(
            file.recent,
            [
                RecentProject { location: local(&["/a"]), opened_at: 4, open: false },
                RecentProject { location: local(&["/b"]), opened_at: 3, open: false }
            ]
        );
    }

    #[test]
    fn projects_file_parse_drops_remote_projects() {
        let json = r#"{"recent": [
            {"paths": ["/srv"], "remote": {"host": "box"}, "opened_at": 2},
            {"paths": ["/a"], "opened_at": 1}
        ]}"#;
        assert_eq!(
            ProjectsFile::parse(json).recent,
            [RecentProject { location: local(&["/a"]), opened_at: 1, open: false }]
        );
    }

    #[test]
    fn record_recent_caps_the_list() {
        let mut file = ProjectsFile::default();
        for index in 0..super::MAX_RECENT_PROJECTS + 5 {
            file.record_recent(local(&[&format!("/{index}")]), i64::try_from(index).unwrap());
        }
        assert_eq!(file.recent.len(), super::MAX_RECENT_PROJECTS);
        assert_eq!(file.recent[0].location, local(&[&format!("/{}", super::MAX_RECENT_PROJECTS + 4)]));
    }

    #[test]
    fn remove_recent() {
        let mut file = ProjectsFile::default();
        file.record_recent(local(&["/a"]), 1);
        file.record_recent(local(&["/b"]), 2);
        assert!(file.remove_recent(|location| location == &local(&["/a"])));
        assert!(!file.remove_recent(|location| location == &local(&["/a"])));
        assert_eq!(file.recent.len(), 1);
    }

    #[test]
    fn record_recent_keeps_open_flag() {
        let mut file = ProjectsFile::default();
        file.record_recent(local(&["/a"]), 1);
        file.record_recent(local(&["/b"]), 2);
        file.set_open(&[local(&["/a"])]);
        assert!(file.record_recent(local(&["/a"]), 3));
        assert_eq!(file.recent[0], RecentProject { location: local(&["/a"]), opened_at: 3, open: true });
    }

    #[test]
    fn set_open_reports_changes() {
        let mut file = ProjectsFile::default();
        file.record_recent(local(&["/a"]), 1);
        file.record_recent(local(&["/b"]), 2);
        assert!(file.set_open(&[local(&["/a"]), local(&["/c"])]));
        assert!(!file.set_open(&[local(&["/a"])]));
        assert_eq!(file.open_projects(), [local(&["/a"])]);
        assert!(file.set_open(&[]));
        assert!(file.open_projects().is_empty());
    }

    #[test]
    fn open_projects_most_recent_first() {
        let mut file = ProjectsFile::default();
        file.record_recent(local(&["/a"]), 1);
        file.record_recent(local(&["/b"]), 2);
        file.record_recent(local(&["/c"]), 3);
        file.set_open(&[local(&["/a"]), local(&["/c"])]);
        assert_eq!(file.open_projects(), [local(&["/c"]), local(&["/a"])]);
    }

    #[test]
    fn is_in_workspace_state_dir_works() {
        fn rel(path: &str) -> &RelPath {
            RelPath::from_unix_str(path).unwrap()
        }
        assert!(is_in_workspace_state_dir(rel(".ed")));
        assert!(is_in_workspace_state_dir(rel(".ed/workspace.json")));
        assert!(is_in_workspace_state_dir(rel(".ed/sub/settings.json")));
        assert!(!is_in_workspace_state_dir(rel(".editorconfig")));
        assert!(!is_in_workspace_state_dir(rel("src/.ed/a.rs")));
        assert!(!is_in_workspace_state_dir(rel("src/main.rs")));
        assert!(!is_in_workspace_state_dir(rel("")));
    }

    #[test]
    fn open_flag_serialized_only_when_set() {
        let mut file = ProjectsFile::default();
        file.record_recent(local(&["/a"]), 1);
        assert!(!serde_json::to_string(&file).unwrap().contains(r#""open":"#));
        file.set_open(&[local(&["/a"])]);
        assert!(serde_json::to_string(&file).unwrap().contains(r#""open":true"#));
    }

    #[test]
    fn project_location_keeps_path_order() {
        let paths = PathList::new(&["/b", "/a"]);
        let location = ProjectLocation::new(&paths);
        assert_eq!(location.paths, [PathBuf::from("/b"), PathBuf::from("/a")]);
        assert_eq!(location.path_list(), paths);
    }

    #[test]
    fn workspace_state_paths() {
        assert_eq!(workspace_state_path("/p".as_ref()), PathBuf::from("/p/.ed/workspace.json"));
    }

    #[test]
    fn dedupe_recent_workspaces_keeps_first_of_group() {
        let workspace = |paths: &[&str], identity: &[&str]| RecentWorkspace {
            paths: PathList::new(paths),
            identity_paths: PathList::new(identity),
            timestamp: OffsetDateTime::UNIX_EPOCH,
        };
        let deduped = dedupe_recent_workspaces([
            workspace(&["/repo-wt"], &["/repo"]),
            workspace(&["/repo"], &["/repo"]),
            workspace(&["/other"], &["/other"]),
        ]);
        assert_eq!(deduped, [workspace(&["/repo-wt"], &["/repo"]), workspace(&["/other"], &["/other"])]);
    }
}
