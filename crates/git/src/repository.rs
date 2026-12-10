use std::borrow::Cow;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fmt;
use std::fmt::Formatter;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::process::Output;
use std::str::FromStr as _;
use std::sync::Arc;

use async_channel::Sender;
use async_macos::command::Command;
use async_macos::command::Stdio;
use exception::Exception;
use exception::exception;
use file_content::ByteContent;
use file_content::decode_byte_header;
use futures::AsyncWriteExt as _;
use futures::FutureExt as _;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use futures::io::AsyncBufRead;
use futures::io::AsyncBufReadExt as _;
use futures::io::AsyncReadExt as _;
use futures::io::BufReader;
use futures::io::BufWriter;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::BackgroundExecutor;
use gpui::SharedString;
use gpui::Task;
use path::rel_path::RelPath;
use rope::Rope;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use text::LineEnding;

use crate::Oid;
use crate::RepoPath;
use crate::SHA256_HEX_LENGTH;
use crate::SHORT_SHA_LENGTH;
use crate::binary::GitBinary;
use crate::binary::command_error;
use crate::blame::Blame;
use crate::commit::CommitDiffObject;
use crate::commit::CommitDiffObjectKind;
use crate::commit::parse_git_diff_raw;
use crate::stash::GitStash;
use crate::status::DiffStat;
use crate::status::DiffTreeType;
use crate::status::FileStatus;
use crate::status::GitDiffStat;
use crate::status::GitStatus;
use crate::status::StatusCode;
use crate::status::TrackedStatus;
use crate::status::TreeDiff;
use crate::status::TreeDiffStatus;

/// Full hash, parent hashes and ref names, NUL separated.
static GRAPH_COMMIT_FORMAT: &str = "--format=%H%x00%P%x00%D";

/// Used to get commits that match with a search
/// %H - Full commit hash.
static SEARCH_COMMIT_FORMAT: &str = "--format=%H";

/// Number of commits to load per chunk for the git graph.
const GRAPH_CHUNK_SIZE: usize = 1000;

/// For a worktree `common_dir` is the main repo's `.git`, so its parent is the original
/// working directory; bare repos (no trailing `.git`) have none.
fn original_repo_path_from_common_dir(common_dir: &Path) -> Option<PathBuf> {
    if common_dir.file_name() == Some(OsStr::new(".git")) { common_dir.parent().map(Path::to_path_buf) } else { None }
}

fn normalize_git_metadata_path(path: &Path) -> Result<PathBuf, Exception> {
    path::normalize_lexically(path)
        .map_err(|err| exception!(source = err, "git metadata path escapes its filesystem root: {path:?}"))
}

/// Commit data needed for the git graph visualization.
#[derive(Debug, Clone)]
pub struct CommitData {
    pub sha: Oid,
    pub author_name: SharedString,
    pub author_email: SharedString,
    pub commit_timestamp: i64,
    pub subject: SharedString,
    pub message: SharedString,
}

#[derive(Debug)]
pub struct InitialGraphCommitData {
    pub sha: Oid,
    pub parents: SmallVec<[Oid; 1]>,
    pub ref_names: Vec<SharedString>,
}

impl InitialGraphCommitData {
    pub fn tag_names(&self) -> Vec<&str> {
        self.ref_names
            .iter()
            .filter_map(|ref_name| {
                let tag_name = ref_name.strip_prefix("tag: ")?;

                if tag_name.is_empty() {
                    return None;
                }

                Some(tag_name)
            })
            .collect()
    }
}

struct CommitDataRequest {
    sha: Oid,
    response_tx: oneshot::Sender<Result<CommitData, Exception>>,
}

pub struct CommitDataReader {
    request_tx: Sender<CommitDataRequest>,
    _task: Task<()>,
}

impl CommitDataReader {
    pub async fn read(&self, sha: Oid) -> Result<CommitData, Exception> {
        let (response_tx, response_rx) = oneshot::channel();
        self.request_tx
            .send(CommitDataRequest { sha, response_tx })
            .await
            .map_err(|err| exception!(source = err, "commit data reader task closed"))?;
        response_rx.await.map_err(|err| exception!(source = err, "commit data reader task dropped response"))?
    }
}

