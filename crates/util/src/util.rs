use std::env;
use std::ffi::CStr;
use std::io;
use std::iter;
use std::mem::MaybeUninit;
use std::path::Path;
use std::ptr;

pub mod fs;

pub mod process;

pub mod shell;

pub mod shell_builder;

pub mod shell_env;

pub mod disambiguate;
pub mod markdown;
pub mod path_list;
pub mod paths;
pub mod size;
mod string;

use std::cmp;
use std::cmp::Ordering;
use std::ops::Range;
use std::ops::RangeInclusive;
use std::sync::LazyLock;

use anyhow::Result;
use gpui_util::ResultExt as _;
use itertools::Either;
use regex::Regex;

pub use self::shell::get_system_shell;

/// Removes characters from the end of the string if its length is greater than `max_chars` and
/// appends "..." to the string. Returns string unchanged if its length is smaller than max_chars.
pub fn truncate_and_trailoff(s: &str, max_chars: usize) -> String {
    // If the string's byte length is <= max_chars, walking the string can be skipped since the
    // number of chars is <= the number of bytes.
    if s.len() <= max_chars {
        return s.to_owned();
    }
    let truncation_ix = s.char_indices().map(|(i, _)| i).nth(max_chars);
    match truncation_ix {
        Some(index) => s[..index].to_string() + "…",
        _ => s.to_owned(),
    }
}

/// Removes characters from the front of the string if its length is greater than `max_chars` and
/// prepends the string with "...". Returns string unchanged if its length is smaller than max_chars.
pub fn truncate_and_remove_front(s: &str, max_chars: usize) -> String {
    // If the string's byte length is <= max_chars, walking the string can be skipped since the
    // number of chars is <= the number of bytes.
    if s.len() <= max_chars {
        return s.to_owned();
    }
    let suffix_char_length = max_chars.saturating_sub(1);
    let truncation_ix = s.char_indices().map(|(i, _)| i).nth_back(suffix_char_length);
    match truncation_ix {
        Some(index) if index > 0 => "…".to_owned() + &s[index..],
        _ => s.to_owned(),
    }
}

/// Extend a sorted vector with a sorted sequence of items, maintaining the vector's sort order and
/// enforcing a maximum length. This also de-duplicates items. Sort the items according to the given callback. Before calling this,
/// both `vec` and `new_items` should already be sorted according to the `cmp` comparator.
pub fn extend_sorted<T, I, F>(vec: &mut Vec<T>, new_items: I, limit: usize, mut cmp: F)
where
    I: IntoIterator<Item = T>,
    F: FnMut(&T, &T) -> Ordering,
{
    let mut start_index = 0;
    for new_item in new_items {
        if let Err(i) = vec[start_index..].binary_search_by(|m| cmp(m, &new_item)) {
            let index = start_index + i;
            if vec.len() < limit {
                vec.insert(index, new_item);
            } else if index < vec.len() {
                vec.pop();
                vec.insert(index, new_item);
            }
            start_index = index;
        }
    }
}

/// Exits when running as root: it would leave root-owned config and state files behind.
#[expect(clippy::print_stderr, reason = "fatal message before logging is set up")]
pub fn prevent_root_execution() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("Error: running ed as root or via sudo is not allowed.");
        std::process::exit(1);
    }
}

/// Raises the soft limit on open file descriptors without changing the hard limit.
///
/// Call during startup, before spawning children that will inherit the limit.
pub fn increase_open_file_limit() -> Result<()> {
    fn get() -> io::Result<libc::rlimit> {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        match unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } {
            0 => Ok(limit),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn set(soft: libc::rlim_t, hard: libc::rlim_t) -> io::Result<()> {
        let limit = libc::rlimit { rlim_cur: soft, rlim_max: hard };
        match unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    use anyhow::Context as _;

    let libc::rlimit { rlim_cur: soft_limit, rlim_max: hard_limit } = get().context("getrlimit(RLIMIT_NOFILE)")?;
    // These are startup targets, not OS ceilings. Preserve higher inherited limits.
    let mut requested_limit = hard_limit.min(10_240);

    while requested_limit > soft_limit {
        let Err(error) = set(requested_limit, hard_limit) else {
            log::info!("raised open file soft limit from {soft_limit} to {requested_limit}");
            return Ok(());
        };

        // Some systems enforce a ceiling below the reported hard limit.
        if error.raw_os_error() != Some(libc::EINVAL) || requested_limit == soft_limit + 1 {
            return Err(error).context("setrlimit(RLIMIT_NOFILE)");
        }
        requested_limit = soft_limit + (requested_limit - soft_limit) / 2;
    }

    Ok(())
}

fn load_shell_from_passwd() -> Result<()> {
    let buflen = match unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) } {
        n if n < 0 => 1024,
        n => n as usize,
    };
    let mut buffer = Vec::<libc::c_char>::with_capacity(buflen);

    let mut pwd: MaybeUninit<libc::passwd> = MaybeUninit::uninit();
    let mut result: *mut libc::passwd = ptr::null_mut();

    let uid = unsafe { libc::getuid() };
    let status = unsafe { libc::getpwuid_r(uid, pwd.as_mut_ptr(), buffer.as_mut_ptr(), buflen, &raw mut result) };
    anyhow::ensure!(!result.is_null(), "passwd entry for uid {uid} not found");

    // SAFETY: If `getpwuid_r` doesn't error, we have the entry here.
    let entry = unsafe { pwd.assume_init() };

    anyhow::ensure!(status == 0, "call to getpwuid_r failed. uid: {uid}, status: {status}");
    anyhow::ensure!(
        entry.pw_uid == uid,
        "passwd entry has different uid ({}) than getuid ({}) returned",
        entry.pw_uid,
        uid,
    );

    let shell = unsafe { CStr::from_ptr(entry.pw_shell).to_str().expect("shell path is utf-8") };
    let should_set_shell =
        env::var("SHELL").map_or(true, |shell_env| shell_env != shell && !Path::new(&shell_env).exists());

    if should_set_shell {
        log::info!("updating SHELL environment variable to value from passwd entry: {shell:?}");
        unsafe {
            env::set_var("SHELL", shell);
        }
    }

    Ok(())
}

