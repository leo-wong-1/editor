use std::ops::Deref;
use std::ops::DerefMut;
use std::process::Command;
use std::process::Stdio;

use async_macos::command as process;
use exception::Exception;
use exception::exception;

/// Cleans up subprocess trees via process groups on Unix and job objects on Windows, where a
/// failed job setup leaves descendants untracked and ones spawned before assignment can escape.
pub(crate) struct Child {
    process: process::Child,
}

impl Deref for Child {
    type Target = process::Child;

    fn deref(&self) -> &Self::Target {
        &self.process
    }
}

impl DerefMut for Child {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.process
    }
}

impl Child {
    pub(crate) fn spawn(mut command: Command, stdin: Stdio, stdout: Stdio, stderr: Stdio) -> Result<Self, Exception> {
        shell::set_pre_exec_to_start_new_session(&mut command);
        let mut command = process::Command::from(command);
        let process = command
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .map_err(|error| exception!(format!("failed to spawn command {command:?}"), source = error))?;
        Ok(Self { process })
    }

    pub(crate) fn kill(&mut self) {
        self.process.kill_group();
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::process::Stdio;

    use super::Child;

    #[test]
    fn spawn_starts_new_session() {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "ps -o pgid= -p $$; echo $$"]);
        let child = Child::spawn(command, Stdio::null(), Stdio::piped(), Stdio::null()).unwrap();
        let output = futures::executor::block_on(child.process.output()).unwrap();
        let ids: Vec<_> = String::from_utf8(output.stdout).unwrap().split_whitespace().map(str::to_owned).collect();
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], ids[1]);
    }

    #[test]
    fn spawn_failure_keeps_io_error() {
        let command = Command::new("/nonexistent/program");
        let Err(error) = Child::spawn(command, Stdio::null(), Stdio::null(), Stdio::null()) else {
            panic!("spawned a missing program")
        };
        assert!(error.message.starts_with("failed to spawn command"), "{error}");
        assert!(error.source.is_some());
    }

    #[test]
    fn kill_terminates_process_group() {
        let mut command = Command::new("/bin/sleep");
        command.arg("10");
        let mut child = Child::spawn(command, Stdio::null(), Stdio::null(), Stdio::null()).unwrap();
        child.kill();
        let status = futures::executor::block_on(child.process.status()).unwrap();
        assert!(!status.success());
    }
}
