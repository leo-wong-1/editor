use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Output;

use async_macos::command::Command;
use async_macos::command::new_command;
use exception::Exception;
use exception::exception;

pub(crate) struct GitBinary {
    path: PathBuf,
    working_directory: PathBuf,
}

impl GitBinary {
    pub(crate) const fn new(git_binary_path: PathBuf, working_directory: PathBuf) -> Self {
        Self { path: git_binary_path, working_directory }
    }

    pub(crate) async fn run<S>(&self, args: &[S]) -> Result<String, Exception>
    where
        S: AsRef<OsStr>,
    {
        let mut stdout = self.run_raw(args).await?;
        if stdout.ends_with('\n') {
            stdout.pop();
        }
        Ok(stdout)
    }

    /// Returns the result of the command without trimming the trailing newline.
    async fn run_raw<S>(&self, args: &[S]) -> Result<String, Exception>
    where
        S: AsRef<OsStr>,
    {
        let mut command = self.build_command(args);
        let output = command.output().await?;
        if !output.status.success() {
            return Err(command_error(&output));
        }
        Ok(String::from_utf8(output.stdout)?)
    }

    pub(crate) fn build_command<S>(&self, args: &[S]) -> Command
    where
        S: AsRef<OsStr>,
    {
        let mut command = new_command(&self.path);
        command.current_dir(&self.working_directory);
        // Disabled to stop malicious actors from running arbitrary commands via fsmonitor hooks
        command.args(["-c", "core.fsmonitor=false"]);
        // Prepended signature lines would corrupt our --format parsers.
        command.args(["-c", "log.showSignature=false"]);
        command.arg("--no-optional-locks");
        // Internal commands must be non-interactive so background tasks never block on user input.
        command.arg("--no-pager");

        command.args(args);

        command
    }
}

pub(crate) fn command_error(output: &Output) -> Exception {
    exception!(format!(
        "git command failed, {}:\n{}{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::ExitStatus;
    use std::process::Output;

    use super::command_error;

    #[test]
    fn command_error_has_status_and_output() {
        let output =
            Output { status: ExitStatus::from_raw(128 << 8), stdout: b"out\n".to_vec(), stderr: b"err\n".to_vec() };
        assert_eq!(command_error(&output).message, "git command failed, exit status: 128:\nout\nerr\n");
    }
}