/// Returns a shell escaped path for the current ed executable.
fn get_shell_safe_ed_path(shell_kind: shell::ShellKind) -> Result<String> {
    use anyhow::Context as _;
    use paths::PathExt as _;
    let ed_path = env::current_exe().context("Failed to determine current ed executable path.")?;
    ed_path.try_shell_safe(shell_kind).context("Failed to shell-escape ed executable path.")
}

pub async fn load_login_shell_environment() -> Result<()> {
    use anyhow::Context as _;

    load_shell_from_passwd().log_err();

    // If possible, we want to `cd` in the user's `$HOME` to trigger programs
    // such as direnv, asdf, mise, ... to adjust the PATH. These tools often hook
    // into shell's `cd` command (and hooks) to manipulate env.
    // We do this so that we get the env a user would have when spawning a shell
    // in home directory.
    for (name, value) in shell_env::capture(get_system_shell(), &[], paths::home_dir())
        .await
        .with_context(|| format!("capturing environment with {:?}", get_system_shell()))?
    {
        // Skip SHLVL to prevent it from polluting ed's process environment.
        // The login shell used for env capture increments SHLVL, and if we propagate it,
        // terminals spawned by ed will inherit it and increment again, causing SHLVL
        // to start at 2 instead of 1 (and increase by 2 on each reload).
        if name == "SHLVL" {
            continue;
        }
        unsafe {
            env::set_var(&name, &value);
        }
    }

    log::info!(
        "set environment variables from shell:{}, path:{}",
        env::var("SHELL").unwrap_or_default(),
        env::var("PATH").unwrap_or_default(),
    );

    Ok(())
}

/// Configures the process to start a new session, to prevent interactive shells from taking control
/// of the terminal.
///
/// For more details: <https://registerspill.thorstenball.com/p/how-to-lose-control-of-your-shell>.
fn set_pre_exec_to_start_new_session(command: &mut std::process::Command) -> &mut std::process::Command {
    // safety: code in pre_exec should be signal safe.
    // https://man7.org/linux/man-pages/man7/signal-safety.7.html

    unsafe {
        use std::os::unix::process::CommandExt as _;
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    };
    command
}

/// Merges `source` into `target`: objects are merged recursively, key by key;
/// any other colliding value in `target` — including arrays — is replaced by
/// `source`'s value wholesale.
pub fn merge_json_value_into(source: serde_json::Value, target: &mut serde_json::Value) {
    use serde_json::Value;

    match (source, target) {
        (Value::Object(source), Value::Object(target)) => {
            for (key, value) in source {
                if let Some(target) = target.get_mut(&key) {
                    merge_json_value_into(value, target);
                } else {
                    target.insert(key, value);
                }
            }
        }
        (source, target) => *target = source,
    }
}

pub fn union_json_value_into(source: serde_json::Value, target: &mut serde_json::Value) {
    use serde_json::Value;

    match (source, target) {
        (Value::Object(source), Value::Object(target)) => {
            for (key, value) in source {
                if let Some(target) = target.get_mut(&key) {
                    union_json_value_into(value, target);
                } else {
                    target.insert(key, value);
                }
            }
        }
        (Value::Array(source), Value::Array(target)) => {
            for value in source {
                if !target.contains(&value) {
                    target.push(value);
                }
            }
        }
        (source, target) => *target = source,
    }
}