fn parse_cat_file_commit(sha: Oid, content: &str) -> CommitData {
    let mut author_name = SharedString::default();
    let mut author_email = SharedString::default();
    let mut commit_timestamp = 0_i64;
    let mut in_headers = true;
    let mut subject = None;
    let mut message_lines = Vec::new();

    for line in content.lines() {
        if in_headers {
            if line.is_empty() {
                in_headers = false;
                continue;
            }

            if let Some(author_line) = line.strip_prefix("author ")
                && let Some((name_email, _timestamp_tz)) = author_line.rsplit_once(' ')
                && let Some((name_email, timestamp_str)) = name_email.rsplit_once(' ')
            {
                if let Ok(ts) = timestamp_str.parse::<i64>() {
                    commit_timestamp = ts;
                }
                if let Some((name, email)) = name_email.rsplit_once(" <") {
                    author_name = SharedString::from(name.to_owned());
                    author_email = SharedString::from(email.trim_end_matches('>').to_owned());
                }
            }
        } else {
            if subject.is_none() {
                subject = Some(SharedString::from(line.to_owned()));
            }
            message_lines.push(line);
        }
    }

    CommitData {
        sha,
        author_name,
        author_email,
        commit_timestamp,
        subject: subject.unwrap_or_default(),
        message: SharedString::from(message_lines.join("\n")),
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Branch {
    pub is_head: bool,
    pub ref_name: SharedString,
    pub upstream: Option<Upstream>,
    pub most_recent_commit: Option<CommitSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchesScanResult {
    pub branches: Vec<Branch>,
    pub error: Option<SharedString>,
}

impl From<Vec<Branch>> for BranchesScanResult {
    fn from(branches: Vec<Branch>) -> Self {
        Self { branches, error: None }
    }
}

impl Branch {
    pub fn name(&self) -> &str {
        self.ref_name
            .as_ref()
            .strip_prefix("refs/heads/")
            .or_else(|| self.ref_name.as_ref().strip_prefix("refs/remotes/"))
            .unwrap_or_else(|| self.ref_name.as_ref())
    }

    pub fn is_remote(&self) -> bool {
        self.ref_name.starts_with("refs/remotes/")
    }

    pub fn remote_name(&self) -> Option<&str> {
        let stripped = self.ref_name.strip_prefix("refs/remotes/")?;
        stripped.split('/').next()
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    ref_name: Option<SharedString>,
    // todo(git_worktree) This type should be a Oid
    pub sha: SharedString,
    pub is_main: bool,
    pub is_bare: bool,
}

/// Describes how a new worktree should choose or create its checked-out HEAD.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum CreateWorktreeTarget {
    /// Check out an existing local branch in the new worktree.
    ExistingBranch {
        /// The existing local branch to check out.
        branch_name: String,
    },
    /// Create a new local branch for the new worktree.
    NewBranch {
        /// The new local branch to create and check out.
        branch_name: String,
        /// The commit or ref to create the branch from. Uses `HEAD` when `None`.
        base_sha: Option<String>,
    },
    /// Check out a commit or ref in detached HEAD state.
    Detached {
        /// The commit or ref to check out. Uses `HEAD` when `None`.
        base_sha: Option<String>,
    },
}

impl CreateWorktreeTarget {
    pub fn branch_name(&self) -> Option<&str> {
        match self {
            Self::ExistingBranch { branch_name } | Self::NewBranch { branch_name, .. } => Some(branch_name),
            Self::Detached { .. } => None,
        }
    }
}

impl Worktree {
    /// Returns the branch name if the worktree is attached to a branch.
    pub fn branch_name(&self) -> Option<&str> {
        self.ref_name.as_ref().map(|ref_name| {
            ref_name.strip_prefix("refs/heads/").or_else(|| ref_name.strip_prefix("refs/remotes/")).unwrap_or(ref_name)
        })
    }

    /// The branch name, else the short HEAD SHA.
    fn display_name(&self) -> &str {
        self.branch_name().unwrap_or_else(|| &self.sha[..self.sha.len().min(SHORT_SHA_LENGTH)])
    }

    pub fn directory_name(&self, name_anchor_path: Option<&Path>) -> String {
        if self.is_main {
            return "main worktree".to_owned();
        }

        let dir_name = self.path.file_name().and_then(|name| name.to_str()).unwrap_or_else(|| self.display_name());

        if let Some(name_anchor_path) = name_anchor_path {
            let name_anchor_dir = name_anchor_path.file_name().and_then(|name| name.to_str());
            if name_anchor_dir == Some(dir_name)
                && let Some(parent_name) =
                    self.path.parent().and_then(|parent| parent.file_name()).and_then(|name| name.to_str())
            {
                return parent_name.to_owned();
            }
        }

        dir_name.to_owned()
    }
}

fn parse_worktrees_from_str<T: AsRef<str>>(raw_worktrees: T, main_worktree_path: Option<&Path>) -> Vec<Worktree> {
    let mut worktrees = Vec::new();
    let normalized = raw_worktrees.as_ref().replace("\r\n", "\n");
    let entries = normalized.split("\n\n");
    for entry in entries {
        let mut path = None;
        let mut sha = None;
        let mut ref_name = None;

        let mut is_bare = false;

        for line in entry.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("worktree ") {
                path = Some(rest.to_owned());
            } else if let Some(rest) = line.strip_prefix("HEAD ") {
                sha = Some(rest.to_owned());
            } else if let Some(rest) = line.strip_prefix("branch ") {
                ref_name = Some(rest.to_owned());
            } else if line == "bare" {
                is_bare = true;
            }
            // Ignore other lines: detached, locked, prunable, etc.
        }

        if let (Some(path), Some(sha)) = (path, sha) {
            let path = PathBuf::from(path);
            let is_main = main_worktree_path.is_some_and(|main_worktree_path| path == main_worktree_path);
            worktrees.push(Worktree { path, ref_name: ref_name.map(Into::into), sha: sha.into(), is_main, is_bare });
        }
    }

    worktrees
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct Upstream {
    pub ref_name: SharedString,
    pub tracking: UpstreamTracking,
}

impl Upstream {
    pub fn is_remote(&self) -> bool {
        self.remote_name().is_some()
    }

    pub fn remote_name(&self) -> Option<&str> {
        let stripped = self.ref_name.strip_prefix("refs/remotes/")?;
        stripped.split('/').next()
    }

    pub fn branch_name(&self) -> Option<&str> {
        let stripped = self.ref_name.strip_prefix("refs/remotes/")?;
        stripped.split_once('/').map(|(_, name)| name)
    }
}

#[derive(Clone, Copy, Default)]
pub struct CommitOptions {
    pub amend: bool,
    pub signoff: bool,
    pub allow_empty: bool,
    pub no_verify: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum UpstreamTracking {
    /// Remote ref not present in local repository.
    Gone,
    /// Remote ref present in local repository (fetched from remote).
    Tracked(UpstreamTrackingStatus),
}

impl From<UpstreamTrackingStatus> for UpstreamTracking {
    fn from(status: UpstreamTrackingStatus) -> Self {
        UpstreamTracking::Tracked(status)
    }
}

#[derive(Debug, Clone)]
pub struct RemoteCommandOutput {
    pub stdout: String,
    pub stderr: String,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct UpstreamTrackingStatus {
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CommitSummary {
    pub sha: SharedString,
    pub subject: SharedString,
    /// This is a unix timestamp.
    pub commit_timestamp: i64,
    pub author_name: SharedString,
    pub has_parent: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct CommitDetails {
    pub sha: SharedString,
    pub message: SharedString,
    pub commit_timestamp: i64,
    pub author_email: SharedString,
    pub author_name: SharedString,
}

#[derive(Debug)]
pub struct CommitDiff {
    pub files: Vec<CommitFile>,
    pub is_shallow_boundary: bool,
}

/// The combined diff of the commits between two picked in the history.
#[derive(Debug)]
pub struct CommitRangeDiff {
    /// The commits the diff sums up, newest first: only the two picked for `is_compare`.
    pub commits: Vec<Oid>,
    /// The older commit is not an ancestor of the newer: the diff compares their trees.
    pub is_compare: bool,
    pub diff: CommitDiff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CommitFileStatus {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug)]
pub struct CommitFile {
    pub path: RepoPath,
    pub old_content: Option<Vec<u8>>,
    pub new_content: Option<Vec<u8>>,
    pub is_binary: bool,
}

pub fn is_binary_content(content: &[u8]) -> bool {
    let check_len = content.len().min(8000);
    content[..check_len].contains(&0)
}

struct LoadedCommitObject {
    content: Vec<u8>,
    is_binary: bool,
}

async fn read_commit_blob<R: AsyncBufRead + Unpin>(
    stdout: &mut R,
    info_line: &mut String,
    newline: &mut [u8; 1],
) -> Result<LoadedCommitObject, Exception> {
    info_line.clear();
    stdout.read_line(info_line).await?;

    let len = info_line
        .trim_end()
        .parse()
        .map_err(|error| exception!(source = error, "invalid object size output from cat-file {info_line}"))?;

    let mut bytes = vec![0; len];
    stdout.read_exact(&mut bytes).await?;
    stdout.read_exact(newline).await?;

    let is_binary = is_binary_content(&bytes) || decode_byte_header(&bytes).1 == ByteContent::Binary;
    Ok(LoadedCommitObject { content: bytes, is_binary })
}

async fn load_commit_object<R: AsyncBufRead + Unpin>(
    object: Option<CommitDiffObject<'_>>,
    stdout: &mut R,
    info_line: &mut String,
    newline: &mut [u8; 1],
) -> Result<Option<LoadedCommitObject>, Exception> {
    match object {
        Some(object) if object.kind == CommitDiffObjectKind::Gitlink => Ok(Some(LoadedCommitObject {
            content: format!("Subproject commit {}\n", object.oid).into_bytes(),
            is_binary: false,
        })),
        Some(_) => Ok(Some(read_commit_blob(stdout, info_line, newline).await?)),
        None => Ok(None),
    }
}

/// Reads both sides of every change in `raw_diff` (`--raw --no-abbrev -z`) through one `cat-file`.
async fn load_changed_files(git: &GitBinary, raw_diff: &str) -> Result<Vec<CommitFile>, Exception> {
    let changes = parse_git_diff_raw(raw_diff);

    let mut cat_file_process = git
        .build_command(&["cat-file", "--batch=%(objectsize)"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| exception!(source = error, "starting git cat-file process"))?;

    let mut files = Vec::<CommitFile>::new();
    let stdin = cat_file_process.stdin.take().ok_or_else(|| exception!("git cat-file process has no stdin"))?;
    let stdout = cat_file_process.stdout.take().ok_or_else(|| exception!("git cat-file process has no stdout"))?;
    let mut stdin = BufWriter::with_capacity(512, stdin);
    let mut stdout = BufReader::new(stdout);
    let mut info_line = String::new();
    let mut newline = *b"\0";
    for change in changes {
        let change = change?;
        let path = change.path;
        // git-show outputs `/`-delimited paths even on Windows.
        let rel_path = match RelPath::from_unix_str(path) {
            Ok(rel_path) => rel_path,
            Err(error) => {
                log::error!("{error:#}");
                continue;
            }
        };

        let objects = [change.new_object, change.old_object];
        let mut has_blobs = false;
        for object in objects.iter().flatten() {
            if object.kind == CommitDiffObjectKind::Blob {
                stdin.write_all(object.oid.as_bytes()).await?;
                stdin.write_all(b"\n").await?;
                has_blobs = true;
            }
        }
        if has_blobs {
            stdin.flush().await?;
        }

        let [new_object, old_object] = objects;
        let new_object = load_commit_object(new_object, &mut stdout, &mut info_line, &mut newline).await?;
        let old_object = load_commit_object(old_object, &mut stdout, &mut info_line, &mut newline).await?;
        let is_binary = new_object.as_ref().is_some_and(|object| object.is_binary)
            || old_object.as_ref().is_some_and(|object| object.is_binary);
        let new_content = new_object.map(|object| object.content);
        let old_content = old_object.map(|object| object.content);

        files.push(CommitFile { path: RepoPath::from_rel_path(rel_path), old_content, new_content, is_binary });
    }

    Ok(files)
}

/// The tree diff a range shows, in the format `load_changed_files` reads.
const fn commit_range_diff_args<'a>(base: &'a str, newer: &'a str) -> [&'a str; 8] {
    ["diff-tree", "-r", "-z", "--no-renames", "--raw", "--no-abbrev", base, newer]
}

/// Names `commit` after a local or remote branch, never a tag or a remote's `HEAD` alias.
const fn nearest_branch_args(commit: &str) -> [&str; 7] {
    [
        "name-rev",
        "--name-only",
        "--no-undefined",
        "--refs=refs/heads/*",
        "--refs=refs/remotes/*",
        "--exclude=refs/remotes/*/HEAD",
        commit,
    ]
}

/// `gpui/main~3` from name-rev's `remotes/gpui/main~3`; `None` for no name.
fn parse_name_rev(output: &str) -> Option<String> {
    let name = output.trim();
    let name = name.strip_prefix("remotes/").unwrap_or(name);
    (!name.is_empty() && name != "undefined").then(|| name.to_owned())
}

/// The commits `git rev-list` printed, in its order; lines that are no SHA are skipped.
fn parse_rev_list(output: &str) -> Vec<Oid> {
    output.lines().filter_map(|line| line.trim().parse().ok()).collect()
}

async fn read_shallow_file(shallow_file_path: &Path) -> Result<Option<String>, Exception> {
    match async_macos::fs::read_to_string(shallow_file_path).await {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).map_err(|error| exception!(source = error, "reading shallow file")),
    }
}

async fn is_shallow_boundary_commit(
    git: &GitBinary,
    shallow_file_path: &Path,
    commit: &str,
) -> Result<bool, Exception> {
    let Some(shallow_contents) = read_shallow_file(shallow_file_path).await? else {
        return Ok(false);
    };

    let oid = git
        .run(&["rev-parse", "--verify", &format!("{commit}^{{commit}}")])
        .await
        .map_err(|error| exception!(source = error, "resolving commit for shallow boundary check"))?;
    Ok(shallow_contents.lines().any(|line| line.trim() == oid.trim()))
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct Remote {
    pub name: SharedString,
}

/// How to leave a rebase that stopped on conflicts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebaseAction {
    Continue,
    Abort,
}

impl RebaseAction {
    pub const fn flag(self) -> &'static str {
        match self {
            RebaseAction::Continue => "--continue",
            RebaseAction::Abort => "--abort",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            RebaseAction::Continue => "rebase continue",
            RebaseAction::Abort => "rebase abort",
        }
    }
}

pub enum ResetMode {
    /// Reset the branch pointer, leave index and worktree unchanged (this will make it look like things that were
    /// committed are now staged).
    Soft,
    /// Reset the branch pointer and index, leave worktree unchanged (this makes it look as though things that were
    /// committed are now unstaged).
    Mixed,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub enum FetchOptions {
    All,
    Unshallow,
    Remote(Remote),
}

impl fmt::Display for FetchOptions {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            FetchOptions::All => write!(f, "--all"),
            FetchOptions::Unshallow => write!(f, "--unshallow"),
            FetchOptions::Remote(remote) => write!(f, "{}", remote.name),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Copy)]
pub enum LogOrder {
    #[default]
    DateOrder,
    TopoOrder,
    AuthorDateOrder,
    ReverseChronological,
}

impl LogOrder {
    const fn as_arg(self) -> &'static str {
        match self {
            LogOrder::DateOrder => "--date-order",
            LogOrder::TopoOrder => "--topo-order",
            LogOrder::AuthorDateOrder => "--author-date-order",
            LogOrder::ReverseChronological => "--reverse",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum LogSource {
    #[default]
    All,
    Branch(SharedString),
    Sha(Oid),
    Path(RepoPath),
}

impl LogSource {
    fn get_args(&self) -> Vec<Cow<'_, str>> {
        let mut args = match self {
            LogSource::All => vec![
                Cow::Borrowed("--ignore-missing"), // needed in case of unborn HEAD
                Cow::Borrowed("--branches"),
                Cow::Borrowed("--remotes"),
                Cow::Borrowed("--tags"),
                Cow::Borrowed("HEAD"),
            ],
            LogSource::Branch(branch) => vec![Cow::Borrowed(branch.as_str())],
            LogSource::Sha(oid) => vec![Cow::Owned(oid.to_string())],
            LogSource::Path(path) => {
                vec![Cow::Borrowed("--follow"), Cow::Borrowed("--"), Cow::Borrowed(path.as_unix_str())]
            }
        };
        // Without `--` git cannot tell a branch `docs/rewrite` from a same-named directory
        // and refuses it as ambiguous. `Path` adds its own separator before the path.
        if !matches!(self, LogSource::Path(_)) {
            args.push(Cow::Borrowed("--"));
        }
        args
    }
}

pub struct SearchCommitArgs {
    pub query: SharedString,
}

pub fn commit_hash_search_query(query: &str) -> Option<&str> {
    let query = query.trim();
    (SHORT_SHA_LENGTH..=SHA256_HEX_LENGTH)
        .contains(&query.len())
        .then_some(query)
        .filter(|query| query.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

pub const fn delete_branch_flag(is_remote_tracking_ref: bool, force: bool) -> &'static str {
    match (is_remote_tracking_ref, force) {
        (true, true) => "-Dr",
        (true, false) => "-dr",
        (false, true) => "-D",
        (false, false) => "-d",
    }
}

pub trait GitRepository: Send + Sync {
    fn load_blob_content(&self, oid: Oid) -> BoxFuture<'_, Result<Vec<u8>, Exception>>;

    fn set_index_text(
        &self,
        path: RepoPath,
        content: Option<Vec<u8>>,
        env: Arc<FxHashMap<String, String>>,
        is_executable: bool,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    /// Returns the URL of all remotes.
    fn remote_urls(&self) -> BoxFuture<'_, FxHashMap<String, String>>;

    /// Resolve a list of refs to SHAs.
    fn revparse_batch(&self, revs: Vec<String>) -> BoxFuture<'_, Result<Vec<Option<String>>, Exception>>;

    fn load_revisions(&self, revisions: Vec<String>) -> BoxFuture<'_, Result<Vec<Option<Vec<u8>>>, Exception>>;

    fn merge_message(&self) -> BoxFuture<'_, Option<String>>;

    fn status(&self, path_prefixes: &[RepoPath]) -> Task<Result<GitStatus, Exception>>;
    fn diff_tree(&self, request: DiffTreeType) -> BoxFuture<'_, Result<TreeDiff, Exception>>;

    fn stash_entries(&self) -> BoxFuture<'static, Result<GitStash, Exception>>;

    fn check_access(&self) -> BoxFuture<'_, Result<GitAccess, Exception>> {
        async move { Ok(GitAccess::Yes) }.boxed()
    }

    fn branches(&self) -> BoxFuture<'_, Result<BranchesScanResult, Exception>>;

    fn change_branch(&self, name: String) -> BoxFuture<'_, Result<(), Exception>>;
    fn create_branch(&self, name: String, base_branch: Option<String>) -> BoxFuture<'_, Result<(), Exception>>;
    fn rename_branch(&self, branch: String, new_name: String) -> BoxFuture<'_, Result<(), Exception>>;

    fn delete_branch(&self, is_remote: bool, name: String, force: bool) -> BoxFuture<'_, Result<(), Exception>>;

    fn worktrees(&self) -> BoxFuture<'_, Result<Vec<Worktree>, Exception>>;

    fn create_worktree(&self, target: CreateWorktreeTarget, path: PathBuf) -> BoxFuture<'_, Result<(), Exception>>;

    fn remove_worktree(&self, path: PathBuf, force: bool) -> BoxFuture<'_, Result<(), Exception>>;

    fn reset(
        &self,
        commit: String,
        mode: ResetMode,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn checkout_files(
        &self,
        commit: String,
        paths: Vec<RepoPath>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn show(&self, commit: String) -> BoxFuture<'_, Result<CommitDetails, Exception>>;

    fn load_commit(
        &self,
        commit: String,
        ignore_shallow_boundary: bool,
        cx: AsyncApp,
    ) -> BoxFuture<'_, Result<CommitDiff, Exception>>;

    /// The branch `commit` is closest to, as `branch~N` (`git name-rev`); `None` when on no branch.
    fn nearest_branch(&self, commit: String) -> BoxFuture<'_, Result<Option<String>, Exception>>;

    /// The changes from before `older` up to `newer`, or between the two when
    /// `older` is not an ancestor of `newer`.
    fn load_commit_range(
        &self,
        older: String,
        newer: String,
        cx: AsyncApp,
    ) -> BoxFuture<'_, Result<CommitRangeDiff, Exception>>;
    fn blame(&self, path: RepoPath, content: Rope, line_ending: LineEnding) -> BoxFuture<'_, Result<Blame, Exception>>;

    fn blame_at_revision(&self, path: RepoPath, revision: Oid) -> BoxFuture<'_, Result<Blame, Exception>>;

    /// Returns the absolute path to the repository. For worktrees, this will be the path to the
    /// worktree's gitdir within the main repository (typically `.git/worktrees/<name>`).
    fn path(&self) -> PathBuf;

    /// Paths deleted from the worktree are removed from the index.
    fn stage_paths(
        &self,
        paths: Vec<RepoPath>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;
    /// Staged paths absent from HEAD are removed from the index.
    fn unstage_paths(
        &self,
        paths: Vec<RepoPath>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn commit(
        &self,
        message: SharedString,
        name_and_email: Option<(SharedString, SharedString)>,
        options: CommitOptions,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn stash_paths(
        &self,
        paths: Vec<RepoPath>,
        message: Option<String>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn stash_pop(
        &self,
        index: Option<usize>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn stash_apply(
        &self,
        index: Option<usize>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn stash_drop(
        &self,
        index: Option<usize>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn push(
        &self,
        branch_name: String,
        remote_branch_name: String,
        upstream_name: String,
        set_upstream: bool,
        tags: bool,
        env: Arc<FxHashMap<String, String>>,
        // This method takes an AsyncApp to ensure it's invoked on the main thread,
        // otherwise git-credentials-manager won't work.
        cx: AsyncApp,
    ) -> BoxFuture<'_, Result<RemoteCommandOutput, Exception>>;

    fn pull(
        &self,
        branch_name: Option<String>,
        upstream_name: String,
        env: Arc<FxHashMap<String, String>>,
        // This method takes an AsyncApp to ensure it's invoked on the main thread,
        // otherwise git-credentials-manager won't work.
        cx: AsyncApp,
    ) -> BoxFuture<'_, Result<RemoteCommandOutput, Exception>>;

    fn rebase(
        &self,
        action: RebaseAction,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<RemoteCommandOutput, Exception>>;

    fn fetch(
        &self,
        fetch_options: FetchOptions,
        env: Arc<FxHashMap<String, String>>,
        // This method takes an AsyncApp to ensure it's invoked on the main thread,
        // otherwise git-credentials-manager won't work.
        cx: AsyncApp,
    ) -> BoxFuture<'_, Result<RemoteCommandOutput, Exception>>;

    fn get_push_remote(&self, branch: String) -> BoxFuture<'_, Result<Option<Remote>, Exception>>;

    fn get_branch_remote(&self, branch: String) -> BoxFuture<'_, Result<Option<Remote>, Exception>>;

    fn get_all_remotes(&self) -> BoxFuture<'_, Result<Vec<Remote>, Exception>>;

    fn create_remote(&self, name: String, url: String) -> BoxFuture<'_, Result<(), Exception>>;

    /// returns a list of remote branches that contain HEAD.
    fn check_for_pushed_commit(&self) -> BoxFuture<'_, Result<Vec<SharedString>, Exception>>;

    /// Line stats of the working tree against HEAD.
    fn diff_stat(&self, path_prefixes: &[RepoPath]) -> BoxFuture<'static, Result<GitDiffStat, Exception>>;

    fn load_commit_template(&self) -> BoxFuture<'_, Result<Option<GitCommitTemplate>, Exception>>;

    fn default_branch(&self, include_remote_name: bool) -> BoxFuture<'_, Result<Option<SharedString>, Exception>>;

    /// Runs `git rev-list --parents` to get the commit graph structure.
    /// Returns commit SHAs and their parent SHAs for building the graph visualization.
    fn initial_graph_data(
        &self,
        log_source: LogSource,
        log_order: LogOrder,
        request_tx: Sender<Vec<Arc<InitialGraphCommitData>>>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn search_commits(
        &self,
        log_source: LogSource,
        search_args: SearchCommitArgs,
        request_tx: Sender<Oid>,
    ) -> BoxFuture<'_, Result<(), Exception>>;

    fn commit_data_reader(&self) -> Result<CommitDataReader, Exception>;

    fn create_ref(&self, ref_name: String, commit: String) -> BoxFuture<'_, Result<(), Exception>>;

    fn delete_ref(&self, ref_name: String) -> BoxFuture<'_, Result<(), Exception>>;
}

/// The flags of a `git push`. `tags` also pushes every local tag the remote
/// lacks (`--tags`, as `--follow-tags` skips lightweight tags).
pub fn push_flags(set_upstream: bool, tags: bool) -> impl Iterator<Item = &'static str> {
    set_upstream.then_some("--set-upstream").into_iter().chain(tags.then_some("--tags"))
}

impl fmt::Debug for dyn GitRepository {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("dyn GitRepository<...>").finish()
    }
}

pub struct RealGitRepository {
    git_dir: PathBuf,
    common_dir: PathBuf,
    /// `None` only for bare repositories, which do not have a working directory.
    working_directory: Option<PathBuf>,
    git_binary_path: PathBuf,
    executor: BackgroundExecutor,
}

#[derive(Debug)]
enum RefEdit {
    Create { ref_name: String, commit: String },
    Delete { ref_name: String },
}

impl RefEdit {
    fn into_args(self) -> Vec<OsString> {
        match self {
            Self::Create { ref_name, commit } => {
                vec!["update-ref".into(), ref_name.into(), commit.into(), "".into()]
            }
            Self::Delete { ref_name } => {
                vec!["update-ref".into(), "-d".into(), ref_name.into()]
            }
        }
    }
}

impl RealGitRepository {
    pub fn new(
        dotgit_path: &Path,
        git_binary_path: Option<PathBuf>,
        executor: BackgroundExecutor,
    ) -> Result<Self, Exception> {
        let git_binary_path = git_binary_path.ok_or_else(|| exception!("git not found on $PATH"))?;
        log::info!("opening git repository at {dotgit_path:?} using git binary {git_binary_path:?}");
        let dotgit_parent = dotgit_path.parent().ok_or_else(|| exception!(".git has no parent"))?;
        let has_working_directory = dotgit_path.is_file() || dotgit_path.file_name() == Some(OsStr::new(".git"));
        let working_directory =
            if has_working_directory { Some(normalize_git_metadata_path(dotgit_parent)?) } else { None };

        let git_dir = if dotgit_path.is_file() {
            let content = fs::read_to_string(dotgit_path)
                .map_err(|error| exception!(source = error, "reading .git worktree file"))?;
            let path_str = content
                .strip_prefix("gitdir: ")
                .ok_or_else(|| exception!("expected .git file to start with 'gitdir: '"))?
                .trim();
            let resolved = PathBuf::from(path_str);
            let resolved = if resolved.is_absolute() { resolved } else { dotgit_parent.join(resolved) };
            normalize_git_metadata_path(&resolved)?
        } else {
            normalize_git_metadata_path(dotgit_path)?
        };

        let common_dir = {
            let commondir_file = git_dir.join("commondir");
            if commondir_file.is_file() {
                let content = fs::read_to_string(&commondir_file)
                    .map_err(|error| exception!(source = error, "reading commondir file"))?;
                let path_str = content.trim();
                let resolved = PathBuf::from(path_str);
                let resolved = if resolved.is_absolute() { resolved } else { git_dir.join(resolved) };
                normalize_git_metadata_path(&resolved)?
            } else {
                git_dir.clone()
            }
        };

        Ok(Self { git_dir, common_dir, working_directory, git_binary_path, executor })
    }

    fn working_directory(&self) -> Result<PathBuf, Exception> {
        self.working_directory.clone().ok_or_else(|| exception!("bare repositories do not have a working directory"))
    }

    fn command_directory(&self) -> PathBuf {
        self.working_directory.clone().unwrap_or_else(|| self.git_dir.clone())
    }

    fn git_binary_in_worktree(&self) -> Result<GitBinary, Exception> {
        Ok(GitBinary::new(self.git_binary_path.clone(), self.working_directory()?))
    }

    fn git_binary(&self) -> GitBinary {
        GitBinary::new(self.git_binary_path.clone(), self.command_directory())
    }

    fn edit_ref(&self, edit: RefEdit) -> BoxFuture<'_, Result<(), Exception>> {
        let git_binary = self.git_binary();
        self.executor
            .spawn(async move {
                let git = git_binary;
                let args = edit.into_args();
                git.run(&args).await?;
                Ok(())
            })
            .boxed()
    }
}

#[derive(Clone, Debug)]
pub struct GitCommitTemplate {
    pub template: String,
}

fn parse_remote_urls(stdout: &str) -> FxHashMap<String, String> {
    let mut urls = FxHashMap::default();
    for line in stdout.lines() {
        if let Some((line, suffix)) = line.rsplit_once(" (fetch)")
            && (suffix.is_empty() || suffix.starts_with(" [") && suffix.ends_with(']'))
            && let Some((name, url)) = line.split_once(char::is_whitespace)
        {
            urls.insert(name.to_owned(), url.trim_start().to_owned());
        }
    }
    urls
}

impl GitRepository for RealGitRepository {
    fn path(&self) -> PathBuf {
        self.git_dir.clone()
    }

    fn show(&self, commit: String) -> BoxFuture<'_, Result<CommitDetails, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let output = git
                    .build_command(&[
                        "show",
                        "--no-patch",
                        "--format=%H%x00%B%x00%at%x00%ae%x00%an%x00",
                        &commit,
                        // `commit` reaches here as whatever the user typed, so it can name
                        // a branch that also names a path in the working tree.
                        "--",
                    ])
                    .output()
                    .await?;
                let output = std::str::from_utf8(&output.stdout)?;
                let fields = output.split('\0').collect::<Vec<_>>();
                if fields.len() != 6 {
                    return Err(exception!("unexpected git-show output for {commit:?}: {output:?}"));
                }
                let sha = fields[0].to_owned().into();
                let message = fields[1].to_owned().into();
                let commit_timestamp = fields[2].parse()?;
                let author_email = fields[3].to_owned().into();
                let author_name = fields[4].to_owned().into();
                Ok(CommitDetails { sha, message, commit_timestamp, author_email, author_name })
            })
            .boxed()
    }

    fn load_commit(
        &self,
        commit: String,
        ignore_shallow_boundary: bool,
        cx: AsyncApp,
    ) -> BoxFuture<'_, Result<CommitDiff, Exception>> {
        let git = self.git_binary();
        let shallow_file_path = self.common_dir.join("shallow");
        cx.background_spawn(async move {
            if !ignore_shallow_boundary && is_shallow_boundary_commit(&git, &shallow_file_path, &commit).await? {
                return Ok(CommitDiff { files: Vec::new(), is_shallow_boundary: true });
            }

            let show_output = git
                .build_command(&["show", "--format=", "-z", "--no-renames", "--raw", "--no-abbrev", "--first-parent"])
                .arg(&commit)
                .arg("--")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .output()
                .await
                .map_err(|error| exception!(source = error, "starting git show process"))?;
            if !(show_output.status.success()) {
                return Err(exception!("git show failed: {}", String::from_utf8_lossy(&show_output.stderr)));
            }

            let files = load_changed_files(&git, &String::from_utf8_lossy(&show_output.stdout)).await?;
            Ok(CommitDiff { files, is_shallow_boundary: false })
        })
        .boxed()
    }

    fn nearest_branch(&self, commit: String) -> BoxFuture<'_, Result<Option<String>, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let output = git
                    .build_command(&nearest_branch_args(&commit))
                    .stdin(Stdio::null())
                    .output()
                    .await
                    .map_err(|error| exception!(source = error, "starting git name-rev process"))?;
                // A commit on no branch is a failure to git, not to the caller.
                Ok(output.status.success().then(|| parse_name_rev(&String::from_utf8_lossy(&output.stdout))).flatten())
            })
            .boxed()
    }

    fn load_commit_range(
        &self,
        older: String,
        newer: String,
        cx: AsyncApp,
    ) -> BoxFuture<'_, Result<CommitRangeDiff, Exception>> {
        let git = self.git_binary();
        cx.background_spawn(async move {
            let ancestry = git
                .build_command(&["merge-base", "--is-ancestor", &older, &newer])
                .output()
                .await
                .map_err(|error| exception!(source = error, "starting git merge-base process"))?;
            // Exit code 1 is "not an ancestor"; anything else is a failure.
            let is_compare = match ancestry.status.code() {
                Some(0) => false,
                Some(1) => true,
                _ => return Err(command_error(&ancestry)),
            };
            let (base, commits) = if is_compare {
                (older.clone(), [&newer, &older].into_iter().filter_map(|sha| sha.parse().ok()).collect())
            } else {
                // A root commit has no parent: its range starts from the empty tree.
                let (base, rev_list_range) =
                    match git.run(&["rev-parse", "--verify", "--quiet", &format!("{older}^")]).await {
                        Ok(parent) => (parent.clone(), format!("{parent}..{newer}")),
                        Err(_) => (git.run(&["hash-object", "-t", "tree", "/dev/null"]).await?, newer.clone()),
                    };
                (base, parse_rev_list(&git.run(&["rev-list", &rev_list_range]).await?))
            };
            let diff_output = git
                .build_command(&commit_range_diff_args(&base, &newer))
                .stdin(Stdio::null())
                .output()
                .await
                .map_err(|error| exception!(source = error, "starting git diff-tree process"))?;
            if !diff_output.status.success() {
                return Err(command_error(&diff_output));
            }
            let files = load_changed_files(&git, &String::from_utf8_lossy(&diff_output.stdout)).await?;
            Ok(CommitRangeDiff { commits, is_compare, diff: CommitDiff { files, is_shallow_boundary: false } })
        })
        .boxed()
    }

    fn reset(
        &self,
        commit: String,
        mode: ResetMode,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();
        async move {
            let git = git?;
            let mode_flag = match mode {
                ResetMode::Mixed => "--mixed",
                ResetMode::Soft => "--soft",
            };

            let output = git.build_command(&["reset", mode_flag, &commit]).envs(env.iter()).output().await?;
            if !(output.status.success()) {
                return Err(exception!("Failed to reset:\n{}", String::from_utf8_lossy(&output.stderr)));
            }
            Ok(())
        }
        .boxed()
    }

    fn checkout_files(
        &self,
        commit: String,
        paths: Vec<RepoPath>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();
        async move {
            let git = git?;
            if paths.is_empty() {
                return Ok(());
            }

            let output = git
                .build_command(&["checkout", &commit, "--"])
                .envs(env.iter())
                .args(paths.iter().map(|path| path.as_unix_str()))
                .output()
                .await?;
            if !(output.status.success()) {
                return Err(exception!("Failed to checkout files:\n{}", String::from_utf8_lossy(&output.stderr)));
            }
            Ok(())
        }
        .boxed()
    }

    fn load_blob_content(&self, oid: Oid) -> BoxFuture<'_, Result<Vec<u8>, Exception>> {
        let git_binary = self.git_binary();
        let oid_str = oid.to_string();
        self.executor
            .spawn(async move {
                let mut command = git_binary.build_command(&["cat-file", "blob", &oid_str]);
                let output = command.output().await?;
                if !output.status.success() {
                    return Err(command_error(&output));
                }
                Ok(output.stdout)
            })
            .boxed()
    }

    fn load_commit_template(&self) -> BoxFuture<'_, Result<Option<GitCommitTemplate>, Exception>> {
        let working_directory = self.working_directory();
        let git_binary = self.git_binary_in_worktree();

        self.executor
            .spawn(async move {
                let working_directory = working_directory?;
                let git_binary = git_binary?;
                let output =
                    git_binary.build_command(&["config", "--get", "commit.template"]).output().await.map_err(
                        |error| exception!(source = error, "failed to run git config --get commit.template"),
                    )?;

                let raw_path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if !output.status.success() || raw_path.is_empty() {
                    return Ok(None);
                }

                let path = PathBuf::from(&raw_path);
                let path = if let Some(path) = raw_path.strip_prefix("~/") {
                    path::home_dir().join(path)
                } else if path.is_relative() {
                    working_directory.join(path)
                } else {
                    path
                };

                if !path.is_file() {
                    log::warn!("failed to read commit template {}: not a file", path.display());
                    return Ok(None);
                }
                let template = match fs::read_to_string(&path) {
                    Ok(s) if !s.trim().is_empty() => Some(s),
                    Err(err) => {
                        log::warn!("failed to read commit template {}: {}", path.display(), err);
                        None
                    }
                    _ => None,
                };

                Ok(template.map(|template| GitCommitTemplate { template }))
            })
            .boxed()
    }

    fn set_index_text(
        &self,
        path: RepoPath,
        content: Option<Vec<u8>>,
        env: Arc<FxHashMap<String, String>>,
        is_executable: bool,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let mode = if is_executable { "100755" } else { "100644" };

                if let Some(content) = content {
                    let mut child = git
                        .build_command(&["hash-object", "-w", "--stdin", "--path", path.as_unix_str()])
                        .envs(env.iter())
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .spawn()?;
                    let mut stdin = child.stdin.take().ok_or_else(|| exception!("hash-object has no stdin"))?;
                    stdin.write_all(&content).await?;
                    stdin.flush().await?;
                    drop(stdin);
                    let output = child.output().await?;
                    if !output.status.success() {
                        return Err(command_error(&output));
                    }
                    let sha = str::from_utf8(&output.stdout)?.trim();

                    log::debug!("indexing SHA: {sha}, path {path:?}");

                    let output = git
                        .build_command(&["update-index", "--add", "--cacheinfo", mode, sha])
                        .envs(env.iter())
                        .arg(path.as_unix_str())
                        .output()
                        .await?;

                    if !(output.status.success()) {
                        return Err(exception!("Failed to stage:\n{}", String::from_utf8_lossy(&output.stderr)));
                    }
                } else {
                    log::debug!("removing path {path:?} from the index");
                    let output = git
                        .build_command(&["update-index", "--force-remove", "--"])
                        .envs(env.iter())
                        .arg(path.as_unix_str())
                        .output()
                        .await?;
                    if !(output.status.success()) {
                        return Err(exception!("Failed to unstage:\n{}", String::from_utf8_lossy(&output.stderr)));
                    }
                }

                Ok(())
            })
            .boxed()
    }

    fn remote_urls(&self) -> BoxFuture<'_, FxHashMap<String, String>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                if let Ok(stdout) = git.run(&["remote", "-v"]).await {
                    parse_remote_urls(&stdout)
                } else {
                    FxHashMap::default()
                }
            })
            .boxed()
    }

    fn revparse_batch(&self, revs: Vec<String>) -> BoxFuture<'_, Result<Vec<Option<String>>, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let mut process = git
                    .build_command(&["cat-file", "--batch-check=%(objectname)"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;

                let stdin = process.stdin.take().ok_or_else(|| exception!("no stdin for git cat-file subprocess"))?;
                let mut stdin = BufWriter::new(stdin);
                for rev in &revs {
                    stdin.write_all(rev.as_bytes()).await?;
                    stdin.write_all(b"\n").await?;
                }
                stdin.flush().await?;
                drop(stdin);

                let output = process.output().await?;
                let output = std::str::from_utf8(&output.stdout)?;
                let shas = output
                    .lines()
                    .map(|line| if line.ends_with("missing") { None } else { Some(line.to_owned()) })
                    .collect::<Vec<_>>();

                if shas.len() != revs.len() {
                    // In an octopus merge, git cat-file still only outputs the first sha from MERGE_HEAD.
                    return Err(exception!("unexpected number of shas"));
                }

                Ok(shas)
            })
            .boxed()
    }

    fn load_revisions(&self, revisions: Vec<String>) -> BoxFuture<'_, Result<Vec<Option<Vec<u8>>>, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                if revisions.is_empty() {
                    return Ok(Vec::new());
                }
                if let Some(revision) = revisions.iter().find(|revision| revision.contains('\n')) {
                    return Err(exception!(
                        "revision spec {revision:?} contains a newline and cannot be passed to git cat-file --batch"
                    ));
                }

                // `git` blocks once an unread stderr pipe fills, for example with one ambiguity
                // warning per `HEAD` lookup when `refs/tags/HEAD` exists.
                let mut process = git
                    .build_command(&["cat-file", "--batch"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()?;

                let mut stdin = BufWriter::new(process.stdin.take().ok_or_else(|| exception!("no stdin"))?);
                let mut stdout = BufReader::new(process.stdout.take().ok_or_else(|| exception!("no stdout"))?);
                let mut newline = [0_u8; 1];

                let mut header_bytes = Vec::new();
                let mut results = Vec::with_capacity(revisions.len());
                for rev in &revisions {
                    stdin.write_all(rev.as_bytes()).await?;
                    stdin.write_all(b"\n").await?;
                    stdin.flush().await?;

                    header_bytes.clear();
                    stdout.read_until(b'\n', &mut header_bytes).await?;
                    let header_line = String::from_utf8_lossy(&header_bytes);

                    let parts: Vec<&str> = header_line.trim().split(' ').collect();
                    match parts[..] {
                        [.., "missing"] => {
                            results.push(None);
                        }
                        [_, object_type, size_str] => {
                            let size: usize = size_str
                                .parse()
                                .map_err(|error| exception!(source = error, "invalid object size: {size_str}"))?;

                            let mut content = vec![0_u8; size];
                            stdout.read_exact(&mut content).await?;
                            stdout.read_exact(&mut newline).await?;

                            if object_type == "blob" {
                                results.push(Some(content));
                            } else {
                                results.push(None);
                            }
                        }
                        _ => return Err(exception!("invalid cat-file header: {header_line}")),
                    }
                }

                drop(stdin);
                process.output().await?;
                Ok(results)
            })
            .boxed()
    }

    fn merge_message(&self) -> BoxFuture<'_, Option<String>> {
        let path = self.path().join("MERGE_MSG");
        self.executor.spawn(async move { path.is_file().then(|| fs::read_to_string(&path).ok()).flatten() }).boxed()
    }

    fn status(&self, path_prefixes: &[RepoPath]) -> Task<Result<GitStatus, Exception>> {
        let git = self.git_binary_in_worktree();
        let args = git_status_args(path_prefixes);
        log::debug!("Checking for git status in {path_prefixes:?}");
        self.executor.spawn(async move {
            let git = git?;
            let output = git.build_command(&args).output().await?;
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                stdout.parse()
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr);
                Err(exception!("git status failed: {stderr}"))
            }
        })
    }

    fn check_access(&self) -> BoxFuture<'_, Result<GitAccess, Exception>> {
        let git = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                let output = git?.build_command(&["rev-parse"]).output().await?;
                if output.status.success() {
                    return Ok(GitAccess::Yes);
                }
                access_from_failed_rev_parse(&output)
            })
            .boxed()
    }

    fn diff_tree(&self, request: DiffTreeType) -> BoxFuture<'_, Result<TreeDiff, Exception>> {
        let git = self.git_binary_in_worktree();
        let working_directory = self.working_directory.clone();
        let merge_base_ref = match &request {
            DiffTreeType::MergeBaseWithWorktree { base } => Some(base.clone()),
            DiffTreeType::MergeBase { .. } | DiffTreeType::Since { .. } => None,
        };

        let args = match request {
            DiffTreeType::MergeBase { base, head } => [
                "diff-tree",
                "-r",
                "-z",
                "--abbrev=64",
                "--no-renames",
                "--merge-base",
                base.as_str(),
                head.as_str(),
                "--",
            ]
            .map(OsString::from)
            .to_vec(),
            DiffTreeType::MergeBaseWithWorktree { base } => {
                ["diff", "--raw", "-z", "--abbrev=64", "--no-renames", "--merge-base", base.as_str(), "--"]
                    .map(OsString::from)
                    .to_vec()
            }
            DiffTreeType::Since { base, head } => {
                ["diff-tree", "-r", "-z", "--abbrev=64", "--no-renames", base.as_str(), head.as_str(), "--"]
                    .map(OsString::from)
                    .to_vec()
            }
        };

        self.executor
            .spawn(async move {
                let git = git?;
                let output = git.build_command(&args).output().await?;
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    return Err(exception!("git diff-tree failed: {stderr}"));
                }

                let stdout = String::from_utf8_lossy(&output.stdout);
                let mut tree_diff = stdout.parse::<TreeDiff>()?;
                let Some(merge_base_ref) = merge_base_ref else {
                    return Ok(tree_diff);
                };
                let Some(working_directory) = working_directory else {
                    return Ok(tree_diff);
                };
                if !tree_diff.entries.values().any(|status| matches!(status, TreeDiffStatus::Deleted { .. })) {
                    return Ok(tree_diff);
                }

                let status_output = git.build_command(&git_status_args(&[])).output().await?;
                if !status_output.status.success() {
                    let stderr = String::from_utf8_lossy(&status_output.stderr);
                    return Err(exception!("git status failed: {stderr}"));
                }
                let status = String::from_utf8_lossy(&status_output.stdout).parse::<GitStatus>()?;
                // Deleted per the diff but recreated on disk: `git diff` compares them against
                // the index, so compare their disk contents against the merge base ourselves.
                let recreated: Vec<(RepoPath, Oid)> = status
                    .entries
                    .iter()
                    .filter(|(_, status)| {
                        matches!(
                            *status,
                            FileStatus::Untracked
                                | FileStatus::Tracked(TrackedStatus {
                                    index_status: StatusCode::Deleted,
                                    worktree_status: StatusCode::Added,
                                })
                        )
                    })
                    .filter_map(|(path, _)| match tree_diff.entries.get(path) {
                        Some(TreeDiffStatus::Deleted { old }) => Some((path.clone(), *old)),
                        _ => None,
                    })
                    .collect();
                if recreated.is_empty() {
                    return Ok(tree_diff);
                }

                let merge_base_output =
                    git.build_command(&["merge-base", merge_base_ref.as_ref(), "HEAD"]).output().await?;
                if !merge_base_output.status.success() {
                    let stderr = String::from_utf8_lossy(&merge_base_output.stderr);
                    return Err(exception!("git merge-base failed: {stderr}"));
                }
                let merge_base = String::from_utf8_lossy(&merge_base_output.stdout);
                let merge_base = merge_base.trim();

                for (path, old) in recreated {
                    let full_path = working_directory.join(path.as_std_path());
                    let Ok(metadata) = async_macos::fs::symlink_metadata(&full_path).await else {
                        continue;
                    };
                    let base_entry = git
                        .build_command(&["ls-tree", merge_base, "--", path.as_unix_str()].map(OsString::from))
                        .output()
                        .await?;
                    if !base_entry.status.success() {
                        continue;
                    }
                    let base_mode = String::from_utf8_lossy(&base_entry.stdout);
                    let Some(base_mode) = base_mode.split_ascii_whitespace().next() else {
                        continue;
                    };
                    let current_mode = if metadata.file_type().is_symlink() {
                        "120000"
                    } else {
                        use std::os::unix::fs::PermissionsExt as _;
                        if metadata.permissions().mode() & 0o111 == 0 { "100644" } else { "100755" }
                    };
                    if current_mode != base_mode {
                        tree_diff.entries.insert(path.clone(), TreeDiffStatus::Modified { old });
                        continue;
                    }

                    let hash_output = if metadata.file_type().is_symlink() {
                        let target = async_macos::fs::read_link(&full_path).await?;
                        let mut child = git
                            .build_command(&["hash-object", "--stdin"])
                            .stdin(Stdio::piped())
                            .stdout(Stdio::piped())
                            .spawn()?;
                        let mut stdin = child.stdin.take().ok_or_else(|| exception!("hash-object has no stdin"))?;
                        stdin.write_all(target.as_os_str().as_encoded_bytes()).await?;
                        stdin.flush().await?;
                        drop(stdin);
                        child.output().await?
                    } else {
                        git.build_command(&[
                            OsString::from("hash-object"),
                            OsString::from(format!("--path={}", path.as_unix_str())),
                            OsString::from("--"),
                            full_path.into_os_string(),
                        ])
                        .output()
                        .await?
                    };
                    if !hash_output.status.success() {
                        continue;
                    }
                    let worktree_oid = String::from_utf8_lossy(&hash_output.stdout);
                    if worktree_oid.trim() == old.to_string() {
                        tree_diff.entries.remove(&path);
                    } else {
                        tree_diff.entries.insert(path.clone(), TreeDiffStatus::Modified { old });
                    }
                }
                Ok(tree_diff)
            })
            .boxed()
    }

    fn stash_entries(&self) -> BoxFuture<'static, Result<GitStash, Exception>> {
        let git = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                let git = git?;
                // `%gs` is the reflog subject, which external renames (`git stash store -m`) update;
                // the stash commit's own subject (`%s`) never changes.
                let output =
                    git.build_command(&["stash", "list", "--pretty=format:%gd%x00%H%x00%ct%x00%gs"]).output().await?;
                if output.status.success() {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    stdout.parse()
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    Err(exception!("git stash list failed: {stderr}"))
                }
            })
            .boxed()
    }

    fn branches(&self) -> BoxFuture<'_, Result<BranchesScanResult, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let fields = [
                    "%(HEAD)",
                    "%(objectname)",
                    "%(parent)",
                    "%(refname)",
                    "%(upstream)",
                    "%(upstream:track)",
                    "%(committerdate:unix)",
                    "%(authorname)",
                    "%(contents:subject)",
                ]
                .join("%00");
                let args = vec!["for-each-ref", "refs/heads/**/*", "refs/remotes/**/*", "--format", &fields];
                let output = git.build_command(&args).output().await?;

                let error = if output.status.success() {
                    None
                } else {
                    let error = format_branch_scan_error(&output);
                    log::warn!("failed to get git branches with commit metadata: {error:#}");
                    Some(error.into())
                };

                let input = String::from_utf8_lossy(&output.stdout);
                let mut branches = parse_branch_input(&input);
                if branches.is_empty() {
                    let args = vec!["symbolic-ref", "--quiet", "HEAD"];

                    let output = git.build_command(&args).output().await?;

                    // git symbolic-ref returns a non-0 exit code if HEAD points
                    // to something other than a branch
                    if output.status.success() {
                        let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();

                        branches.push(Branch {
                            ref_name: name.into(),
                            is_head: true,
                            upstream: None,
                            most_recent_commit: None,
                        });
                    }
                }

                Ok(BranchesScanResult { branches, error })
            })
            .boxed()
    }

    fn worktrees(&self) -> BoxFuture<'_, Result<Vec<Worktree>, Exception>> {
        let git = self.git_binary();
        let main_worktree_path = original_repo_path_from_common_dir(&self.common_dir);
        self.executor
            .spawn(async move {
                let output = git.build_command(&["worktree", "list", "--porcelain"]).output().await?;
                if output.status.success() {
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    Ok(parse_worktrees_from_str(&stdout, main_worktree_path.as_deref()))
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    Err(exception!("git worktree list failed: {stderr}"))
                }
            })
            .boxed()
    }

    fn create_worktree(&self, target: CreateWorktreeTarget, path: PathBuf) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary();
        let mut args = vec![OsString::from("worktree"), OsString::from("add")];

        match &target {
            CreateWorktreeTarget::ExistingBranch { branch_name } => {
                args.push(OsString::from("--"));
                args.push(OsString::from(path.as_os_str()));
                args.push(OsString::from(branch_name));
            }
            CreateWorktreeTarget::NewBranch { branch_name, base_sha: start_point } => {
                args.push(OsString::from("-b"));
                args.push(OsString::from(branch_name));
                args.push(OsString::from("--"));
                args.push(OsString::from(path.as_os_str()));
                args.push(OsString::from(start_point.as_deref().unwrap_or("HEAD")));
            }
            CreateWorktreeTarget::Detached { base_sha: start_point } => {
                args.push(OsString::from("--detach"));
                args.push(OsString::from("--"));
                args.push(OsString::from(path.as_os_str()));
                args.push(OsString::from(start_point.as_deref().unwrap_or("HEAD")));
            }
        }

        self.executor
            .spawn(async move {
                fs::create_dir_all(path.parent().unwrap_or(&path))?;
                let output = git.build_command(&args).output().await?;
                if output.status.success() {
                    Ok(())
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    Err(exception!("git worktree add failed: {stderr}"))
                }
            })
            .boxed()
    }

    fn remove_worktree(&self, path: PathBuf, force: bool) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary();

        self.executor
            .spawn(async move {
                let mut args: Vec<OsString> = vec!["worktree".into(), "remove".into()];
                if force {
                    args.push("--force".into());
                }
                args.push("--".into());
                args.push(path.as_os_str().into());
                git.run(&args).await?;
                Ok::<_, Exception>(())
            })
            .boxed()
    }

    fn change_branch(&self, name: String) -> BoxFuture<'_, Result<(), Exception>> {
        let git_binary = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                let git_binary = git_binary?;
                let local_ref = format!("refs/heads/{name}");
                if git_binary.run(&["show-ref", "--verify", "--quiet", &local_ref]).await.is_ok() {
                    git_binary.run(&["checkout", &name]).await?;
                    return Ok::<_, Exception>(());
                }

                let remote_ref = format!("refs/remotes/{name}");
                if git_binary.run(&["show-ref", "--verify", "--quiet", &remote_ref]).await.is_ok() {
                    let name = match git_binary.run(&["symbolic-ref", &remote_ref]).await {
                        Ok(resolved) => resolved.strip_prefix("refs/remotes/").map(str::to_owned).unwrap_or(name),
                        Err(_) => name,
                    };
                    let (_, branch_name) =
                        name.split_once('/').ok_or_else(|| exception!("Unexpected branch format"))?;
                    let local_branch_ref = format!("refs/heads/{branch_name}");
                    if git_binary.run(&["show-ref", "--verify", "--quiet", &local_branch_ref]).await.is_ok() {
                        git_binary.run(&["branch", "--set-upstream-to", &name, branch_name]).await?;
                    } else {
                        git_binary.run(&["branch", "--track", branch_name, &name]).await?;
                    }

                    git_binary.run(&["checkout", branch_name]).await?;
                    return Ok::<_, Exception>(());
                }

                Err(exception!("Branch '{name}' not found"))
            })
            .boxed()
    }

    fn create_branch(&self, name: String, base_branch: Option<String>) -> BoxFuture<'_, Result<(), Exception>> {
        let git_binary = self.git_binary_in_worktree();

        self.executor
            .spawn(async move {
                let git_binary = git_binary?;
                let mut args = vec!["switch", "-c", &name];
                let base_branch_str;
                if let Some(ref base) = base_branch {
                    base_branch_str = base.clone();
                    args.push(&base_branch_str);
                }

                git_binary.run(&args).await?;
                Ok::<_, Exception>(())
            })
            .boxed()
    }

    fn rename_branch(&self, branch: String, new_name: String) -> BoxFuture<'_, Result<(), Exception>> {
        let git_binary = self.git_binary_in_worktree();

        self.executor
            .spawn(async move {
                let git_binary = git_binary?;
                git_binary.run(&["branch", "-m", &branch, &new_name]).await?;
                Ok::<_, Exception>(())
            })
            .boxed()
    }

    fn delete_branch(&self, is_remote: bool, name: String, force: bool) -> BoxFuture<'_, Result<(), Exception>> {
        let git_binary = self.git_binary_in_worktree();

        self.executor
            .spawn(async move {
                let git_binary = git_binary?;
                let flag = delete_branch_flag(is_remote, force);
                git_binary.run(&["branch", flag, &name]).await?;
                Ok::<_, Exception>(())
            })
            .boxed()
    }

    fn blame(&self, path: RepoPath, content: Rope, line_ending: LineEnding) -> BoxFuture<'_, Result<Blame, Exception>> {
        let git = self.git_binary_in_worktree();

        self.executor
            .spawn(async move {
                let git = git?;
                Blame::for_path(&git, &path, &content, line_ending).await
            })
            .boxed()
    }

    fn blame_at_revision(&self, path: RepoPath, revision: Oid) -> BoxFuture<'_, Result<Blame, Exception>> {
        let git = self.git_binary_in_worktree();

        self.executor
            .spawn(async move {
                let git = git?;
                Blame::for_path_at_revision(&git, &path, revision).await
            })
            .boxed()
    }

    fn diff_stat(&self, path_prefixes: &[RepoPath]) -> BoxFuture<'static, Result<GitDiffStat, Exception>> {
        let path_prefixes = path_prefixes.to_vec();
        let git_binary = self.git_binary_in_worktree();

        self.executor
            .spawn(async move {
                let git_binary = git_binary?;
                let output = git_binary.run(&diff_stat_args(&path_prefixes)).await?;
                Ok(parse_numstat(&output))
            })
            .boxed()
    }

    fn stage_paths(
        &self,
        paths: Vec<RepoPath>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                let git = git?;
                if !paths.is_empty() {
                    let output = git
                        .build_command(&["update-index", "--add", "--remove", "--"])
                        .envs(env.iter())
                        .args(paths.iter().map(|p| p.as_unix_str()))
                        .output()
                        .await?;
                    if !(output.status.success()) {
                        return Err(exception!("Failed to stage paths:\n{}", String::from_utf8_lossy(&output.stderr)));
                    }
                }
                Ok(())
            })
            .boxed()
    }

    fn unstage_paths(
        &self,
        paths: Vec<RepoPath>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();

        self.executor
            .spawn(async move {
                let git = git?;
                if !paths.is_empty() {
                    let output = git
                        .build_command(&["reset", "--quiet", "--"])
                        .envs(env.iter())
                        .args(paths.iter().map(RepoPath::as_std_path))
                        .output()
                        .await?;

                    if !(output.status.success()) {
                        return Err(exception!("Failed to unstage:\n{}", String::from_utf8_lossy(&output.stderr)));
                    }
                }
                Ok(())
            })
            .boxed()
    }

    fn stash_paths(
        &self,
        paths: Vec<RepoPath>,
        message: Option<String>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                let git = git?;
                let mut args = vec!["stash", "push", "--quiet", "--include-untracked"];
                if let Some(message) = message.as_deref() {
                    args.extend_from_slice(&["--message", message]);
                }
                args.push("--");
                let output = git
                    .build_command(&args)
                    .envs(env.iter())
                    .args(paths.iter().map(|p| p.as_unix_str()))
                    .output()
                    .await?;

                if !(output.status.success()) {
                    return Err(exception!("Failed to stash:\n{}", String::from_utf8_lossy(&output.stderr)));
                }
                Ok(())
            })
            .boxed()
    }

    fn stash_pop(
        &self,
        index: Option<usize>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                let git = git?;
                let mut args = vec!["stash".to_owned(), "pop".to_owned()];
                if let Some(index) = index {
                    args.push(format!("stash@{{{index}}}"));
                }
                let output = git.build_command(&args).envs(env.iter()).output().await?;

                if !(output.status.success()) {
                    return Err(exception!("Failed to stash pop:\n{}", String::from_utf8_lossy(&output.stderr)));
                }
                Ok(())
            })
            .boxed()
    }

    fn stash_apply(
        &self,
        index: Option<usize>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                let git = git?;
                let mut args = vec!["stash".to_owned(), "apply".to_owned()];
                if let Some(index) = index {
                    args.push(format!("stash@{{{index}}}"));
                }
                let output = git.build_command(&args).envs(env.iter()).output().await?;

                if !(output.status.success()) {
                    return Err(exception!("Failed to apply stash:\n{}", String::from_utf8_lossy(&output.stderr)));
                }
                Ok(())
            })
            .boxed()
    }

    fn stash_drop(
        &self,
        index: Option<usize>,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                let git = git?;
                let mut args = vec!["stash".to_owned(), "drop".to_owned()];
                if let Some(index) = index {
                    args.push(format!("stash@{{{index}}}"));
                }
                let output = git.build_command(&args).envs(env.iter()).output().await?;

                if !(output.status.success()) {
                    return Err(exception!("Failed to stash drop:\n{}", String::from_utf8_lossy(&output.stderr)));
                }
                Ok(())
            })
            .boxed()
    }

    fn commit(
        &self,
        message: SharedString,
        name_and_email: Option<(SharedString, SharedString)>,
        options: CommitOptions,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary_in_worktree();
        async move {
            let git = git?;
            let mut cmd = git.build_command(&["commit", "--quiet", "-m"]);
            cmd.envs(env.iter())
                .arg(message.as_str())
                .arg("--cleanup=strip")
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            if options.amend {
                cmd.arg("--amend");
            }

            if options.signoff {
                cmd.arg("--signoff");
            }

            if options.allow_empty {
                cmd.arg("--allow-empty");
            }

            if options.no_verify {
                cmd.arg("--no-verify");
            }

            if let Some((name, email)) = name_and_email {
                cmd.arg("--author").arg(format!("{name} <{email}>"));
            }

            run_git_command(cmd).await?;

            Ok(())
        }
        .boxed()
    }

    fn create_ref(&self, ref_name: String, commit: String) -> BoxFuture<'_, Result<(), Exception>> {
        self.edit_ref(RefEdit::Create { ref_name, commit })
    }

    fn delete_ref(&self, ref_name: String) -> BoxFuture<'_, Result<(), Exception>> {
        self.edit_ref(RefEdit::Delete { ref_name })
    }

    fn push(
        &self,
        branch_name: String,
        remote_branch_name: String,
        remote_name: String,
        set_upstream: bool,
        tags: bool,
        env: Arc<FxHashMap<String, String>>,
        _cx: AsyncApp,
    ) -> BoxFuture<'_, Result<RemoteCommandOutput, Exception>> {
        let working_directory = self.command_directory();
        let git_binary_path = self.git_binary_path.clone();
        async move {
            let git = GitBinary::new(git_binary_path, working_directory);
            let mut command = git.build_command(&["push"]);
            command
                .envs(env.iter())
                .args(push_flags(set_upstream, tags))
                .arg(remote_name)
                .arg(format!("{branch_name}:{remote_branch_name}"))
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            run_git_command(command).await
        }
        .boxed()
    }

    fn pull(
        &self,
        branch_name: Option<String>,
        remote_name: String,
        env: Arc<FxHashMap<String, String>>,
        _cx: AsyncApp,
    ) -> BoxFuture<'_, Result<RemoteCommandOutput, Exception>> {
        let working_directory = self.command_directory();
        let git_binary_path = self.git_binary_path.clone();
        async move {
            let git = GitBinary::new(git_binary_path, working_directory);
            let mut command = git.build_command(PULL_ARGS);
            command.envs(env.iter());
            command.arg(remote_name).args(branch_name).stdout(Stdio::piped()).stderr(Stdio::piped());

            run_git_command(command).await
        }
        .boxed()
    }

    fn rebase(
        &self,
        action: RebaseAction,
        env: Arc<FxHashMap<String, String>>,
    ) -> BoxFuture<'_, Result<RemoteCommandOutput, Exception>> {
        let working_directory = self.command_directory();
        let git_binary_path = self.git_binary_path.clone();
        async move {
            let git = GitBinary::new(git_binary_path, working_directory);
            let mut command = git.build_command(&["rebase", action.flag()]);
            // `--continue` would otherwise open an editor for the commit message.
            command.envs(env.iter()).env("GIT_EDITOR", "true").stdout(Stdio::piped()).stderr(Stdio::piped());

            run_git_command(command).await
        }
        .boxed()
    }

    fn fetch(
        &self,
        fetch_options: FetchOptions,
        env: Arc<FxHashMap<String, String>>,
        _cx: AsyncApp,
    ) -> BoxFuture<'_, Result<RemoteCommandOutput, Exception>> {
        let working_directory = self.command_directory();
        let remote_name = format!("{fetch_options}");
        let git_binary_path = self.git_binary_path.clone();
        async move {
            let git = GitBinary::new(git_binary_path, working_directory);
            let mut command = git.build_command(&["fetch", &remote_name]);
            command.envs(env.iter()).stdout(Stdio::piped()).stderr(Stdio::piped());

            run_git_command(command).await
        }
        .boxed()
    }

    fn get_push_remote(&self, branch: String) -> BoxFuture<'_, Result<Option<Remote>, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let output = git
                    .build_command(&["rev-parse", "--abbrev-ref"])
                    .arg(format!("{branch}@{{push}}"))
                    .output()
                    .await?;
                if !output.status.success() {
                    return Ok(None);
                }
                let remote_name = String::from_utf8_lossy(&output.stdout)
                    .split('/')
                    .next()
                    .map(|name| Remote { name: name.trim().to_owned().into() });

                Ok(remote_name)
            })
            .boxed()
    }

    fn get_branch_remote(&self, branch: String) -> BoxFuture<'_, Result<Option<Remote>, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let output =
                    git.build_command(&["config", "--get"]).arg(format!("branch.{branch}.remote")).output().await?;
                if !output.status.success() {
                    return Ok(None);
                }

                let remote_name = String::from_utf8_lossy(&output.stdout);
                Ok(Some(Remote { name: remote_name.trim().to_owned().into() }))
            })
            .boxed()
    }

    fn get_all_remotes(&self) -> BoxFuture<'_, Result<Vec<Remote>, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let output = git.build_command(&["remote", "-v"]).output().await?;

                if !(output.status.success()) {
                    return Err(exception!("Failed to get all remotes:\n{}", String::from_utf8_lossy(&output.stderr)));
                }
                let remote_names: HashSet<Remote> = String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .filter(|line| !line.is_empty())
                    .filter_map(|line| {
                        let mut split_line = line.split_whitespace();
                        let remote_name = split_line.next()?;

                        Some(Remote { name: remote_name.trim().to_owned().into() })
                    })
                    .collect();

                Ok(remote_names.into_iter().collect())
            })
            .boxed()
    }

    fn create_remote(&self, name: String, url: String) -> BoxFuture<'_, Result<(), Exception>> {
        let git_binary = self.git_binary();
        self.executor
            .spawn(async move {
                git_binary.run(&["remote", "add", &name, &url]).await?;
                Ok(())
            })
            .boxed()
    }

    fn check_for_pushed_commit(&self) -> BoxFuture<'_, Result<Vec<SharedString>, Exception>> {
        let git = self.git_binary_in_worktree();
        self.executor
            .spawn(async move {
                // Outputs remote tracking refs, e.g. `refs/remotes/origin/main`.
                let Ok(output) =
                    git?.run(&["for-each-ref", "--format=%(refname)", "--contains", "HEAD", "refs/remotes/"]).await
                else {
                    return Ok(Vec::new());
                };

                Ok(output
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.ends_with("/HEAD"))
                    .filter_map(|line| line.strip_prefix("refs/remotes/"))
                    .map(SharedString::from)
                    .collect())
            })
            .boxed()
    }

    fn default_branch(&self, include_remote_name: bool) -> BoxFuture<'_, Result<Option<SharedString>, Exception>> {
        let git = self.git_binary();
        self.executor
            .spawn(async move {
                let output = git
                    .run(&[
                        "for-each-ref",
                        "--format=%(refname)\t%(symref)",
                        "refs/remotes/upstream/HEAD",
                        "refs/remotes/origin/HEAD",
                        "refs/heads/",
                    ])
                    .await
                    .unwrap_or_default();
                let refs: FxHashMap<&str, &str> = output.lines().filter_map(|line| line.split_once('\t')).collect();

                if let Some(target) = refs.get("refs/remotes/upstream/HEAD") {
                    let strip_prefix = if include_remote_name { "refs/remotes/" } else { "refs/remotes/upstream/" };
                    if let Some(branch) = target.strip_prefix(strip_prefix) {
                        return Ok(Some(branch.into()));
                    }
                }

                if let Some(target) = refs.get("refs/remotes/origin/HEAD") {
                    let strip_prefix = if include_remote_name { "refs/remotes/" } else { "refs/remotes/origin/" };
                    if let Some(branch) = target.strip_prefix(strip_prefix) {
                        return Ok(Some(branch.into()));
                    }
                }

                let local_branch_exists = |branch: &str| refs.contains_key(format!("refs/heads/{branch}").as_str());

                if let Ok(default_branch) = git.run(&["config", "init.defaultBranch"]).await
                    && local_branch_exists(&default_branch)
                {
                    return Ok(Some(default_branch.into()));
                }

                if local_branch_exists("main") {
                    return Ok(Some("main".into()));
                }

                if local_branch_exists("master") {
                    return Ok(Some("master".into()));
                }

                Ok(None)
            })
            .boxed()
    }

    fn initial_graph_data(
        &self,
        log_source: LogSource,
        log_order: LogOrder,
        request_tx: Sender<Vec<Arc<InitialGraphCommitData>>>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary();

        async move {
            let log_source_args = log_source.get_args();
            let mut git_log_command = vec!["log", GRAPH_COMMIT_FORMAT, log_order.as_arg()];
            git_log_command.extend(log_source_args.iter().map(AsRef::as_ref));
            let mut command = git.build_command(&git_log_command);
            command.stdout(Stdio::piped());
            command.stderr(Stdio::piped());

            let mut child = command.spawn()?;
            let stdout = child.stdout.take().ok_or_else(|| exception!("failed to get stdout"))?;
            let stderr = child.stderr.take().ok_or_else(|| exception!("failed to get stderr"))?;
            let mut reader = BufReader::new(stdout);

            let mut line_buffer = String::new();
            let mut lines: Vec<String> = Vec::with_capacity(GRAPH_CHUNK_SIZE);

            loop {
                line_buffer.clear();
                let bytes_read = reader.read_line(&mut line_buffer).await?;

                if bytes_read == 0 {
                    if !lines.is_empty() {
                        let commits = parse_initial_graph_output(lines.iter().map(String::as_str));
                        if request_tx.send(commits).await.is_err() {
                            log::warn!("initial_graph_data: receiver dropped while sending commits");
                        }
                    }
                    break;
                }

                let line = line_buffer.trim_end_matches('\n').to_owned();
                lines.push(line);

                if lines.len() >= GRAPH_CHUNK_SIZE {
                    let commits = parse_initial_graph_output(lines.iter().map(String::as_str));
                    if request_tx.send(commits).await.is_err() {
                        log::warn!("initial_graph_data: receiver dropped while streaming commits");
                        break;
                    }
                    lines.clear();
                }
            }

            let status = child.status().await?;
            if !status.success() {
                let mut stderr_output = String::new();
                if let Err(error) = BufReader::new(stderr).read_to_string(&mut stderr_output).await {
                    log::error!("{error:#}");
                }

                if stderr_output.is_empty() {
                    return Err(exception!("git log command failed with {status}"));
                }
                return Err(exception!("git log command failed with {status}: {stderr_output}"));
            }
            Ok(())
        }
        .boxed()
    }

    fn search_commits(
        &self,
        log_source: LogSource,
        search_args: SearchCommitArgs,
        request_tx: Sender<Oid>,
    ) -> BoxFuture<'_, Result<(), Exception>> {
        let git = self.git_binary();

        async move {
            let log_source_args = log_source.get_args();
            let mut args = vec!["log", SEARCH_COMMIT_FORMAT];
            let hash_query = commit_hash_search_query(search_args.query.as_str()).map(str::to_ascii_lowercase);

            if hash_query.is_none() {
                args.push("--fixed-strings");
                args.push("--regexp-ignore-case");
                args.push("--grep");
                args.push(search_args.query.as_str());
            }

            args.extend(log_source_args.iter().map(AsRef::as_ref));
            let mut command = git.build_command(&args);
            command.stdout(Stdio::piped());
            command.stderr(Stdio::null());

            let mut child = command.spawn()?;
            let stdout = child.stdout.take().ok_or_else(|| exception!("failed to get stdout"))?;
            let mut reader = BufReader::new(stdout);

            let mut line_buffer = String::new();

            loop {
                line_buffer.clear();
                let bytes_read = reader.read_line(&mut line_buffer).await?;

                if bytes_read == 0 {
                    break;
                }

                let sha = line_buffer.trim_end_matches('\n');
                if let Some(hash_query) = hash_query.as_ref()
                    && !sha.to_ascii_lowercase().starts_with(hash_query)
                {
                    continue;
                }

                if let Ok(oid) = Oid::from_str(sha)
                    && request_tx.send(oid).await.is_err()
                {
                    break;
                }
            }

            child.status().await?;
            Ok(())
        }
        .boxed()
    }

    fn commit_data_reader(&self) -> Result<CommitDataReader, Exception> {
        let git_binary = self.git_binary();

        let (request_tx, request_rx) = async_channel::bounded::<CommitDataRequest>(64);

        let task = self.executor.spawn(async move {
            if let Err(error) = run_commit_data_reader(git_binary, request_rx).await {
                log::error!("commit data reader failed: {error:?}");
            }
        });

        Ok(CommitDataReader { request_tx, _task: task })
    }
}

