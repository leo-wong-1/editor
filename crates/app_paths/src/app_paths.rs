//! Paths to locations used by ed.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::OnceLock;

use path::SanitizedPath;
use path::expand_tilde;
use path::home_dir;

/// The application name, used for the XDG data, cache, and state
/// directories and the log file name. Must match the editor binary name.
pub const APP_NAME: &str = "ed";

/// When set, data, state and cache all live under it instead of the XDG bases,
/// so such an instance shares nothing with the default one.
static CUSTOM_ROOT_DIR: OnceLock<PathBuf> = OnceLock::new();

static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();
static STATE_DIR: OnceLock<PathBuf> = OnceLock::new();
static TEMP_DIR: OnceLock<PathBuf> = OnceLock::new();

/// XDG layout on every platform, macOS included; `custom_root` overrides it.
fn base_dir(custom_root: Option<&PathBuf>, name: &str, xdg_env: &str, xdg_fallback: &str) -> PathBuf {
    match custom_root {
        Some(root) => root.join(name),
        None => env::var_os(xdg_env)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home_dir().join(xdg_fallback))
            .join(APP_NAME),
    }
}

/// Panics if called after any of those directories was resolved, or if the
/// directory cannot be created or canonicalized.
pub fn set_custom_root_dir(dir: &str) -> &'static PathBuf {
    assert!(
        !(DATA_DIR.get().is_some() || STATE_DIR.get().is_some() || TEMP_DIR.get().is_some()),
        "set_custom_root_dir called after data_dir, state_dir or temp_dir was resolved"
    );
    CUSTOM_ROOT_DIR.get_or_init(|| {
        let path = PathBuf::from(dir);
        fs::create_dir_all(&path).expect("failed to create custom root directory");
        let canonicalized =
            path.canonicalize().expect("failed to canonicalize custom root directory's path to an absolute path");
        // Strip Windows' `\\?\` verbatim prefix from `canonicalize`: downstream
        // consumers such as Node.js language servers choke on it.
        SanitizedPath::new(&canonicalized).as_path().to_path_buf()
    })
}

/// Returns the path to the data directory (`projects.json`).
pub fn data_dir() -> &'static PathBuf {
    DATA_DIR.get_or_init(|| base_dir(CUSTOM_ROOT_DIR.get(), "data", "XDG_DATA_HOME", ".local/share"))
}

/// Returns the path to the state directory (single-instance lock, logs).
pub fn state_dir() -> &'static PathBuf {
    STATE_DIR.get_or_init(|| base_dir(CUSTOM_ROOT_DIR.get(), "state", "XDG_STATE_HOME", ".local/state"))
}

/// Returns the path to the cache/temp directory.
pub fn temp_dir() -> &'static PathBuf {
    TEMP_DIR.get_or_init(|| base_dir(CUSTOM_ROOT_DIR.get(), "cache", "XDG_CACHE_HOME", ".cache"))
}

/// Returns the path to the logs directory.
pub fn logs_dir() -> &'static PathBuf {
    static LOGS_DIR: OnceLock<PathBuf> = OnceLock::new();
    LOGS_DIR.get_or_init(|| state_dir().join("logs"))
}

/// Returns the path to the `ed.log` file.
pub fn log_file() -> &'static PathBuf {
    static LOG_FILE: OnceLock<PathBuf> = OnceLock::new();
    LOG_FILE.get_or_init(|| logs_dir().join(format!("{APP_NAME}.log")))
}

/// Returns the path to the `ed.log.old` file.
pub fn old_log_file() -> &'static PathBuf {
    static OLD_LOG_FILE: OnceLock<PathBuf> = OnceLock::new();
    OLD_LOG_FILE.get_or_init(|| logs_dir().join(format!("{APP_NAME}.log.old")))
}

/// Git's global config files: `~/.gitconfig` and `$XDG_CONFIG_HOME/git/config`
/// (`~/.config/git/config` when unset or empty), as git itself reads them.
pub fn git_global_config_files() -> [PathBuf; 2] {
    git_global_config_files_for(home_dir(), env::var_os("XDG_CONFIG_HOME"))
}

fn git_global_config_files_for(home: &Path, xdg_config_home: Option<OsString>) -> [PathBuf; 2] {
    let xdg_config_home =
        xdg_config_home.filter(|dir| !dir.is_empty()).map_or_else(|| home.join(".config"), PathBuf::from);
    [home.join(".gitconfig"), xdg_config_home.join("git").join("config")]
}

/// Git's `core.excludesFile`, else its default `$XDG_CONFIG_HOME/git/ignore`; the file may not exist.
pub fn global_gitignore_path() -> &'static PathBuf {
    static GLOBAL_GITIGNORE_PATH: OnceLock<PathBuf> = OnceLock::new();
    GLOBAL_GITIGNORE_PATH.get_or_init(|| {
        let [home_config, xdg_config] = git_global_config_files();
        let default = xdg_config.with_file_name("ignore");
        let config_files = git_config_files_by_precedence(
            &[home_config, xdg_config],
            env::var_os("GIT_CONFIG_GLOBAL"),
            env::var_os("GIT_CONFIG_SYSTEM"),
        );
        config_files
            .iter()
            .find_map(|file| parse_excludes_file(&String::from_utf8_lossy(&fs::read(file).ok()?)))
            .unwrap_or(default)
    })
}