pub fn expanded_and_wrapped_usize_range(
    range: Range<usize>,
    additional_before: usize,
    additional_after: usize,
    wrap_length: usize,
) -> impl Iterator<Item = usize> {
    let start_wraps = range.start < additional_before;
    let end_wraps = wrap_length < range.end + additional_after;
    if start_wraps && end_wraps {
        Either::Left(0..wrap_length)
    } else if start_wraps {
        let wrapped_start = (range.start + wrap_length).saturating_sub(additional_before);
        if wrapped_start <= range.end {
            Either::Left(0..wrap_length)
        } else {
            Either::Right((0..range.end + additional_after).chain(wrapped_start..wrap_length))
        }
    } else if end_wraps {
        let wrapped_end = range.end + additional_after - wrap_length;
        if range.start <= wrapped_end {
            Either::Left(0..wrap_length)
        } else {
            Either::Right((0..wrapped_end).chain(range.start - additional_before..wrap_length))
        }
    } else {
        Either::Left((range.start - additional_before)..(range.end + additional_after))
    }
}

/// Yields `[i, i + 1, i - 1, i + 2, ..]`, each modulo `wrap_length` and bounded by
/// `additional_before` and `additional_after`. If the wrapping causes overlap, duplicates are not
/// emitted. If wrap_length is 0, nothing is yielded.
pub fn wrapped_usize_outward_from(
    start: usize,
    additional_before: usize,
    additional_after: usize,
    wrap_length: usize,
) -> impl Iterator<Item = usize> {
    let mut count = 0;
    let mut after_offset = 1;
    let mut before_offset = 1;

    iter::from_fn(move || {
        count += 1;
        if count > wrap_length {
            None
        } else if count == 1 {
            Some(start % wrap_length)
        } else if after_offset <= additional_after && after_offset <= before_offset {
            let value = (start + after_offset) % wrap_length;
            after_offset += 1;
            Some(value)
        } else if before_offset <= additional_before {
            let value = (start + wrap_length - before_offset) % wrap_length;
            before_offset += 1;
            Some(value)
        } else if after_offset <= additional_after {
            let value = (start + after_offset) % wrap_length;
            after_offset += 1;
            Some(value)
        } else {
            None
        }
    })
}

pub trait RangeExt<T> {
    fn sorted(&self) -> Self;
    fn to_inclusive(&self) -> RangeInclusive<T>;
    fn overlaps(&self, other: &Range<T>) -> bool;
    fn contains_inclusive(&self, other: &Range<T>) -> bool;
}

impl<T: Ord + Clone> RangeExt<T> for Range<T> {
    fn sorted(&self) -> Self {
        cmp::min(&self.start, &self.end).clone()..cmp::max(&self.start, &self.end).clone()
    }

    fn to_inclusive(&self) -> RangeInclusive<T> {
        self.start.clone()..=self.end.clone()
    }

    fn overlaps(&self, other: &Range<T>) -> bool {
        self.start < other.end && other.start < self.end
    }

    fn contains_inclusive(&self, other: &Range<T>) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

impl<T: Ord + Clone> RangeExt<T> for RangeInclusive<T> {
    fn sorted(&self) -> Self {
        cmp::min(self.start(), self.end()).clone()..=cmp::max(self.start(), self.end()).clone()
    }

    fn to_inclusive(&self) -> RangeInclusive<T> {
        self.clone()
    }

    fn overlaps(&self, other: &Range<T>) -> bool {
        self.start() < &other.end && &other.start <= self.end()
    }

    fn contains_inclusive(&self, other: &Range<T>) -> bool {
        self.start() <= &other.start && &other.end <= self.end()
    }
}

fn emoji_regex() -> &'static Regex {
    static EMOJI_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new("(\\p{Emoji}|\u{200D})").expect("valid regex"));
    &EMOJI_REGEX
}

/// Returns true if the given string consists of emojis only.
/// E.g. "👨‍👩‍👧‍👧👋" will return true, but "👋!" will return false.
pub fn word_consists_of_emojis(s: &str) -> bool {
    let mut prev_end = 0;
    for capture in emoji_regex().find_iter(s) {
        if capture.start() != prev_end {
            return false;
        }
        prev_end = capture.end();
    }
    prev_end == s.len()
}

#[derive(Debug)]
pub enum ConnectionResult<O> {
    Timeout,
    ConnectionReset,
    Result(Result<O>),
}

impl<O> ConnectionResult<O> {
    pub fn into_response(self) -> Result<O> {
        match self {
            ConnectionResult::Timeout => anyhow::bail!("Request timed out"),
            ConnectionResult::ConnectionReset => anyhow::bail!("Server reset the connection"),
            ConnectionResult::Result(r) => r,
        }
    }
}

impl<O> From<Result<O>> for ConnectionResult<O> {
    fn from(result: Result<O>) -> Self {
        ConnectionResult::Result(result)
    }
}