async fn run_commit_data_reader(
    git: GitBinary,
    request_rx: async_channel::Receiver<CommitDataRequest>,
) -> Result<(), Exception> {
    const MAX_BATCH_SIZE: usize = 64;

    let mut process = git
        .build_command(&["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| exception!(source = error, "starting git cat-file --batch process"))?;

    let mut stdin = BufWriter::new(process.stdin.take().ok_or_else(|| exception!("no stdin"))?);
    let mut stdout = BufReader::new(process.stdout.take().ok_or_else(|| exception!("no stdout"))?);

    while let Ok(first_request) = request_rx.recv().await {
        let mut pending_requests = vec![first_request];

        while pending_requests.len() < MAX_BATCH_SIZE {
            match request_rx.try_recv() {
                Ok(request) => pending_requests.push(request),
                Err(_) => break,
            }
        }

        for request in &pending_requests {
            stdin.write_all(request.sha.to_string().as_bytes()).await?;
            stdin.write_all(b"\n").await?;
        }
        stdin.flush().await?;

        for request in pending_requests {
            let result = read_single_commit_response(&mut stdout, &request.sha).await;
            request.response_tx.send(result).ok();
        }
    }

    drop(stdin);
    process.kill().ok();

    Ok(())
}

async fn read_single_commit_response<R: AsyncBufRead + Unpin>(
    stdout: &mut R,
    sha: &Oid,
) -> Result<CommitData, Exception> {
    let mut header_bytes = Vec::new();
    stdout.read_until(b'\n', &mut header_bytes).await?;
    let header_line = String::from_utf8_lossy(&header_bytes);

    let parts: Vec<&str> = header_line.trim().split(' ').collect();
    if parts.len() < 3 {
        return Err(exception!("invalid cat-file header: {header_line}"));
    }

    let object_type = parts[1];
    if object_type == "missing" {
        return Err(exception!("object not found: {sha}"));
    }

    if object_type != "commit" {
        return Err(exception!("expected commit object, got {object_type}"));
    }

    let size: usize =
        parts[2].parse().map_err(|error| exception!(source = error, "invalid object size: {}", parts[2]))?;

    let mut content = vec![0_u8; size];
    stdout.read_exact(&mut content).await?;

    let mut newline = [0_u8; 1];
    stdout.read_exact(&mut newline).await?;

    let content_str = String::from_utf8_lossy(&content);
    Ok(parse_cat_file_commit(*sha, &content_str))
}

fn parse_initial_graph_output<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<Arc<InitialGraphCommitData>> {
    lines
        .filter(|line| !line.is_empty())
        .filter_map(|line| {
            // Format: "SHA\x00PARENT1 PARENT2...\x00REF1, REF2, ..."
            let mut parts = line.split('\x00');

            let sha = Oid::from_str(parts.next()?).ok()?;
            let parents_str = parts.next()?;
            let parents = parents_str.split_whitespace().filter_map(|p| Oid::from_str(p).ok()).collect();

            let ref_names_str = parts.next().unwrap_or("");
            let ref_names = if ref_names_str.is_empty() {
                Vec::new()
            } else {
                ref_names_str
                    .split(", ")
                    .filter(|decoration| *decoration != "grafted" && *decoration != "replaced")
                    .map(|s| SharedString::from(s.to_owned()))
                    .collect()
            };

            Some(Arc::new(InitialGraphCommitData { sha, parents, ref_names }))
        })
        .collect()
}

fn git_status_args(path_prefixes: &[RepoPath]) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("status"),
        OsString::from("--porcelain=v1"),
        OsString::from("--untracked-files=all"),
        OsString::from("--no-renames"),
        OsString::from("-z"),
        OsString::from("--"),
    ];
    args.extend(path_prefixes.iter().map(|path_prefix| {
        if path_prefix.is_empty() { Path::new(".").into() } else { path_prefix.as_std_path().into() }
    }));
    args
}

