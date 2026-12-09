use std::ops::Range;

use async_macos::command::Stdio;
use exception::Exception;
use exception::exception;
use futures::AsyncWriteExt as _;
use futures::TryFutureExt as _;
use futures::io::AsyncBufReadExt as _;
use futures::io::AsyncReadExt as _;
use futures::io::BufReader;
use futures::try_join;
use rope::Rope;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use serde::Deserialize;
use serde::Serialize;
use text::LineEnding;
use time::OffsetDateTime;
use time::UtcOffset;
use time::macros::format_description;

use crate::Oid;
use crate::RepoPath;
use crate::binary::GitBinary;
use crate::commit::get_messages;
use crate::commit::get_tag_names;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blame {
    pub entries: Vec<BlameEntry>,
    pub messages: FxHashMap<Oid, String>,
    pub tag_names: FxHashMap<Oid, Vec<String>>,
}

impl Blame {
    pub(crate) async fn for_path(
        git: &GitBinary,
        path: &RepoPath,
        content: &Rope,
        line_ending: LineEnding,
    ) -> Result<Self, Exception> {
        let entries = run_git_blame(git, path, BlameSource::Contents(content, line_ending)).await?;
        Self::with_commit_details(git, entries).await
    }

    pub(crate) async fn for_path_at_revision(
        git: &GitBinary,
        path: &RepoPath,
        revision: Oid,
    ) -> Result<Self, Exception> {
        let entries = run_git_blame(git, path, BlameSource::Revision(revision)).await?;
        Self::with_commit_details(git, entries).await
    }

    async fn with_commit_details(git: &GitBinary, mut entries: Vec<BlameEntry>) -> Result<Self, Exception> {
        let mut unique_shas = FxHashSet::default();

        for entry in &mut entries {
            unique_shas.insert(entry.sha);
        }

        let shas = unique_shas.into_iter().collect::<Vec<_>>();
        let (messages, tag_names) = try_join!(
            get_messages(git, &shas).map_err(|error| exception!("failed to get commit messages", source = error)),
            async {
                match get_tag_names(git, &shas).await {
                    Ok(tag_names) => Ok(tag_names),
                    Err(error) => {
                        log::warn!("failed to get commit tag names: {error:#}");
                        Ok(FxHashMap::default())
                    }
                }
            },
        )?;

        entries.sort_unstable_by_key(|entry| entry.range.start);
        Ok(Self { entries, messages, tag_names })
    }
}

const GIT_BLAME_NO_COMMIT_ERROR: &str = "fatal: no such ref: HEAD";
const GIT_BLAME_NO_PATH: &str = "fatal: no such path";
const BLAME_PARSE_YIELD_INTERVAL: usize = 512;

#[derive(Clone, Copy)]
enum BlameSource<'a> {
    Contents(&'a Rope, LineEnding),
    Revision(Oid),
}

