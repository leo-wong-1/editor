use std::iter;
use std::str::FromStr as _;

use exception::Exception;
use exception::exception;
use gpui::SharedString;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;

use crate::Oid;
use crate::binary::GitBinary;
use crate::status::StatusCode;

#[derive(Clone, Debug, Default)]
pub struct ParsedCommitMessage {
    pub message: SharedString,
}

pub(crate) async fn get_messages(git: &GitBinary, shas: &[Oid]) -> Result<FxHashMap<Oid, String>, Exception> {
    if shas.is_empty() {
        return Ok(FxHashMap::default());
    }

    let output = { get_messages_impl(git, shas).await? };

    Ok(shas.iter().copied().zip(output).collect::<FxHashMap<Oid, String>>())
}

pub(crate) async fn get_tag_names(git: &GitBinary, shas: &[Oid]) -> Result<FxHashMap<Oid, Vec<String>>, Exception> {
    if shas.is_empty() {
        return Ok(FxHashMap::default());
    }

    let output = git
        .build_command(&[
            "for-each-ref",
            "refs/tags",
            "--sort=-creatordate",
            "--format=%(objectname)%00%(*objectname)%00%(refname:short)",
        ])
        .output()
        .await
        .map_err(|error| exception!("starting git for-each-ref process", source = error))?;
    if !(output.status.success()) {
        return Err(exception!(format!(
            "'git for-each-ref' failed with error {:?}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }

    Ok(parse_tag_names(&String::from_utf8_lossy(&output.stdout), shas))
}

fn parse_tag_names(output: &str, shas: &[Oid]) -> FxHashMap<Oid, Vec<String>> {
    let shas = shas.iter().copied().collect::<FxHashSet<_>>();
    let mut result = FxHashMap::<Oid, Vec<String>>::default();

    for line in output.lines() {
        let mut fields = line.split('\0');
        let object_sha = fields.next();
        let peeled_sha = fields.next().filter(|sha| !sha.is_empty());
        let Some(sha) = peeled_sha.or(object_sha).and_then(|sha| Oid::from_str(sha).ok()) else {
            continue;
        };
        let Some(tag_name) = fields.next().filter(|tag_name| !tag_name.is_empty()) else {
            continue;
        };
        result.entry(sha).or_default().push(tag_name.to_owned());
    }

    result.retain(|sha, _| shas.contains(sha));
    result
}

async fn get_messages_impl(git: &GitBinary, shas: &[Oid]) -> Result<Vec<String>, Exception> {
    const MARKER: &str = "<MARKER>";
    let output = git
        .build_command(&["show"])
        .arg("-s")
        .arg(format!("--format=%B{MARKER}"))
        .args(shas.iter().map(ToString::to_string))
        .output()
        .await
        .map_err(|error| exception!("starting git show process", source = error))?;
    if !(output.status.success()) {
        return Err(exception!(format!("'git show' failed with error {:?}", String::from_utf8_lossy(&output.stderr))));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim()
        .split_terminator(MARKER)
        .map(|str| str.trim().replace('<', "&lt;").replace('>', "&gt;"))
        .collect::<Vec<_>>())
}

const GITLINK_MODE: &str = "160000";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CommitDiffObjectKind {
    Blob,
    Gitlink,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CommitDiffObject<'a> {
    pub(crate) oid: &'a str,
    pub(crate) kind: CommitDiffObjectKind,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CommitDiffEntry<'a> {
    pub(crate) path: &'a str,
    status: StatusCode,
    pub(crate) old_object: Option<CommitDiffObject<'a>>,
    pub(crate) new_object: Option<CommitDiffObject<'a>>,
}

/// Parses the output of `git diff --raw --no-abbrev -z`.
pub(crate) fn parse_git_diff_raw(content: &str) -> impl Iterator<Item = Result<CommitDiffEntry<'_>, Exception>> {
    let mut parts = content.split('\0');
    iter::from_fn(move || {
        let metadata = parts.next()?;
        if metadata.is_empty() {
            return None;
        }

        let Some(path) = parts.next() else {
            return Some(Err(exception!("raw diff is missing the path")));
        };
        Some(parse_git_diff_raw_entry(metadata, path))
    })
}

fn parse_git_diff_raw_entry<'a>(metadata: &'a str, path: &'a str) -> Result<CommitDiffEntry<'a>, Exception> {
    let mut fields = metadata
        .strip_prefix(':')
        .ok_or_else(|| exception!("raw diff metadata is missing its ':' prefix"))?
        .split_ascii_whitespace();
    let old_mode = fields.next().ok_or_else(|| exception!("raw diff is missing the old mode"))?;
    let new_mode = fields.next().ok_or_else(|| exception!("raw diff is missing the new mode"))?;
    let old_oid = fields.next().ok_or_else(|| exception!("raw diff is missing the old object ID"))?;
    let new_oid = fields.next().ok_or_else(|| exception!("raw diff is missing the new object ID"))?;
    let status = match fields.next() {
        Some("M") => StatusCode::Modified,
        Some("T") => StatusCode::TypeChanged,
        Some("A") => StatusCode::Added,
        Some("D") => StatusCode::Deleted,
        Some(status) => return Err(exception!(format!("unsupported raw diff status {status}"))),
        None => return Err(exception!("raw diff is missing the status")),
    };

    Ok(CommitDiffEntry {
        path,
        status,
        old_object: (!old_oid.bytes().all(|byte| byte == b'0')).then(|| CommitDiffObject {
            oid: old_oid,
            kind: if old_mode == GITLINK_MODE { CommitDiffObjectKind::Gitlink } else { CommitDiffObjectKind::Blob },
        }),
        new_object: (!new_oid.bytes().all(|byte| byte == b'0')).then(|| CommitDiffObject {
            oid: new_oid,
            kind: if new_mode == GITLINK_MODE { CommitDiffObjectKind::Gitlink } else { CommitDiffObjectKind::Blob },
        }),
    })
}