/// Highest precedence first; `GIT_CONFIG_GLOBAL` replaces both global files, as in git 2.32+.
fn git_config_files_by_precedence(
    global_files: &[PathBuf],
    git_config_global: Option<OsString>,
    git_config_system: Option<OsString>,
) -> Vec<PathBuf> {
    let mut files = match git_config_global.filter(|path| !path.is_empty()) {
        Some(path) => vec![PathBuf::from(path)],
        None => global_files.to_vec(),
    };
    files
        .push(git_config_system.filter(|path| !path.is_empty()).map_or_else(|| "/etc/gitconfig".into(), PathBuf::from));
    files
}

/// Reads `excludesfile` from any section, like ripgrep does; the last one wins, as in git.
fn parse_excludes_file(config: &str) -> Option<PathBuf> {
    config
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            if !key.trim().eq_ignore_ascii_case("excludesfile") {
                return None;
            }
            let value = value.trim();
            let value = value.strip_prefix('"').unwrap_or(value).trim_start();
            let value = value.strip_suffix('"').unwrap_or(value).trim_end();
            (!value.is_empty() && !value.contains(char::is_whitespace)).then(|| PathBuf::from(&*expand_tilde(value)))
        })
        .next_back()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::path::PathBuf;

    use super::APP_NAME;
    use super::base_dir;
    use super::git_config_files_by_precedence;
    use super::git_global_config_files_for;
    use super::parse_excludes_file;

    #[test]
    fn git_global_config_files_follow_xdg_config_home() {
        let home = Path::new("/home/me");
        assert_eq!(
            git_global_config_files_for(home, Some(OsString::from("/xdg"))),
            [PathBuf::from("/home/me/.gitconfig"), PathBuf::from("/xdg/git/config")]
        );
    }

    #[test]
    fn git_global_config_files_default_to_dot_config() {
        let home = Path::new("/home/me");
        let expected = [PathBuf::from("/home/me/.gitconfig"), PathBuf::from("/home/me/.config/git/config")];
        assert_eq!(git_global_config_files_for(home, None), expected);
        assert_eq!(git_global_config_files_for(home, Some(OsString::new())), expected);
    }

    #[test]
    fn base_dir_lives_under_custom_root() {
        let root = PathBuf::from("/tmp/ed-root");
        assert_eq!(
            base_dir(Some(&root), "state", "XDG_STATE_HOME", ".local/state"),
            PathBuf::from("/tmp/ed-root/state")
        );
        assert_eq!(base_dir(Some(&root), "data", "XDG_DATA_HOME", ".local/share"), PathBuf::from("/tmp/ed-root/data"));
    }

    #[test]
    fn base_dir_defaults_to_xdg_base() {
        let dir = base_dir(None, "state", "ED_TEST_UNSET_XDG_VAR", ".local/state");
        assert!(dir.is_absolute());
        assert!(dir.ends_with(PathBuf::from(".local/state").join(APP_NAME)));
    }

    #[test]
    fn parse_excludes_file_reads_the_value() {
        assert_eq!(parse_excludes_file("[core]\nexcludesFile = /foo/bar"), Some(PathBuf::from("/foo/bar")));
        assert_eq!(parse_excludes_file("[core]\n\texcludesfile=\"/foo/bar\"  "), Some(PathBuf::from("/foo/bar")));
        assert_eq!(parse_excludes_file("excludesFile = C:/RUNNER~1/x"), Some(PathBuf::from("C:/RUNNER~1/x")));
        assert_eq!(parse_excludes_file("excludesfile = /a\nexcludesfile = /b"), Some(PathBuf::from("/b")));
        assert_eq!(parse_excludes_file("excludesFile = ~/foo"), Some(PathBuf::from(&*path::expand_tilde("~/foo"))));
    }

    #[test]
    fn parse_excludes_file_skips_other_or_invalid_values() {
        assert_eq!(parse_excludes_file("[core]\nexcludeFile = /foo/bar"), None);
        assert_eq!(parse_excludes_file("[core]\nexcludesFile = \" \"~/foo/bar \" \""), None);
        assert_eq!(parse_excludes_file("excludesFile ="), None);
        assert_eq!(parse_excludes_file("excludesfile = /a\nexcludesfile = a b"), Some(PathBuf::from("/a")));
        assert_eq!(parse_excludes_file(""), None);
    }

    #[test]
    fn git_config_files_by_precedence_honors_overrides() {
        let global = [PathBuf::from("/h/.gitconfig"), PathBuf::from("/x/git/config")];
        assert_eq!(
            git_config_files_by_precedence(&global, None, None),
            [PathBuf::from("/h/.gitconfig"), PathBuf::from("/x/git/config"), PathBuf::from("/etc/gitconfig")]
        );
        assert_eq!(
            git_config_files_by_precedence(&global, Some("/g".into()), Some("/s".into())),
            [PathBuf::from("/g"), PathBuf::from("/s")]
        );
        assert_eq!(
            git_config_files_by_precedence(&global, Some(OsString::new()), Some(OsString::new())),
            [PathBuf::from("/h/.gitconfig"), PathBuf::from("/x/git/config"), PathBuf::from("/etc/gitconfig")]
        );
    }
}