/// Always rebase, and let git stash and reapply uncommitted changes itself so
/// a mid-rebase stop keeps track of them.
const PULL_ARGS: &[&str] = &["pull", "--rebase", "--autostash"];

async fn run_git_command(mut command: Command) -> Result<RemoteCommandOutput, Exception> {
    // Override inherited prompt helpers as well as terminal input.
    command
        // An ssh `ControlPersist` master outlives the app in its coalition,
        // which makes macOS show the quit app as still running.
        .env("GIT_SSH_COMMAND", "ssh -o ControlPersist=no")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null());
    let output = command.output().await?;
    if !(output.status.success()) {
        return Err(exception!("{}", String::from_utf8_lossy(&output.stderr)));
    }
    Ok(RemoteCommandOutput {
        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
    })
}

fn parse_branch_input(input: &str) -> Vec<Branch> {
    let mut branches = Vec::new();
    for line in input.split('\n') {
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('\x00');
        let Some(head) = fields.next() else {
            continue;
        };
        let Some(head_sha) = fields.next().map(|f| f.to_owned().into()) else {
            continue;
        };
        let Some(parent_sha) = fields.next().map(str::to_owned) else {
            continue;
        };
        let Some(ref_name) = fields.next().map(|f| f.to_owned().into()) else {
            continue;
        };
        let Some(upstream_name) = fields.next().map(str::to_owned) else {
            continue;
        };
        let Some(upstream_tracking) = fields.next().and_then(|f| parse_upstream_track(f).ok()) else {
            continue;
        };
        let Some(commiterdate) = fields.next().and_then(|f| f.parse::<i64>().ok()) else {
            continue;
        };
        let Some(author_name) = fields.next().map(|f| f.to_owned().into()) else {
            continue;
        };
        let Some(subject) = fields.next().map(|f| f.to_owned().into()) else {
            continue;
        };

        branches.push(Branch {
            is_head: head == "*",
            ref_name,
            most_recent_commit: Some(CommitSummary {
                sha: head_sha,
                subject,
                commit_timestamp: commiterdate,
                author_name,
                has_parent: !parent_sha.is_empty(),
            }),
            upstream: if upstream_name.is_empty() {
                None
            } else {
                Some(Upstream { ref_name: upstream_name.into(), tracking: upstream_tracking })
            },
        });
    }

    branches
}

