use std::borrow::Cow;
use std::env;
use std::fmt;
use std::path::Path;

use serde::Deserialize;
use serde::Serialize;

mod shell_builder;
pub mod shell_env;

pub use shell_builder::ShellBuilder;

/// Shell configuration to open the terminal with.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Shell {
    /// Use the system's default terminal configuration in /etc/passwd.
    #[default]
    System,
    /// Use a specific program with no arguments.
    Program(String),
    /// Use a specific program with arguments.
    WithArguments {
        /// The program to run.
        program: String,
        /// The arguments to pass to the program.
        args: Vec<String>,
        /// An optional string to override the title of the terminal tab.
        title_override: Option<String>,
    },
}

impl Shell {
    pub fn program_and_args(&self) -> (String, &[String]) {
        match self {
            Shell::Program(program) => (program.clone(), &[]),
            Shell::WithArguments { program, args, .. } => (program.clone(), args),
            Shell::System => (get_system_shell(), &[]),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShellKind {
    #[default]
    Posix,
    Fish,
}

pub fn get_system_shell() -> String {
    env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned())
}

impl fmt::Display for ShellKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShellKind::Posix => write!(f, "sh"),
            ShellKind::Fish => write!(f, "fish"),
        }
    }
}

impl ShellKind {
    pub fn system() -> Self {
        Self::new(get_system_shell())
    }

    pub(crate) fn new(program: impl AsRef<Path>) -> Self {
        let program = program.as_ref();
        let program = program.file_stem().unwrap_or(program.as_os_str()).to_string_lossy();

        match &*program {
            "fish" => ShellKind::Fish,
            // Some other shell detected, the user might install and use a
            // unix-like shell.
            _ => ShellKind::Posix,
        }
    }

    pub(crate) fn args_for_shell(self, interactive: bool, combined_command: String) -> Vec<String> {
        interactive.then(|| "-i".to_owned()).into_iter().chain(["-c".to_owned(), combined_command]).collect()
    }

    pub fn try_quote<'a>(&self, arg: &'a str) -> Option<Cow<'a, str>> {
        shlex::try_quote(arg).ok()
    }
}

/// A new session keeps interactive shells from taking control of the terminal; see
/// <https://registerspill.thorstenball.com/p/how-to-lose-control-of-your-shell>.
pub fn set_pre_exec_to_start_new_session(command: &mut std::process::Command) -> &mut std::process::Command {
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

#[cfg(test)]
mod tests {

    use super::ShellKind;

    #[test]
    fn shell_kind_new() {
        assert_eq!(ShellKind::new("/opt/homebrew/bin/fish"), ShellKind::Fish);
        assert_eq!(ShellKind::new("fish"), ShellKind::Fish);
        assert_eq!(ShellKind::new("/bin/zsh"), ShellKind::Posix);
        assert_eq!(ShellKind::new("/bin/tcsh"), ShellKind::Posix);
        assert_eq!(ShellKind::new("rc"), ShellKind::Posix);
    }

    #[test]
    fn try_quote() {
        for kind in [ShellKind::Posix, ShellKind::Fish] {
            assert_eq!(kind.try_quote("plain").as_deref(), Some("plain"));
            assert_eq!(kind.try_quote("has space").as_deref(), Some("'has space'"));
            assert_eq!(kind.try_quote("nul\0"), None);
        }
    }
}