async fn run_git_blame(
    git: &GitBinary,
    path: &RepoPath,
    source: BlameSource<'_>,
) -> Result<Vec<BlameEntry>, Exception> {
    let mut child = {
        let mut args = vec!["blame", "--incremental"];
        let revision_string;
        match source {
            BlameSource::Contents(..) => args.extend(["--contents", "-"]),
            BlameSource::Revision(revision) => {
                revision_string = revision.to_string();
                args.push(&revision_string);
            }
        }
        args.push("--");
        git.build_command(&args)
            .arg(path.as_unix_str())
            .stdin(if matches!(source, BlameSource::Contents(..)) { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| exception!("starting git blame process", source = error))?
    };

    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or_else(|| exception!("failed to get stdout from git blame command"))?;
    let stderr = child.stderr.take().ok_or_else(|| exception!("failed to get stderr from git blame command"))?;

    let write_stdin = async move {
        if let BlameSource::Contents(contents, line_ending) = source {
            let mut stdin = stdin.ok_or_else(|| exception!("failed to get pipe to stdin of git blame command"))?;
            for chunk in text::chunks_with_line_ending(contents, line_ending) {
                stdin.write_all(chunk.as_bytes()).await?;
            }
            stdin.flush().await?;
        }
        Ok::<_, Exception>(())
    };

    let read_stdout = async move {
        let mut parser = GitBlameParser::new();
        let mut reader = BufReader::new(stdout);
        let mut line_buffer = String::new();
        let mut lines_read = 0;

        loop {
            line_buffer.clear();
            let bytes_read = reader
                .read_line(&mut line_buffer)
                .await
                .map_err(|error| exception!("reading git blame stdout", source = error))?;
            if bytes_read == 0 {
                break;
            }

            let line = line_buffer.trim_end_matches(&['\r', '\n'][..]);
            parser.push_line(line)?;
            lines_read += 1;

            if lines_read % BLAME_PARSE_YIELD_INTERVAL == 0 {
                async_macos::yield_now().await;
            }
        }

        Ok(parser.entries)
    };

    let read_stderr = async move {
        let mut stderr_output = String::new();
        BufReader::new(stderr)
            .read_to_string(&mut stderr_output)
            .await
            .map_err(|error| exception!("reading git blame stderr", source = error))?;
        Ok::<_, Exception>(stderr_output)
    };

    let wait_for_status =
        async { child.status().await.map_err(|error| exception!("waiting for git blame process", source = error)) };

    // Git closes stdin when it exits early, so its status is checked before the write error.
    let (write_result, entries, stderr, status) =
        try_join!(async { Ok::<_, Exception>(write_stdin.await) }, read_stdout, read_stderr, wait_for_status)?;

    if !status.success() {
        let trimmed = stderr.trim();
        if trimmed == GIT_BLAME_NO_COMMIT_ERROR || trimmed.contains(GIT_BLAME_NO_PATH) {
            return Ok(Vec::new());
        }
        return Err(exception!(format!("git blame process failed: {stderr}")));
    }
    write_result.map_err(|error| exception!("writing contents to git blame", source = error))?;

    Ok(entries)
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct BlameEntry {
    pub sha: Oid,

    pub range: Range<u32>,

    pub original_line_number: u32,

    pub author: Option<String>,
    pub author_mail: Option<String>,
    pub author_time: Option<i64>,
    pub author_tz: Option<String>,

    pub committer_name: Option<String>,
    pub committer_email: Option<String>,
    pub committer_time: Option<i64>,
    pub committer_tz: Option<String>,

    pub summary: Option<String>,

    pub previous: Option<String>,
    pub filename: String,

    #[serde(default)]
    pub boundary: bool,
}

impl BlameEntry {
    // Parses an entry's first line: `<40-byte-hex-sha1> <sourceline> <resultline> <num-lines>`.
    fn new_from_blame_line(line: &str) -> Result<BlameEntry, Exception> {
        let mut parts = line.split_whitespace();

        let sha = parts.next().and_then(|line| line.parse::<Oid>().ok()).ok_or_else(|| exception!("parsing sha"))?;

        let original_line_number = parts
            .next()
            .and_then(|line| line.parse::<u32>().ok())
            .ok_or_else(|| exception!("parsing original line number"))?;
        let final_line_number = parts
            .next()
            .and_then(|line| line.parse::<u32>().ok())
            .ok_or_else(|| exception!("parsing final line number"))?;

        let line_count =
            parts.next().and_then(|line| line.parse::<u32>().ok()).ok_or_else(|| exception!("parsing line count"))?;

        let start_line = final_line_number.saturating_sub(1);
        let end_line = start_line + line_count;
        let range = start_line..end_line;

        Ok(Self {
            sha,
            range,
            original_line_number,
            author: None,
            author_mail: None,
            author_time: None,
            author_tz: None,
            committer_name: None,
            committer_email: None,
            committer_time: None,
            committer_tz: None,
            summary: None,
            previous: None,
            filename: String::new(),
            boundary: false,
        })
    }

    fn previous_sha_and_filename(&self) -> Option<(Oid, &str)> {
        let (sha, filename) = self.previous.as_deref()?.split_once(' ')?;
        Some((sha.parse().ok()?, filename))
    }

    pub fn revision_target(&self, highlighted_sha: Option<Oid>) -> Option<(Oid, RepoPath)> {
        if self.sha.is_zero() || Some(self.sha) == highlighted_sha {
            return None;
        }
        Some((self.sha, RepoPath::new(&self.filename).ok()?))
    }

    pub fn previous_revision_target(&self) -> Option<(Oid, RepoPath)> {
        let (sha, filename) = self.previous_sha_and_filename()?;
        Some((sha, RepoPath::new(filename).ok()?))
    }

    pub fn author_offset_date_time(&self) -> Result<OffsetDateTime, Exception> {
        if let (Some(author_time), Some(author_tz)) = (self.author_time, &self.author_tz) {
            let format = format_description!("[offset_hour][offset_minute]");
            let offset = UtcOffset::parse(author_tz, &format)?;
            let date_time_utc = OffsetDateTime::from_unix_timestamp(author_time)?;

            Ok(date_time_utc.to_offset(offset))
        } else {
            // Directly return current time in UTC if there's no committer time or timezone
            Ok(OffsetDateTime::now_utc())
        }
    }
}

// Entries start with the sha line and end with `filename`; repeats of an already printed
// sha omit the signature lines. Line numbers are 1-indexed.
struct GitBlameParser {
    entries: Vec<BlameEntry>,
    index: FxHashMap<Oid, usize>,
    current_entry: Option<BlameEntry>,
}

impl GitBlameParser {
    fn new() -> Self {
        Self { entries: Vec::new(), index: FxHashMap::default(), current_entry: None }
    }

    fn push_line(&mut self, line: &str) -> Result<(), Exception> {
        let mut done = false;

        match &mut self.current_entry {
            None => {
                let mut new_entry = BlameEntry::new_from_blame_line(line)?;

                if let Some(existing_entry) = self.index.get(&new_entry.sha).and_then(|slot| self.entries.get(*slot)) {
                    new_entry.author.clone_from(&existing_entry.author);
                    new_entry.author_mail.clone_from(&existing_entry.author_mail);
                    new_entry.author_time = existing_entry.author_time;
                    new_entry.author_tz.clone_from(&existing_entry.author_tz);
                    new_entry.committer_name.clone_from(&existing_entry.committer_name);
                    new_entry.committer_email.clone_from(&existing_entry.committer_email);
                    new_entry.committer_time = existing_entry.committer_time;
                    new_entry.committer_tz.clone_from(&existing_entry.committer_tz);
                    new_entry.summary.clone_from(&existing_entry.summary);
                    new_entry.boundary = existing_entry.boundary;
                }

                self.current_entry.replace(new_entry);
            }
            Some(entry) => {
                if line == "boundary" {
                    entry.boundary = true;
                    return Ok(());
                }
                let Some((key, value)) = line.split_once(' ') else {
                    return Ok(());
                };
                let is_committed = !entry.sha.is_zero();
                match key {
                    "filename" => {
                        entry.filename = unquote_git_path(value);
                        done = true;
                    }
                    "previous" => {
                        entry.previous = Some(match value.split_once(' ') {
                            Some((sha, filename)) => {
                                format!("{sha} {}", unquote_git_path(filename))
                            }
                            None => value.into(),
                        });
                    }

                    "summary" if is_committed => entry.summary = Some(value.into()),
                    "author" if is_committed => entry.author = Some(value.into()),
                    "author-mail" if is_committed => entry.author_mail = Some(value.into()),
                    "author-time" if is_committed => entry.author_time = Some(value.parse::<i64>()?),
                    "author-tz" if is_committed => entry.author_tz = Some(value.into()),

                    "committer" if is_committed => entry.committer_name = Some(value.into()),
                    "committer-mail" if is_committed => entry.committer_email = Some(value.into()),
                    "committer-time" if is_committed => entry.committer_time = Some(value.parse::<i64>()?),
                    "committer-tz" if is_committed => entry.committer_tz = Some(value.into()),
                    _ => {}
                }
            }
        }

        if done {
            self.push_current_entry();
        }

        Ok(())
    }

    fn push_current_entry(&mut self) {
        let Some(entry) = self.current_entry.take() else {
            return;
        };

        self.index.insert(entry.sha, self.entries.len());

        // We only want annotations that have a commit.
        if !entry.sha.is_zero() {
            self.entries.push(entry);
        }
    }
}

fn unquote_git_path(value: &str) -> String {
    let Some(quoted) = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')) else {
        return value.to_owned();
    };
    let mut bytes = Vec::with_capacity(quoted.len());
    let mut input = quoted.bytes().peekable();
    while let Some(byte) = input.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        match input.next() {
            Some(b'a') => bytes.push(0x07),
            Some(b'b') => bytes.push(0x08),
            Some(b'f') => bytes.push(0x0c),
            Some(b'n') => bytes.push(b'\n'),
            Some(b'r') => bytes.push(b'\r'),
            Some(b't') => bytes.push(b'\t'),
            Some(b'v') => bytes.push(0x0b),
            Some(digit @ b'0'..=b'7') => {
                let mut octal = u32::from(digit - b'0');
                for _ in 0..2 {
                    match input.peek() {
                        Some(&next @ b'0'..=b'7') if octal * 8 + u32::from(next - b'0') <= 0xff => {
                            octal = octal * 8 + u32::from(next - b'0');
                            input.next();
                        }
                        _ => break,
                    }
                }
                bytes.push(octal as u8);
            }
            Some(other) => bytes.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