fn format_branch_scan_error(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().replace('\n', " ");
    if stderr.is_empty() { format!("git for-each-ref exited with {}", output.status) } else { stderr }
}

fn parse_upstream_track(upstream_track: &str) -> Result<UpstreamTracking, Exception> {
    if upstream_track.is_empty() {
        return Ok(UpstreamTracking::Tracked(UpstreamTrackingStatus { ahead: 0, behind: 0 }));
    }

    let upstream_track = upstream_track.strip_prefix("[").ok_or_else(|| exception!("missing ["))?;
    let upstream_track = upstream_track.strip_suffix("]").ok_or_else(|| exception!("missing ["))?;
    let mut ahead: u32 = 0;
    let mut behind: u32 = 0;
    for component in upstream_track.split(", ") {
        if component == "gone" {
            return Ok(UpstreamTracking::Gone);
        }
        if let Some(ahead_num) = component.strip_prefix("ahead ") {
            ahead = ahead_num.parse::<u32>()?;
        }
        if let Some(behind_num) = component.strip_prefix("behind ") {
            behind = behind_num.parse::<u32>()?;
        }
    }
    Ok(UpstreamTracking::Tracked(UpstreamTrackingStatus { ahead, behind }))
}

/// Line stats of the working tree against HEAD.
fn diff_stat_args(path_prefixes: &[RepoPath]) -> Vec<String> {
    let mut args: Vec<String> = vec!["diff".into(), "--numstat".into(), "--no-renames".into(), "HEAD".into()];
    if !path_prefixes.is_empty() {
        args.push("--".into());
        args.extend(path_prefixes.iter().map(|p| p.as_std_path().to_string_lossy().into_owned()));
    }
    args
}

