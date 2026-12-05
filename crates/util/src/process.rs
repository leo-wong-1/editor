use std::ops::Deref;
use std::ops::DerefMut;
use std::process::Command;
use std::process::Stdio;

use anyhow::Context as _;
use anyhow::Result;
use async_macos::command as process;

/// Cleans up subprocess trees via process groups on Unix and job objects on Windows, where a
/// failed job setup leaves descendants untracked and ones spawned before assignment can escape.
pub struct Child {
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
    pub fn spawn(mut command: Command, stdin: Stdio, stdout: Stdio, stderr: Stdio) -> Result<Self> {
        crate::set_pre_exec_to_start_new_session(&mut command);
        let mut command = process::Command::from(command);
        let process = command
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr)
            .spawn()
            .with_context(|| format!("failed to spawn command {command:?}"))?;
        Ok(Self { process })
    }

    pub fn kill(&mut self) -> Result<()> {
        self.process.kill_group();
        Ok(())
    }
}