fn parse_numstat(output: &str) -> GitDiffStat {
    let mut entries = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(added_str), Some(deleted_str), Some(path_str)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Ok(added) = added_str.parse::<u32>() else {
            continue;
        };
        let Ok(deleted) = deleted_str.parse::<u32>() else {
            continue;
        };
        let Ok(path) = RepoPath::new(path_str) else {
            continue;
        };
        entries.push((path, DiffStat { added, deleted }));
    }
    entries.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
    entries.dedup_by(|(a, _), (b, _)| a == b);

    GitDiffStat { entries: entries.into() }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitAccess {
    Yes,
    /// Git refuses the repository: `.git` belongs to another user and the directory isn't in
    /// `safe.directory`.
    No,
}

/// Git translates the ownership message, but every version and translation keeps the
/// `safe.directory` hint. Any other failure is a real error.
fn access_from_failed_rev_parse(output: &Output) -> Result<GitAccess, Exception> {
    if String::from_utf8_lossy(&output.stderr).contains("--add safe.directory") {
        Ok(GitAccess::No)
    } else {
        Err(command_error(output))
    }
}

#[cfg(test)]
mod tests {
    use std::process::ExitStatus;
    use std::process::Output;

    use super::GitAccess;
    use super::RebaseAction;
    use super::access_from_failed_rev_parse;
    use super::push_flags;

    #[test]
    fn commit_range_diff_args_compare_two_trees() {
        assert_eq!(
            super::commit_range_diff_args("base", "head"),
            ["diff-tree", "-r", "-z", "--no-renames", "--raw", "--no-abbrev", "base", "head"]
        );
    }

    #[test]
    fn nearest_branch_args_name_branches_only() {
        let args = super::nearest_branch_args("abc");
        assert_eq!(args[0], "name-rev");
        assert_eq!(args[6], "abc");
        assert!(args.contains(&"--refs=refs/heads/*") && args.contains(&"--refs=refs/remotes/*"));
        assert!(args.contains(&"--exclude=refs/remotes/*/HEAD"));
    }

    #[test]
    fn parse_name_rev_drops_the_remotes_prefix() {
        assert_eq!(super::parse_name_rev("remotes/gpui/main~3\n").as_deref(), Some("gpui/main~3"));
        assert_eq!(super::parse_name_rev("main\n").as_deref(), Some("main"));
        assert_eq!(super::parse_name_rev("undefined\n"), None);
        assert_eq!(super::parse_name_rev(""), None);
    }

    #[test]
    fn parse_rev_list_keeps_order_and_skips_other_lines() {
        let newer = "1111111111111111111111111111111111111111";
        let older = "2222222222222222222222222222222222222222";
        let commits = super::parse_rev_list(&format!("{newer}\nnot a sha\n{older}\n"));
        assert_eq!(commits, [newer.parse().unwrap(), older.parse().unwrap()]);
        assert!(super::parse_rev_list("").is_empty());
    }

    #[test]
    fn diff_stat_args_compare_worktree_with_head() {
        assert_eq!(super::diff_stat_args(&[]), ["diff", "--numstat", "--no-renames", "HEAD"]);
        let paths = [super::RepoPath::new("src/a.rs").unwrap(), super::RepoPath::new("b").unwrap()];
        assert_eq!(super::diff_stat_args(&paths), ["diff", "--numstat", "--no-renames", "HEAD", "--", "src/a.rs", "b"]);
    }

    #[test]
    fn failed_rev_parse_is_no_access_only_with_safe_directory_hint() {
        let access = |stderr: &str| {
            access_from_failed_rev_parse(&Output {
                status: ExitStatus::default(),
                stdout: Vec::new(),
                stderr: stderr.as_bytes().to_vec(),
            })
            .map_err(|error| error.message)
        };
        assert_eq!(
            access(concat!(
                "fatal : propriétaire douteux détecté dans le dépôt à '/repo'\n",
                "\tgit config --global --add safe.directory /repo\n"
            )),
            Ok(GitAccess::No)
        );
        assert_eq!(
            access(concat!(
                "fatal: unsafe repository ('/repo' is owned by someone else)\n",
                "\tgit config --global --add safe.directory /repo\n"
            )),
            Ok(GitAccess::No)
        );
        assert_eq!(
            access("fatal: not a git repository: '/home/user/safe.directory/.git'\n"),
            Err("git command failed, exit status: 0:\nfatal: not a git repository: '/home/user/safe.directory/.git'\n"
                .to_owned())
        );
    }

    #[test]
    fn rebase_action() {
        assert_eq!(RebaseAction::Continue.flag(), "--continue");
        assert_eq!(RebaseAction::Abort.flag(), "--abort");
        assert_eq!(RebaseAction::Continue.name(), "rebase continue");
        assert_eq!(RebaseAction::Abort.name(), "rebase abort");
    }

    #[test]
    fn push_flags_works() {
        let flags = |set_upstream, tags| push_flags(set_upstream, tags).collect::<Vec<_>>();
        assert!(flags(false, false).is_empty());
        assert_eq!(flags(false, true), ["--tags"]);
        assert_eq!(flags(true, false), ["--set-upstream"]);
        assert_eq!(flags(true, true), ["--set-upstream", "--tags"]);
    }
}
